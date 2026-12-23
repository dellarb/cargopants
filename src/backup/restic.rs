//! D106. The host owns one sealed REST configuration. Only the destination
//! name crosses the read API. Never forward CLI diagnostics (including URLs).
use super::*;
use serde::Serialize;
use std::process::Stdio;
use tokio::{process::Command, time::timeout};
use zeroize::Zeroize;

const CONNECT: Duration = Duration::from_secs(20);
const KEY: &str = "backup_destination";
const AAD: &[u8] = b"host:backup-destination:v1";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    #[serde(default)]
    clear: bool,
    storage: String,
    repository_url: Option<String>,
    repository_password: Option<String>,
    username: Option<String>,
    password: Option<String>,
}

impl Drop for Settings {
    fn drop(&mut self) {
        self.repository_url.zeroize();
        self.repository_password.zeroize();
        self.username.zeroize();
        self.password.zeroize();
    }
}

pub(super) fn storage(remote: bool) -> &'static str {
    if remote { "remote_restic" } else { "local_zip" }
}

#[derive(Deserialize, Serialize)]
pub(super) struct Destination {
    pub(super) repository_id: String,
    settings: Settings,
}
impl Settings {
    fn validate(&self) -> Result<bool, ApiError> {
        let fields = [
            &self.repository_url,
            &self.repository_password,
            &self.username,
            &self.password,
        ];
        if fields.iter().all(|v| v.is_none())
            && (self.storage == storage(false) || self.storage == storage(true) && !self.clear)
        {
            return Ok(false);
        }
        let raw = self.repository_url.as_deref().unwrap_or_default();
        let valid_url = (raw.starts_with("https://") || raw.starts_with("http://"))
            && !raw.contains(['@', '?', '#', '\\'])
            && !raw.chars().any(char::is_whitespace)
            && reqwest::Url::parse(raw)
                .is_ok_and(|u| u.has_host() && u.username().is_empty() && u.password().is_none());
        if self.clear
            || self.storage != storage(true)
            || !valid_url
            || self.repository_password.is_none()
            || self.username.is_some() != self.password.is_some()
            || self.username.as_deref().is_some_and(|v| v.contains(':'))
            || fields
                .into_iter()
                .flatten()
                .any(|v| v.is_empty() || v.len() > 4096 || v.chars().any(char::is_control))
        {
            return Err(ApiError::validation(
                "choose Local ZIP or provide an HTTP(S) repository URL, repository password and optional REST username and password together",
            ));
        }
        Ok(true)
    }

    fn command(&self, root: &Path) -> Command {
        let mut cmd = Command::new("/usr/bin/restic");
        cmd.env_clear()
            .env("TMPDIR", root)
            .env(
                "RESTIC_REPOSITORY",
                format!("rest:{}", self.repository_url.as_deref().unwrap()),
            )
            .env(
                "RESTIC_PASSWORD",
                self.repository_password.as_deref().unwrap(),
            )
            .current_dir(root)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .env("RESTIC_CACHE_DIR", root.join(".restic-cache"))
            .arg("--quiet");
        if let (Some(user), Some(password)) = (&self.username, &self.password) {
            cmd.env("RESTIC_REST_USERNAME", user)
                .env("RESTIC_REST_PASSWORD", password);
        }
        cmd
    }

    // Restic reserves exit 10 for a missing repository. A wrong key,
    // refused access, timeout or transport failure must never trigger init.
    async fn identify(&self, root: &Path, init: bool) -> Result<String, ApiError> {
        let config = || async {
            timeout(CONNECT, self.command(root).args(["cat", "config"]).output())
                .await
                .map_err(|_| unavailable())?
                .map_err(|_| unavailable())
        };
        let mut result = config().await?;
        if init && result.status.code() == Some(10) {
            let created = timeout(CONNECT, self.command(root).arg("init").output())
                .await
                .map_err(|_| unavailable())?
                .map_err(|_| unavailable())?;
            if !created.status.success() {
                return Err(unavailable());
            }
            result = config().await?;
        }
        #[derive(Deserialize)]
        struct Config {
            id: String,
        }
        if result.status.success()
            && let Ok(c) = serde_json::from_slice::<Config>(&result.stdout)
            && valid_backup_id(&c.id)
        {
            return Ok(c.id);
        }
        Err(unavailable())
    }
}

