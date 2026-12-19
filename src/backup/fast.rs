//! D107: the pending database row owns a synced capture. Never remove the
//! only copy on task cancellation, shutdown, or a failed publication.
use super::*;

fn stage_path(p: &Platform, row: &db::BackupRow) -> PathBuf {
    p.backups
        .dir(&row.app_id, Trigger::Deploy)
        .join(format!("{}.stage", row.snapshot))
}

fn entries(tree: &Path, deadline: Instant) -> Result<Vec<archive::SnapshotEntry>, Failure> {
    let mut files = Vec::new();
    for item in fs::read_dir(tree).map_err(io_error)? {
        let item = item.map_err(io_error)?;
        let name = item
            .file_name()
            .into_string()
            .map_err(|_| Failure::new("invalid staged filename"))?;
        // Validate each subtree separately: the manifest and identity files
        // already exist here, unlike the live tree walker which reserves slots.
        let mut subtree = Vec::new();
        archive::list_tree(&item.path(), &mut subtree, name, deadline)
            .map_err(|e| api_failure("reading deploy capture", e))?;
        files.extend(subtree);
        if files.len() > archive::LIMITS.entries {
            return Err(Failure::too_large("too many staged files"));
        }
    }
    Ok(files)
}

fn persist(p: &Platform, row: &db::BackupRow, tree: Incoming) -> Result<(), Failure> {
    let dir = p.backups.dir(&row.app_id, Trigger::Deploy);
    p.backups.create_dir(&dir).map_err(io_error)?;
    let deadline = Instant::now() + BACKUP_TIMEOUT;
    for entry in entries(&tree.0, deadline)?.iter().rev() {
        if Instant::now() >= deadline {
            return Err(Failure::new("syncing the deploy backup timed out"));
        }
        File::open(&entry.source)
            .and_then(|f| f.sync_all())
            .map_err(io_error)?;
    }
    File::open(&tree.0)
        .and_then(|f| f.sync_all())
        .map_err(io_error)?;
    fs::rename(&tree.0, stage_path(p, row)).map_err(io_error)?;
    for path in [
        &dir,
        &p.backups.root.join(&row.app_id),
        &p.backups.root,
        &p.paths.data,
    ] {
        if let Err(e) = archive::sync_dir(path) {
            let _ = release::remove_tree(&stage_path(p, row));
            return Err(api_failure("syncing the deploy backup", e));
        }
    }
    Ok(())
}

fn fallback(p: &Platform, row: &db::BackupRow) -> Result<i64, Failure> {
    let deadline = Instant::now() + BACKUP_TIMEOUT;
    let tree = stage_path(p, row);
    let files = entries(&tree, deadline)?;
    p.check_physical_space(row.size_bytes as u64 + (files.len() as u64 + 1) * BLOCK)
        .map_err(|e| api_failure("ZIP fallback space", e))?;
    let tmp = Incoming(
        p.backups
            .root
            .join(format!("{INCOMING_PREFIX}{}.zip", row.snapshot)),
    );
    let file = archive::new_file(&tmp.0).map_err(|e| api_failure("ZIP fallback", e))?;
    let mut sink = Sink::Zip(Box::new(ZipWriter::new(file)));
    write_entries(p, &mut sink, &files, deadline)?;
    let Sink::Zip(zip) = sink else { unreachable!() };
    publish_zip(p, &row.app_id, Trigger::Deploy, &row.snapshot, *zip, &tmp)
}

impl Platform {
    pub(super) async fn queue_deploy(
        self: &Arc<Self>,
        prepared: Prepared,
        activation: Arc<tokio::sync::Mutex<()>>,
    ) -> Result<(), Failure> {
        let Prepared { mut row, upload } = prepared;
        let (dest, tree) = upload.ok_or_else(|| Failure::new("missing deploy capture"))?;
        row.deploy_state = Some("pending".into());
        let p = self.clone();
        let job = row.clone();
        tokio::task::spawn_blocking(move || persist(&p, &job, tree))
            .await
            .map_err(|_| Failure::new("deploy capture task failed"))??;
        let stored = row.clone();
        if self
            .db
            .run(move |c| db::insert_backup(c, &stored))
            .await
            .is_err()
        {
            let _ = release::remove_tree(&stage_path(self, &row));
            return Err(Failure::new("cannot record the pending deploy backup"));
        }
        let p = self.clone();
        tokio::spawn(async move {
            // Wait for activation (including a possible revert) to finish,
            // then release its lock before doing network I/O.
            drop(activation.lock().await);
            p.complete_deploy(row, Some(dest)).await;
        });
        Ok(())
    }

    /// Called before accepting requests. An interrupted upload has an
    /// uncertain remote outcome, so recover locally without relying on a
    /// repository connection or uploading a second snapshot.
    pub async fn recover_deploy_uploads(self: &Arc<Self>) -> anyhow::Result<()> {
        let jobs = self.db.run(|c| db::staged_deploys(c)).await?;
        for job in jobs {
            let p = self.clone();
            tokio::spawn(async move {
                p.complete_deploy(job, None).await;
            });
        }
        Ok(())
    }

    async fn complete_deploy(
        self: &Arc<Self>,
        mut row: db::BackupRow,
        dest: Option<restic::Destination>,
    ) {
        let Ok(_permit) = self.backups.uploads.acquire().await else {
            return;
        };
        let pending = row.snapshot.clone();
        let tree = stage_path(self, &row);
        let uploaded = match dest {
            Some(dest) => dest
                .backup(
                    &self.backups.root,
                    &tree,
                    &row.app_id,
                    Trigger::Deploy,
                    Instant::now() + BACKUP_TIMEOUT,
                )
                .await
                .ok(),
            None => None,
        };
        if let Some(snapshot) = uploaded {
            row.snapshot = snapshot;
            row.deploy_state = None;
        } else {
            let p = self.clone();
            let job = row.clone();
            match tokio::task::spawn_blocking(move || fallback(&p, &job)).await {
                Ok(Ok(size)) => {
                    row.size_bytes = size;
                    row.repository = None;
                    row.deploy_state = Some("fallback".into());
                }
                _ => row.deploy_state = Some("failed".into()),
            }
        }
        let stored = row.clone();
        let recorded = self
            .db
            .run(move |c| db::finish_deploy_backup(c, &pending, &stored))
            .await;
        // The app was deleted while the upload was in flight.
        if matches!(recorded, Ok(false)) {
            return;
        }
        let failed = recorded.is_err() || row.staged();
        if failed || row.repository.is_none() {
            let (outcome, message) = if failed {
                (
                    "failed",
                    "Critical: deploy backup could not be published. Staged files retained for recovery on restart.",
                )
            } else {
                (
                    "zip_fallback",
                    "Remote deploy backup failed or was interrupted. Saved a verified Local ZIP instead.",
                )
            };
            self.log_event(
                &row.app_id,
                crate::events::Event::BackupFailed,
                Level::Error,
                message.into(),
                json!({"operation":"backup","trigger":"pre_activation","release":row.release,"outcome":outcome}),
            );
            if failed {
                return;
            }
        } else {
            self.logs.lifecycle(
                &row.app_id,
                Level::Info,
                "Remote deploy backup complete".into(),
                json!({"operation":"backup","trigger":"pre_activation","release":row.release,"backup":row.snapshot}),
            );
        }
        let _ = tokio::task::spawn_blocking(move || release::remove_tree(&tree)).await;
        if let Ok(policy) = self.db.run(|c| db::deploy_policy(c)).await {
            self.retain(
                &row.app_id,
                Trigger::Deploy,
                None,
                policy.keep,
                row.repository,
            )
            .await;
        }
    }
}