impl Destination {
    pub(super) fn active(&self) -> bool {
        self.settings.storage == storage(true)
    }
    async fn checked(&self, root: &Path) -> Result<Command, ApiError> {
        if self.settings.identify(root, false).await? != self.repository_id {
            return Err(unavailable());
        }
        Ok(self.settings.command(root))
    }
    pub(super) async fn backup(
        &self,
        p: &Platform,
        tree: &Path,
        row: &db::BackupRow,
        metadata: &BackupMetadata,
        deadline: Instant,
    ) -> Result<String, Failure> {
        let uuid = row
            .app_uuid
            .as_deref()
            .ok_or_else(|| Failure::new("missing application UUID"))?;
        // D113: the tags are the archive's own identity block, rendered by the one builder
        // that also wrote `backup.json`; a snapshot can never claim what its archive does not.
        let tags = identity::tags(metadata);
        if !tags.iter().all(|t| identity::clean(t)) {
            // A comma would break `--tag a,b` intersection; no value here may hold one.
            return Err(Failure::new(
                "the capture identity cannot be recorded as repository tags",
            ));
        }
        let remote_error = |_| Failure::new("Remote Restic repository unavailable or changed");
        let parent = snapshots(p, self, Some(uuid)).await.map_err(remote_error)?;
        let mut cmd = self.settings.command(&p.backups.root);
        cmd.current_dir(tree)
            .args(["--json", "backup", "--host"])
            .arg(format!("https://{}", p.cfg.management_host));
        for tag in &tags {
            cmd.args(["--tag", tag]);
        }
        // Staging paths and management hostnames may change between captures.
        if let Some(previous) = parent.first() {
            cmd.args(["--parent", &previous.id]);
        }
        cmd.arg(".");
        let output = timeout(
            deadline.saturating_duration_since(Instant::now()),
            cmd.output(),
        )
        .await
        .map_err(|_| Failure::new("the remote backup timed out"))?
        .map_err(|_| Failure::new("could not run Restic"))?;
        // Exit 3 may still produce a snapshot. Never publish it or rotate on a partial read.
        if output.status.success() {
            #[derive(Deserialize)]
            struct Summary {
                snapshot_id: String,
            }
            if let Ok(summary) = serde_json::from_slice::<Summary>(&output.stdout)
                && valid_backup_id(&summary.snapshot_id)
            {
                return Ok(summary.snapshot_id);
            }
        }
        Err(Failure::new(
            "Remote Restic backup failed; check the repository, access and password",
        ))
    }
}

pub(super) async fn load(p: &Platform) -> Result<Option<Destination>, ApiError> {
    let Some(sealed) = p.db.run(|c| db::meta_get(c, KEY)).await? else {
        return Ok(None);
    };
    let plain = Zeroizing::new(p.crypto.open(&sealed, AAD).map_err(|_| unavailable())?);
    let dest: Destination = serde_json::from_slice(&plain).map_err(|_| unavailable())?;
    Ok(Some(dest))
}

fn response(dest: Option<&Destination>) -> Response {
    Json(json!({"storage":storage(dest.is_some_and(Destination::active)),"configured":dest.is_some()})).into_response()
}
pub async fn get(State(p): State<Arc<Platform>>) -> Result<Response, ApiError> {
    let dest = load(&p).await?;
    Ok(response(dest.as_ref()))
}

pub async fn patch(
    State(p): State<Arc<Platform>>,
    JsonBody(settings): JsonBody<Settings>,
) -> Result<Response, ApiError> {
    let _guard = p.backups.settings.lock().await;
    let replace = settings.validate()?;
    let remote = settings.storage == storage(true);
    let mut saved = load(&p).await?;
    if settings.clear {
        p.db.run(|c| c.execute("DELETE FROM meta WHERE key=?1", [KEY]))
            .await?;
        return Ok(response(None));
    }
    if remote {
        p.backups.create_root().map_err(|_| unavailable())?;
        let invalid = || {
            ApiError::validation(
                "Cannot open the Restic repository. Check the URL, credentials and repository password.",
            )
        };
        if replace {
            let repository_id = settings
                .identify(&p.backups.root, true)
                .await
                .map_err(|_| invalid())?;
            saved = Some(Destination {
                settings,
                repository_id,
            });
        } else {
            saved
                .as_ref()
                .ok_or_else(invalid)?
                .checked(&p.backups.root)
                .await
                .map_err(|_| invalid())?;
        }
    }
    if let Some(mut dest) = saved {
        dest.settings.storage = storage(remote).to_string();
        let bytes = Zeroizing::new(
            serde_json::to_vec(&dest).map_err(|_| ApiError::bad_request("invalid destination"))?,
        );
        let sealed = p.crypto.seal(&bytes, AAD);
        p.db.run(move |c| db::meta_set(c, KEY, &sealed)).await?;
        Ok(response(Some(&dest)))
    } else {
        Ok(response(None))
    }
}

fn unavailable() -> ApiError {
    ApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "backup_failed",
        "Remote Restic snapshot unavailable. Check the configured repository and credentials.",
    )
}

async fn repository(p: &Platform) -> Result<Destination, ApiError> {
    p.backups.create_root().map_err(|_| unavailable())?;
    load(p).await?.ok_or_else(unavailable)
}

async fn snapshot_command(
    p: &Platform,
    row: &db::BackupRow,
) -> Result<(Command, Snapshot), ApiError> {
    if !valid_backup_id(&row.snapshot) {
        return Err(backup_not_found());
    }
    let dest = repository(p).await?;
    if row.repository.as_ref() != Some(&dest.repository_id) {
        return Err(unavailable());
    }
    let uuid = row.app_uuid.as_deref().ok_or_else(unavailable)?;
    let snap = snapshots(p, &dest, Some(uuid))
        .await?
        .into_iter()
        .find(|s| {
            s.id == row.snapshot
                && s.app() == Some(&row.app_id)
                && s.trigger() == Some(&row.trigger)
                // D113: a snapshot whose unified tags disagree with this history entry is
                // not this backup.
                && s.agrees(&Identity::of_row(row))
        })
        .ok_or_else(backup_not_found)?;
    Ok((dest.settings.command(&p.backups.root), snap))
}

pub(super) async fn forget(p: &Platform, row: &db::BackupRow) -> Result<(), ApiError> {
    let (mut cmd, _) = snapshot_command(p, row).await?;
    let result = timeout(
        BACKUP_TIMEOUT,
        cmd.args(["forget", &row.snapshot])
            .stdout(Stdio::null())
            .status(),
    )
    .await;
    if matches!(result,Ok(Ok(s)) if s.success()) {
        Ok(())
    } else {
        Err(unavailable())
    }
}

#[derive(Deserialize)]
struct Snapshot {
    id: String,
    hostname: String,
    time: String,
    tags: Vec<String>,
}

impl Snapshot {
    fn unique<'a>(&'a self, mut values: impl Iterator<Item = &'a str>) -> Option<&'a str> {
        let first = values.next()?;
        values.next().is_none().then_some(first)
    }
    fn uuid(&self) -> Option<&str> {
        self.unique(self.tags.iter().filter_map(|v| v.strip_prefix("app-uuid=")))
            .filter(|v| archive::valid_uuid(v))
    }
    fn app(&self) -> Option<&str> {
        self.unique(self.tags.iter().filter_map(|v| v.strip_prefix("app=")))
            .filter(|v| crate::validate::app_id(v).is_ok())
    }
    /// D113: the trigger is a keyed tag; a snapshot from before the unified identity
    /// still names it as a bare tag and is read the same way.
    fn trigger(&self) -> Option<&str> {
        if let Some(v) = self.field("trigger") {
            return Trigger::parse(v).map(|_| v);
        }
        self.unique(
            self.tags
                .iter()
                .map(String::as_str)
                .filter(|v| Trigger::parse(v).is_some()),
        )
    }
    /// One unified identity field of a remote snapshot, as its tags state it.
    fn field(&self, key: &str) -> Option<&str> {
        let prefix = format!("{key}=");
        self.unique(self.tags.iter().filter_map(|v| v.strip_prefix(&prefix)))
    }
    fn bool_field(&self, key: &str) -> Option<bool> {
        match self.field(key)? {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        }
    }
    /// D113: every unified field this snapshot's tags state must equal the expected
    /// identity (`app_uuid, app_id, trigger, release, pocketbase, captured_at, variables,
    /// data` — the archive's `backup.json` or the matching history row). A tag the snapshot
    /// does not carry (a capture from before the unified identity) is not a disagreement; a
    /// tag that disagrees is a refusal.
    fn agrees(&self, want: &Identity) -> bool {
        // A key stated twice is ambiguous: never read it as agreement.
        if UNIFIED.iter().any(|key| {
            self.tags
                .iter()
                .filter(|t| {
                    t.strip_prefix(key)
                        .is_some_and(|rest| rest.starts_with('='))
                })
                .count()
                > 1
        }) {
            return false;
        }
        let stated = [
            ("app-uuid", want.app_uuid),
            ("app", Some(want.app_id)),
            ("trigger", Some(want.trigger)),
            ("release", Some(want.release)),
            ("pocketbase", want.pocketbase),
            ("captured_at", Some(want.captured_at)),
        ];
        stated.iter().all(|(key, want)| {
            self.field(key)
                .is_none_or(|got| want.is_none_or(|want| got == want))
        }) && self
            .bool_field("variables")
            .is_none_or(|got| got == want.variables)
            && self.bool_field("data").is_none_or(|got| got == want.data)
    }
}

/// D113: the keys every capture records, once each, as `key=value` repository tags and as
/// the matching `backup.json` fields.
const UNIFIED: [&str; 8] = [
    "app-uuid",
    "app",
    "trigger",
    "release",
    "pocketbase",
    "captured_at",
    "variables",
    "data",
];

/// The unified identity block a snapshot's tags state, from either the archive's metadata
/// or a history row.
struct Identity<'a> {
    app_uuid: Option<&'a str>,
    app_id: &'a str,
    trigger: &'a str,
    release: &'a str,
    pocketbase: Option<&'a str>,
    captured_at: &'a str,
    variables: bool,
    data: bool,
}
impl<'a> Identity<'a> {
    fn of_metadata(m: &'a BackupMetadata) -> Self {
        Identity {
            app_uuid: m.app_uuid.as_deref(),
            app_id: &m.app_id,
            trigger: &m.trigger,
            release: &m.release,
            pocketbase: Some(&m.pocketbase),
            captured_at: &m.captured_at,
            variables: m.variables,
            data: m.data,
        }
    }
    fn of_row(r: &'a db::BackupRow) -> Self {
        Identity {
            app_uuid: r.app_uuid.as_deref(),
            app_id: &r.app_id,
            trigger: &r.trigger,
            release: &r.release,
            pocketbase: r.pocketbase.as_deref(),
            captured_at: &r.created_at,
            variables: r.variables,
            data: r.data,
        }
    }
}

async fn snapshots(
    p: &Platform,
    dest: &Destination,
    uuid: Option<&str>,
) -> Result<Vec<Snapshot>, ApiError> {
    let mut cmd = dest.checked(&p.backups.root).await?;
    let result = timeout(
        BACKUP_TIMEOUT,
        cmd.args([
            "--json",
            "snapshots",
            "--tag",
            &uuid.map_or_else(
                || identity::FORMAT_TAG.to_owned(),
                |v| format!("{},app-uuid={v}", identity::FORMAT_TAG),
            ),
        ])
        .output(),
    )
    .await
    .map_err(|_| unavailable())?
    .map_err(|_| unavailable())?;
    if !result.status.success() {
        return Err(unavailable());
    }
    let mut rows: Vec<Snapshot> =
        serde_json::from_slice(&result.stdout).map_err(|_| unavailable())?;
    rows.retain(|r| {
        valid_backup_id(&r.id)
            && r.uuid().is_some()
            && uuid.is_none_or(|v| r.uuid() == Some(v))
            && r.app().is_some()
            && r.trigger().is_some()
            && r.tags.iter().any(|t| t == identity::FORMAT_TAG)
    });
    rows.sort_by(|a, b| b.time.cmp(&a.time));
    Ok(rows)
}

pub async fn list(State(p): State<Arc<Platform>>) -> Result<Response, ApiError> {
    let dest = repository(&p).await?;
    let snapshots = snapshots(&p, &dest, None).await?;
    let local =
        p.db.run(|c| db::list_apps(c))
            .await?
            .into_iter()
            .map(|a| (a.app_uuid, a.id))
            .collect::<HashMap<_, _>>();
    let rows = snapshots
        .into_iter()
        .map(|r| {
            let uuid = r.uuid().expect("validated tag");
            json!({
                "id": r.id, "app_id": r.app(), "app_uuid": uuid,
                "local_app_id": local.get(uuid), "hostname": r.hostname,
                "trigger": r.trigger(), "created_at": r.time
            })
        })
        .collect::<Vec<_>>();
    Ok(Json(json!({"snapshots":rows})).into_response())
}

pub async fn recover(
    State(p): State<Arc<Platform>>,
    AppPath(id): AppPath<String>,
    JsonBody(options): JsonBody<crate::portability::ImportOptions>,
) -> Result<Response, ApiError> {
    if !valid_backup_id(&id) {
        return Err(backup_not_found());
    }
    let dest = repository(&p).await?;
    let snap = snapshots(&p, &dest, None)
        .await?
        .into_iter()
        .find(|r| r.id == id)
        .ok_or_else(backup_not_found)?;
    let tmp = materialize(&p, dest.settings.command(&p.backups.root), snap).await?;
    crate::portability::import_snapshot(p, &tmp.0, options).await
}

pub(super) async fn dump(p: &Arc<Platform>, row: &db::BackupRow) -> Result<Incoming, ApiError> {
    let (cmd, snap) = snapshot_command(p, row).await?;
    materialize(p, cmd, snap).await
}

/// D113: a remote snapshot is only recovered when its tags and its archive's own
/// `backup.json` state the same identity.
fn archive_matches(snap: &Snapshot, meta: &BackupMetadata) -> bool {
    meta.app_uuid.as_deref() == snap.uuid()
        && snap.trigger() == Some(&meta.trigger)
        && meta.format_version == archive::FORMAT_VERSION
        && snap.agrees(&Identity::of_metadata(meta))
}

// Stream a tar into a stored ZIP, never extracting repository-controlled paths.
// Restic's compressed ZIP can exceed the portable reader's compression ratio.
async fn materialize(
    p: &Arc<Platform>,
    mut cmd: Command,
    snap: Snapshot,
) -> Result<Incoming, ApiError> {
    let tmp = Incoming(p.backups.root.join(format!(
        "{INCOMING_PREFIX}{}.zip",
        crypto::random_hex::<32>()
    )));
    let file = archive::new_file(&tmp.0)?;
    let (reader, writer) = std::io::pipe().map_err(|_| unavailable())?;
    let mut child = cmd
        .args(["dump", "--archive", "tar", &snap.id, "/"])
        .stdout(writer)
        .spawn()
        .map_err(|_| unavailable())?;
    drop(cmd);
    let p = p.clone();
    let deadline = Instant::now() + BACKUP_TIMEOUT;
    let convert = tokio::task::spawn_blocking(move || {
        let mut tar = tar::Archive::new(reader);
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let mut size = 0_u64;
        for (index, item) in tar.entries().map_err(|_| unavailable())?.enumerate() {
            let item = item.map_err(|_| unavailable())?;
            let (name, dir) = archive::path(&item.path_bytes()).map_err(|_| unavailable())?;
            let kind = item.header().entry_type();
            let len = item.size();
            size = size.saturating_add(len).saturating_add(BLOCK);
            if index >= archive::OWN.limits.entries
                || size > archive::OWN.limits.archive_bytes
                || len > archive::OWN.limits.file_bytes
                || Instant::now() >= deadline
            {
                return Err(unavailable());
            }
            if dir && kind.is_dir() {
                zip.add_directory(format!("{name}/"), options)
                    .map_err(|_| unavailable())?;
            } else if !dir && kind.is_file() {
                zip.start_file(&name, options.large_file(len >= u32::MAX as u64))
                    .map_err(|_| unavailable())?;
                archive::transfer(
                    &p,
                    item,
                    &mut zip,
                    len,
                    deadline,
                    false,
                    name.starts_with("release/") && name != crate::custom::ARCHIVED,
                )?;
            } else {
                return Err(unavailable());
            }
        }
        std::io::copy(&mut tar.into_inner(), &mut std::io::sink()).map_err(|_| unavailable())?;
        zip.finish().map_err(|_| unavailable())?;
        let meta = verify_archive(&p, &tmp.0, snap.app().ok_or_else(unavailable)?)
            .map_err(|_| unavailable())?;
        if !archive_matches(&snap, &meta) {
            return Err(ApiError::validation(
                "snapshot identity does not match the archive",
            ));
        }
        Ok(tmp)
    });
    timeout(BACKUP_TIMEOUT, async {
        let tmp = convert.await.map_err(|_| unavailable())??;
        if !child.wait().await.map_err(|_| unavailable())?.success() {
            return Err(unavailable());
        }
        Ok(tmp)
    })
    .await
    .map_err(|_| unavailable())?
}

/// D113: a snapshot's tags are read back exactly as the archive states them. A tag that
/// disagrees is a refusal; a tag the snapshot does not carry is not a disagreement.
#[cfg(test)]
mod tests {
    use super::*;

    fn meta() -> BackupMetadata {
        BackupMetadata {
            format_version: archive::FORMAT_VERSION,
            app_uuid: Some("0f0e0d0c-0b0a-4908-8706-050403020100".into()),
            app_id: "notes".into(),
            release: "1.0.0".into(),
            trigger: "pre_activation".into(),
            captured_at: "2026-01-01T00:00:00Z".into(),
            pocketbase: "0.43.1".into(),
            files: BTreeMap::new(),
            variables: true,
            data: false,
            platform_settings: BTreeMap::new(),
            backup_settings: None,
            release_notes: None,
        }
    }
    fn snapshot(tags: Vec<String>) -> Snapshot {
        Snapshot {
            id: "a".repeat(64),
            hostname: "https://example.test".into(),
            time: "2026-01-01T00:00:00Z".into(),
            tags,
        }
    }
    fn tags_of(m: &BackupMetadata) -> Vec<String> {
        identity::tags(m)
    }

    #[test]
    fn unified_tags_read_back_the_archive_identity() {
        let m = meta();
        let snap = snapshot(tags_of(&m));
        assert_eq!(snap.uuid(), m.app_uuid.as_deref());
        assert_eq!(snap.app(), Some("notes"));
        assert_eq!(snap.trigger(), Some("pre_activation"));
        assert!(snap.agrees(&Identity::of_metadata(&m)));
        let row = db::BackupRow {
            app_uuid: m.app_uuid.clone(),
            repository: None,
            app_id: m.app_id.clone(),
            snapshot: "a".repeat(64),
            trigger: m.trigger.clone(),
            release: m.release.clone(),
            created_at: m.captured_at.clone(),
            size_bytes: 0,
            files: 0,
            variables: m.variables,
            data: m.data,
            schedule_id: None,
            notes: None,
            pocketbase: Some(m.pocketbase.clone()),
        };
        assert!(snap.agrees(&Identity::of_row(&row)));
    }

    #[test]
    fn recovery_needs_the_tags_and_the_archive_to_state_the_same_identity() {
        let m = meta();
        assert!(archive_matches(&snapshot(tags_of(&m)), &m));
        // A tag edited outside the gateway is refused.
        let mut tags = tags_of(&m);
        let slot = tags.iter_mut().find(|t| t.starts_with("data=")).unwrap();
        *slot = "data=true".into();
        assert!(!archive_matches(&snapshot(tags), &m));
        // A foreign archive cannot be adopted by a snapshot's tags.
        let mut other = meta();
        other.app_uuid = Some("11111111-2222-4333-8444-555555555555".into());
        assert!(!archive_matches(&snapshot(tags_of(&m)), &other));
    }

    #[test]
    fn a_snapshot_before_the_unified_identity_is_still_read() {
        // The earlier three tags (a bare trigger) keep working: the missing unified fields
        // are not a disagreement.
        let snap = snapshot(vec![
            "app-backup-v3".into(),
            "app-uuid=0f0e0d0c-0b0a-4908-8706-050403020100".into(),
            "app=notes".into(),
            "pre_activation".into(),
        ]);
        assert_eq!(snap.trigger(), Some("pre_activation"));
        assert!(snap.agrees(&Identity::of_metadata(&meta())));
    }

    #[test]
    fn a_tag_that_disagrees_with_the_archive_is_refused() {
        for (key, wrong) in [
            ("app", "other"),
            ("trigger", "manual"),
            ("release", "2.0.0"),
            ("pocketbase", "0.44.0"),
            ("captured_at", "2026-02-02T00:00:00Z"),
            ("variables", "false"),
            ("data", "true"),
        ] {
            let mut tags = tags_of(&meta());
            let prefix = format!("{key}=");
            let slot = tags
                .iter_mut()
                .find(|t| t.starts_with(&prefix))
                .expect("tag present");
            *slot = format!("{prefix}{wrong}");
            assert!(
                !snapshot(tags).agrees(&Identity::of_metadata(&meta())),
                "{key}={wrong} must not agree"
            );
        }
        // Any key the snapshot states twice is refused outright, whatever it says.
        let mut tags = tags_of(&meta());
        tags.push("release=1.0.0".into());
        assert!(!snapshot(tags).agrees(&Identity::of_metadata(&meta())));
    }
}
