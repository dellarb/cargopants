//! D59: platform-owned local backups and deliberate same-app restore.
//!
//! A backup is one ZIP archive of the app's **active release pair**: `pb_data` (PocketBase's
//! SQLite databases, including their consistent on-disk state, and local uploads) plus the
//! active release tree (`release/`). Both are captured together while the app's worker is
//! stopped under the existing per-app operation lock and `maintenance` lifecycle, so the
//! copy is consistent by construction.
//!
//! Archives live in `<data>/backups/<app id>/<trigger>/<backup id>.zip`: the directory
//! embeds the app's stable identity and the trigger, one count-bounded set per trigger. The
//! data directory is the single bind mount; there is no second mount, daemon, package or
//! remote backend. Archives are plain (unencrypted) ZIPs written mode 0600 inside a 0700
//! directory owned by the platform user — see `docs/production.md` for the exact storage and
//! encryption behaviour. Workers run as their own identity and can read neither the archives
//! nor another app's.
//!
//! Host state is never captured: the platform DB, keys, credentials, variables, logs, other
//! apps, the backup directory itself and any external storage an app's own settings point at.
//!
//! Triggers are per-app and off by default: a bounded interval and a required pre-activation
//! backup. Retention is separate per trigger and bounded. Restore is manual only, requires an
//! explicit confirmation, binds the archive to its app, stages and validates the exact
//! archive before any rename, keeps the original until the restored pair passes readiness,
//! and recovers a coherent pair after an interruption.

use crate::{
    activation::{Attempt, archive_error, random_hex},
    api::JsonBody,
    db,
    error::ApiError,
    logs::Level,
    platform::{POCKETBASE_VERSION, Platform},
    release,
};
use axum::{
    Json,
    extract::{Path as AppPath, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex as StdMutex},
    time::{Duration, Instant},
};
use tokio::time::sleep;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use crate::portability::archive::{self, BLOCK};

/// One archive build or extraction is bounded. A timeout is a failed backup, never a
/// silently incomplete one.
pub const BACKUP_TIMEOUT: Duration = Duration::from_secs(600);
const SCHEDULER_TICK: Duration = Duration::from_secs(20);
const SKIP_LOG_EVERY: Duration = Duration::from_secs(60);
const METADATA_BYTES: u64 = 16 * 1024 * 1024;
const INCOMING_PREFIX: &str = ".incoming-";
const RESTORE_STAGE_PREFIX: &str = ".restore-stage-";
const RESTORE_OLD: &str = ".restore-old";
const LEDGER_LIMIT: u32 = 200;

/// The exact entry-name rules of a backup archive. Written and read by the platform only,
/// but validated on both sides as if it came from outside: `pb_data/…` is a portable path,
/// `release/…` obeys the D7 release path rules, and `backup.json` is the single root file.
fn backup_path(raw: &[u8]) -> Result<(String, bool), release::ArchiveError> {
    if let Some(relative) = raw.strip_prefix(b"release/").filter(|s| !s.is_empty()) {
        let (name, directory) = release::check_path(relative)?;
        if relative.strip_suffix(b"/").unwrap_or(relative) != name.as_bytes() {
            return Err(release::invalid("backup paths must be NFC", Some(&name)));
        }
        return Ok((format!("release/{name}"), directory));
    }
    let (name, directory) = release::portable_path(raw)?;
    if raw.strip_suffix(b"/").unwrap_or(raw) != name.as_bytes() {
        return Err(release::invalid("backup paths must be NFC", Some(&name)));
    }
    let known = match name.split_once('/') {
        Some(("pb_data", _)) => true,
        _ => match name.as_str() {
            "pb_data" | "release" => directory,
            crate::naming::BACKUP_METADATA_FILE => !directory,
            _ => false,
        },
    };
    if !known {
        return Err(release::invalid("unexpected backup entry", Some(&name)));
    }
    Ok((name, directory))
}

/// Why one backup attempt did not produce a usable archive. Safe to log and return: it never
/// contains a credential, file contents or an absolute host path.
#[derive(Debug)]
pub struct Failure {
    pub reason: String,
    /// The data filesystem would breach the host floor.
    pub space: bool,
    /// The archive (or the data) exceeds the documented bound.
    pub too_large: bool,
}
impl Failure {
    fn new(reason: impl Into<String>) -> Failure {
        Failure {
            reason: reason.into(),
            space: false,
            too_large: false,
        }
    }
    fn space(reason: impl Into<String>) -> Failure {
        Failure {
            reason: reason.into(),
            space: true,
            too_large: false,
        }
    }
    fn too_large(reason: impl Into<String>) -> Failure {
        Failure {
            reason: reason.into(),
            space: false,
            too_large: true,
        }
    }
}

/// Which trigger produced an archive. The value is part of the archive's immutable identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    Scheduled,
    PreActivation,
}
impl Trigger {
    pub fn as_str(self) -> &'static str {
        match self {
            Trigger::Scheduled => "scheduled",
            Trigger::PreActivation => "pre_activation",
        }
    }
    fn parse(s: &str) -> Option<Trigger> {
        match s {
            "scheduled" => Some(Trigger::Scheduled),
            "pre_activation" => Some(Trigger::PreActivation),
            _ => None,
        }
    }
}

/// Backup bookkeeping shared by every app: nothing global is locked (each app's own
/// operation lock serialises its backups), and a busy app is a logged skip.
pub struct Backups {
    /// `<data>/backups`.
    pub root: PathBuf,
    /// One logged skip per app per minute instead of one per scheduler tick.
    skips: StdMutex<HashMap<String, Instant>>,
}

impl Backups {
    pub fn new(data: &Path) -> Backups {
        Backups {
            root: data.join(crate::naming::BACKUP_DIR),
            skips: StdMutex::new(HashMap::new()),
        }
    }

    pub fn repo_label(&self) -> String {
        crate::naming::BACKUP_DIR.to_string()
    }

    /// `<data>/backups/<app>/<trigger>` — the immutable identity is in the path.
    pub fn dir(&self, app: &str, trigger: Trigger) -> PathBuf {
        self.root.join(app).join(trigger.as_str())
    }

    pub fn archive(&self, app: &str, trigger: Trigger, id: &str) -> PathBuf {
        self.dir(app, trigger).join(format!("{id}.zip"))
    }

    fn create_root(&self) -> std::io::Result<()> {
        let mut b = fs::DirBuilder::new();
        b.recursive(true).mode(0o700);
        b.create(&self.root)?;
        // Re-assert the private mode even if the directory pre-existed with wider bits.
        fs::set_permissions(&self.root, fs::Permissions::from_mode(0o700))
    }

    fn create_dir(&self, dir: &Path) -> std::io::Result<()> {
        let mut b = fs::DirBuilder::new();
        b.recursive(true).mode(0o700);
        b.create(dir)?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
    }
}

// ------------------------------------------------------------------ settings and views

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SettingsPatch {
    scheduled: Option<bool>,
    interval_minutes: Option<u32>,
    pre_activation: Option<bool>,
    keep_scheduled: Option<u32>,
    keep_pre_activation: Option<u32>,
}

fn settings_json(s: &db::BackupSettings) -> Value {
    json!({
        "scheduled": s.scheduled,
        "interval_minutes": s.interval_minutes,
        "pre_activation": s.pre_activation,
        "keep_scheduled": s.keep_scheduled,
        "keep_pre_activation": s.keep_pre_activation,
    })
}

fn backup_json(r: &db::BackupRow) -> Value {
    json!({
        "id": r.snapshot,
        "short_id": r.snapshot.chars().take(8).collect::<String>(),
        "trigger": r.trigger,
        "release": r.release,
        "created_at": r.created_at,
        "size_bytes": r.size_bytes,
        "files": r.files,
    })
}

/// `GET /apps/{id}/backups`: settings, last-attempt status and the recorded history. No
/// archive is opened here, so a long backup cannot stall a read.
pub async fn view(
    State(p): State<Arc<Platform>>,
    AppPath(id): AppPath<String>,
) -> Result<Response, ApiError> {
    Ok(Json(p.backups_view(&id).await?).into_response())
}

/// `PATCH /apps/{id}/backups`: settings are pure platform state; nothing runs implicitly.
pub async fn patch(
    State(p): State<Arc<Platform>>,
    AppPath(id): AppPath<String>,
    JsonBody(body): JsonBody<std::collections::BTreeMap<String, Value>>,
) -> Result<Response, ApiError> {
    let patch: SettingsPatch = serde_json::from_value(Value::Object(body.into_iter().collect()))
        .map_err(|e| ApiError::bad_request(format!("invalid backup settings: {e}")))?;
    if patch.scheduled.is_none()
        && patch.interval_minutes.is_none()
        && patch.pre_activation.is_none()
        && patch.keep_scheduled.is_none()
        && patch.keep_pre_activation.is_none()
    {
        return Err(ApiError::bad_request(
            "at least one backup setting is required",
        ));
    }
    Ok(Json(p.patch_backup_settings(&id, patch).await?).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreRequest {
    /// The exact 64-hex backup ID, never a short ID, `latest` or a path.
    id: String,
    /// Required: a restore replaces the app's data with the archive's copy.
    confirm: bool,
}

/// `POST /apps/{id}/restores`: deliberate, confirmed restore of one recorded archive.
pub async fn restore(
    State(p): State<Arc<Platform>>,
    AppPath(id): AppPath<String>,
    JsonBody(body): JsonBody<RestoreRequest>,
) -> Result<Response, ApiError> {
    Ok(Json(p.restore_backup(&id, &body).await?).into_response())
}

fn backup_not_found() -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "backup_not_found",
        "no such backup for this app; list the app's backups and use the exact ID",
    )
}

fn app_undeployed() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "app_undeployed",
        "activate a release before restoring; there is no active release pair to validate",
    )
}

fn release_missing(release: &str) -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "backup_release_missing",
        "the backup's release is no longer stored for this app, so its code cannot be validated; restore aborted with the app unchanged",
    )
    .details(json!({ "release": release }))
}

fn restore_failed(reason: impl Into<String>) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "restore_failed",
        reason.into(),
    )
}

pub(crate) fn valid_backup_id(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The archive metadata: the pair's binding, provenance and per-file digests. Written as
/// `backup.json` inside the archive and verified on restore before anything is extracted.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BackupMetadata {
    format_version: u32,
    app_id: String,
    release: String,
    trigger: String,
    captured_at: String,
    pocketbase: String,
    files: BTreeMap<String, String>,
}

/// Due when the last attempt is at least one interval old; a never-attempted enabled app is
/// due at the next tick. Intervals are bounded (1 minute to 7 days).
fn due(now: time::OffsetDateTime, last_attempt: Option<&str>, interval_minutes: u32) -> bool {
    match last_attempt.and_then(db::parse_time) {
        None => true,
        Some(at) => now >= at + time::Duration::minutes(i64::from(interval_minutes)),
    }
}

fn next_due(last_attempt: Option<&str>, interval_minutes: u32) -> Option<String> {
    Some(db::fmt(
        last_attempt.and_then(db::parse_time)?
            + time::Duration::minutes(i64::from(interval_minutes)),
    ))
}

/// Validate settings before they are stored, so the scheduler and retention can trust them.
fn validate_settings(s: &db::BackupSettings) -> Result<(), ApiError> {
    let bounds = |field: &str, v: u32, lo: u32, hi: u32| {
        if !(lo..=hi).contains(&v) {
            return Err(
                ApiError::validation(format!("{field} must be between {lo} and {hi}"))
                    .details(json!({"field": field})),
            );
        }
        Ok(())
    };
    bounds(
        "interval_minutes",
        s.interval_minutes,
        db::MIN_BACKUP_INTERVAL_MINUTES,
        db::MAX_BACKUP_INTERVAL_MINUTES,
    )?;
    bounds("keep_scheduled", s.keep_scheduled, 1, db::MAX_BACKUP_KEEP)?;
    bounds(
        "keep_pre_activation",
        s.keep_pre_activation,
        1,
        db::MAX_BACKUP_KEEP,
    )?;
    Ok(())
}

// ------------------------------------------------------------------ archive I/O (blocking)

struct Built {
    id: String,
    size_bytes: i64,
    files: i64,
    created_at: String,
}

fn io_error(e: std::io::Error) -> Failure {
    match e.raw_os_error() {
        Some(libc::ENOSPC | libc::EDQUOT) => Failure::space("the data filesystem is out of space"),
        _ => Failure::new(format!("backup filesystem: {e}")),
    }
}

/// Write the archive to a private incoming file and publish it atomically. Runs on the
/// blocking pool: it streams `pb_data/` and `release/` straight from the (stopped) app tree,
/// so no second copy of the data is staged on disk.
fn build_archive(
    p: &Platform,
    app: &str,
    release_version: &str,
    trigger: Trigger,
    data: &Path,
    release_dir: &Path,
    deadline: Instant,
) -> Result<Built, Failure> {
    p.backups.create_root().map_err(io_error)?;
    let dir = p.backups.dir(app, trigger);
    p.backups.create_dir(&dir).map_err(io_error)?;
    // Enumerate first: the bound is checked before any byte is written.
    let mut entries = Vec::new();
    archive::list_tree(data, &mut entries, "pb_data".into(), deadline).map_err(|e| {
        Failure::too_large(format!("the app data cannot be backed up: {}", e.message))
    })?;
    archive::list_tree(release_dir, &mut entries, "release".into(), deadline).map_err(|e| {
        Failure::too_large(format!(
            "the release tree cannot be backed up: {}",
            e.message
        ))
    })?;
    let total: u64 = entries.iter().filter_map(|e| e.size).sum();
    let count = entries.iter().filter(|e| e.size.is_some()).count() as i64;
    if total > archive::BACKUP_LIMITS.total_bytes
        || entries.iter().any(|e| {
            e.size
                .is_some_and(|n| n > archive::BACKUP_LIMITS.file_bytes)
        })
    {
        return Err(Failure::too_large(format!(
            "the app data ({} bytes, {count} files) exceeds the documented backup bound",
            total
        )));
    }
    p.check_physical_space(total.saturating_add((entries.len() as u64 + 8) * BLOCK))
        .map_err(|e| {
            Failure::space(format!(
                "the backup would breach the host floor: {}",
                e.message
            ))
        })?;
    let id = random_hex_long();
    let incoming = p.backups.root.join(format!("{INCOMING_PREFIX}{id}.zip"));
    let file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&incoming)
        .map_err(io_error)?;
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let mut zip = ZipWriter::new(file);
    let mut files = BTreeMap::new();
    for entry in &entries {
        if Instant::now() >= deadline {
            drop(zip);
            let _ = fs::remove_file(&incoming);
            return Err(Failure::new("the backup exceeded its time limit"));
        }
        p.check_physical_space(BLOCK).map_err(|e| {
            Failure::space(format!(
                "the backup would breach the host floor: {}",
                e.message
            ))
        })?;
        match entry.size {
            Some(size) => {
                zip.start_file(&entry.name, options)
                    .map_err(|_| Failure::new("the archive could not be written"))?;
                let reader = archive::read_file(&entry.source)
                    .map_err(|e| Failure::new(format!("backup filesystem: {}", e.message)))?;
                let release_file = entry.name.starts_with("release/");
                let digest =
                    archive::transfer(p, reader, &mut zip, size, deadline, false, release_file)
                        .map_err(|e| {
                            Failure::new(format!("writing {}: {}", entry.name, e.message))
                        })?;
                files.insert(entry.name.clone(), digest);
            }
            None => zip
                .add_directory(format!("{}/", entry.name), options)
                .map_err(|_| Failure::new("the archive could not be written"))?,
        }
    }
    let created_at = db::now_string();
    let metadata = BackupMetadata {
        format_version: 1,
        app_id: app.to_string(),
        release: release_version.to_string(),
        trigger: trigger.as_str().to_string(),
        captured_at: created_at.clone(),
        pocketbase: POCKETBASE_VERSION.to_string(),
        files,
    };
    let bytes = serde_json::to_vec(&metadata)
        .map_err(|_| Failure::new("the backup metadata could not be encoded"))?;
    if bytes.len() as u64 > METADATA_BYTES {
        drop(zip);
        let _ = fs::remove_file(&incoming);
        return Err(Failure::too_large("the backup metadata exceeds its bound"));
    }
    p.check_physical_space(bytes.len() as u64 + BLOCK)
        .map_err(|e| {
            Failure::space(format!(
                "the backup would breach the host floor: {}",
                e.message
            ))
        })?;
    zip.start_file(crate::naming::BACKUP_METADATA_FILE, options)
        .map_err(|_| Failure::new("the archive could not be written"))?;
    zip.write_all(&bytes)
        .map_err(|_| Failure::new("the archive could not be written"))?;
    let file = zip
        .finish()
        .map_err(|_| Failure::new("the archive could not be written"))?;
    file.sync_all().map_err(io_error)?;
    let size = file.metadata().map_err(io_error)?.len() as i64;
    drop(file);
    // Verify what was written before publishing: the archive must reopen and match its
    // own metadata. A failure leaves no published archive.
    if let Err(reason) = verify_archive(p, &incoming, app) {
        let _ = fs::remove_file(&incoming);
        return Err(Failure::new(format!(
            "the written archive did not verify: {reason}"
        )));
    }
    let published = p.backups.archive(app, trigger, &id);
    fs::rename(&incoming, &published).map_err(|e| {
        let _ = fs::remove_file(&incoming);
        io_error(e)
    })?;
    archive::sync_dir(&dir)
        .map_err(|e| Failure::new(format!("backup directory: {}", e.message)))?;
    Ok(Built {
        id,
        size_bytes: size,
        files: count,
        created_at,
    })
}

/// Reopen and fully inspect a freshly written archive (entry rules, sizes, digests). This is
/// the same validation restore applies, so a published archive is always restorable.
fn verify_archive(p: &Platform, path: &Path, app: &str) -> Result<(), String> {
    let deadline = Instant::now() + BACKUP_TIMEOUT;
    let extracted = inspect_and_extract(p, path, None, deadline).map_err(|e| e.message)?;
    let meta = extracted.metadata;
    if meta.app_id != app {
        return Err("the archive belongs to another app".into());
    }
    Ok(())
}

struct Extracted {
    metadata: BackupMetadata,
}

/// Validate an archive and, when `target` is given, extract it there. Every entry's size and
/// digest must match `backup.json`, paths obey the backup rules, and nothing outside the
/// staging tree can be addressed. Used both to verify a new archive and to stage a restore.
fn inspect_and_extract(
    p: &Platform,
    path: &Path,
    target: Option<&Path>,
    deadline: Instant,
) -> Result<Extracted, ApiError> {
    let (mut zip, headers) = archive::open_zip(path, deadline)?;
    let plan = release::inspect_entries(
        &mut zip,
        headers,
        &archive::BACKUP_LIMITS,
        archive::BACKUP_LIMITS.entries,
        |raw| {
            if Instant::now() >= deadline {
                return Err(release::ArchiveError::Timeout);
            }
            backup_path(raw)
        },
    )
    .map_err(archive_error)?;
    let entry = plan
        .files
        .iter()
        .find(|e| e.path == crate::naming::BACKUP_METADATA_FILE)
        .ok_or_else(|| ApiError::validation("the backup archive has no metadata"))?;
    if entry.size > METADATA_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            "the backup metadata exceeds its bound",
        ));
    }
    let mut bytes = Vec::new();
    zip.by_index(entry.index)
        .map_err(|_| ApiError::validation("the backup metadata is unreadable"))?
        .take(entry.size + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ApiError::validation("the backup metadata is unreadable"))?;
    if bytes.len() as u64 != entry.size {
        return Err(ApiError::validation("the backup metadata is incomplete"));
    }
    let metadata: BackupMetadata = serde_json::from_slice(&bytes)
        .map_err(|_| ApiError::validation("the backup metadata is invalid"))?;
    if metadata.format_version != 1 {
        return Err(ApiError::validation(
            "unsupported backup archive format version",
        ));
    }
    if metadata.pocketbase != POCKETBASE_VERSION {
        return Err(restore_failed(format!(
            "this backup was taken under PocketBase {} but the platform bundles {POCKETBASE_VERSION}; refusing to restore data across versions",
            metadata.pocketbase.chars().take(32).collect::<String>()
        )));
    }
    if !plan.files.iter().any(|e| e.path == "pb_data/data.db") {
        return Err(ApiError::validation(
            "the backup archive has no pb_data/data.db",
        ));
    }
    if metadata.files.len() + 1 != plan.files.len()
        || metadata
            .files
            .contains_key(crate::naming::BACKUP_METADATA_FILE)
    {
        return Err(ApiError::validation(
            "the backup metadata does not describe exactly the archive's files",
        ));
    }
    let Some(target) = target else {
        return Ok(Extracted { metadata });
    };
    let mut dirs = std::collections::BTreeSet::new();
    fn make(
        path: &Path,
        root: &Path,
        dirs: &mut std::collections::BTreeSet<PathBuf>,
    ) -> Result<(), ApiError> {
        if path == root || dirs.contains(path) {
            return Ok(());
        }
        match path.parent() {
            Some(parent) => make(parent, root, dirs)?,
            None => return Ok(()),
        }
        fs::create_dir(path).map_err(|e| map_io(&e))?;
        dirs.insert(path.to_path_buf());
        Ok(())
    }
    for dir in &plan.directories {
        let dest = target.join(dir);
        make(&dest, target, &mut dirs)?;
    }
    for file in &plan.files {
        if file.path == crate::naming::BACKUP_METADATA_FILE {
            continue;
        }
        let dest = target.join(&file.path);
        make(dest.parent().unwrap_or(target), target, &mut dirs)?;
        let reader = zip
            .by_index(file.index)
            .map_err(|_| ApiError::validation("an archive entry is unreadable"))?;
        let mut out = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&dest)
            .map_err(|e| map_io(&e))?;
        let relative = file.path.strip_prefix("release/");
        let digest = archive::transfer(
            p,
            reader,
            &mut out,
            file.size,
            deadline,
            true,
            relative.is_some(),
        )?;
        if metadata.files.get(&file.path) != Some(&digest) {
            return Err(ApiError::validation(
                "an archive file does not match its recorded digest",
            ));
        }
        out.sync_all().map_err(|e| map_io(&e))?;
        p.check_physical_space(BLOCK)?;
    }
    Ok(Extracted { metadata })
}

fn map_io(e: &std::io::Error) -> ApiError {
    match e.raw_os_error() {
        Some(libc::ENOSPC | libc::EDQUOT) => ApiError::new(
            StatusCode::INSUFFICIENT_STORAGE,
            "insufficient_storage",
            "the data filesystem is out of space",
        ),
        _ => ApiError::internal("backup extraction", e.kind()),
    }
}

/// 64 lowercase hex characters: the archive's immutable, unguessable identity.
fn random_hex_long() -> String {
    crate::crypto::random::<32>()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

// ------------------------------------------------------------------ Platform operations

impl Platform {
    pub(crate) async fn backups_view(&self, id: &str) -> Result<Value, ApiError> {
        let app = self.app_row(id).await?;
        let idc = id.to_string();
        let (settings, rows) = self
            .db
            .run(move |c| {
                Ok::<_, rusqlite::Error>((
                    db::backup_settings(c, &idc)?,
                    db::list_backups(c, &idc, LEDGER_LIMIT)?,
                ))
            })
            .await?;
        let next = settings
            .scheduled
            .then(|| {
                next_due(
                    settings.last_attempt_at.as_deref(),
                    settings.interval_minutes,
                )
            })
            .flatten();
        Ok(json!({
            "app_id": app.id,
            "settings": settings_json(&settings),
            "status": {
                "last_attempt_at": settings.last_attempt_at,
                "last_outcome": settings.last_outcome,
                "last_error": settings.last_error,
                "next_scheduled_at": next,
            },
            "store": {
                "path": self.backups.repo_label(),
                "initialized": self.backups.root.is_dir(),
                "backups": rows.len(),
            },
            "backups": rows.iter().map(backup_json).collect::<Vec<_>>(),
        }))
    }

    pub(crate) async fn patch_backup_settings(
        &self,
        id: &str,
        patch: SettingsPatch,
    ) -> Result<Value, ApiError> {
        let app = self.app_row(id).await?;
        let idc = app.id.clone();
        let changed = self
            .db
            .run(move |c| {
                let mut s = db::backup_settings(c, &idc)?;
                if let Some(v) = patch.scheduled {
                    s.scheduled = v;
                }
                if let Some(v) = patch.interval_minutes {
                    s.interval_minutes = v;
                }
                if let Some(v) = patch.pre_activation {
                    s.pre_activation = v;
                }
                if let Some(v) = patch.keep_scheduled {
                    s.keep_scheduled = v;
                }
                if let Some(v) = patch.keep_pre_activation {
                    s.keep_pre_activation = v;
                }
                Ok::<_, rusqlite::Error>(s)
            })
            .await?;
        validate_settings(&changed)?;
        let idc = app.id.clone();
        let stored = changed.clone();
        self.db
            .run(move |c| db::put_backup_settings(c, &idc, &stored))
            .await?;
        self.logs.lifecycle(
            &app.id,
            Level::Info,
            "backup settings changed".into(),
            json!({
                "operation": "backup_settings",
                "scheduled": changed.scheduled,
                "interval_minutes": changed.interval_minutes,
                "pre_activation": changed.pre_activation,
                "keep_scheduled": changed.keep_scheduled,
                "keep_pre_activation": changed.keep_pre_activation,
            }),
        );
        self.backups_view(&app.id).await
    }

    /// Build one backup of the app's active release pair. The caller has already stopped the
    /// worker (the scheduled/restore paths do it themselves; activation has just stopped it)
    /// and no other writer exists for this app.
    pub(crate) async fn backup_stopped(
        self: &Arc<Self>,
        id: &str,
        version: &str,
        trigger: Trigger,
    ) -> Result<db::BackupRow, Failure> {
        let app_dir = self.app_dir(id);
        let release_dir = self
            .release_path(id, version)
            .map_err(|e| Failure::new(format!("the active release is not usable: {e}")))?;
        let data_dir = app_dir.join("pb_data");
        if !data_dir.is_dir() {
            return Err(Failure::new("the app has no pb_data to back up"));
        }
        let p = self.clone();
        let (idc, v, dir, rel) = (
            id.to_string(),
            version.to_string(),
            data_dir.clone(),
            release_dir.clone(),
        );
        let built = tokio::task::spawn_blocking(move || {
            build_archive(
                &p,
                &idc,
                &v,
                trigger,
                &dir,
                &rel,
                Instant::now() + BACKUP_TIMEOUT,
            )
        })
        .await
        .map_err(|e| Failure::new(format!("the backup task failed: {e}")))??;
        let row = db::BackupRow {
            app_id: id.to_string(),
            snapshot: built.id,
            trigger: trigger.as_str().to_string(),
            release: version.to_string(),
            created_at: built.created_at,
            size_bytes: built.size_bytes,
            files: built.files,
        };
        let stored = row.clone();
        let at = db::now_string();
        let idc = id.to_string();
        self.db
            .run(move |c| {
                db::insert_backup(c, &stored)?;
                db::record_backup_attempt(c, &idc, &at, "snapshot", None)
            })
            .await
            .map_err(|e| Failure::new(format!("recording the backup: {e}")))?;
        self.logs.lifecycle(
            id,
            Level::Info,
            format!(
                "backup {} complete ({} trigger, v{version})",
                row.snapshot.chars().take(8).collect::<String>(),
                trigger.as_str()
            ),
            json!({
                "operation": "backup",
                "trigger": trigger.as_str(),
                "release": version,
                "backup": row.snapshot,
                "size_bytes": row.size_bytes,
                "files": row.files,
            }),
        );
        // Rotation only ever runs after a complete archive is published, so the last good
        // backup is never removed by a failed attempt.
        self.retain_in_background(&row.app_id, trigger);
        Ok(row)
    }

    /// Count-based rotation for one app and trigger: delete the rows and files beyond the
    /// configured count. Runs off the request/deploy path.
    fn retain_in_background(self: &Arc<Self>, app_id: &str, trigger: Trigger) {
        let p = self.clone();
        let id = app_id.to_string();
        tokio::spawn(async move {
            let idc = id.clone();
            let settings = match p.db.run(move |c| db::backup_settings(c, &idc)).await {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("app {id}: backup retention: reading settings: {e}");
                    return;
                }
            };
            let keep = match trigger {
                Trigger::Scheduled => settings.keep_scheduled,
                Trigger::PreActivation => settings.keep_pre_activation,
            };
            let idc = id.clone();
            let old = match p
                .db
                .run(move |c| db::backups_beyond(c, &idc, trigger.as_str(), keep))
                .await
            {
                Ok(rows) => rows,
                Err(e) => {
                    eprintln!("app {id}: backup retention: reading history: {e}");
                    return;
                }
            };
            for row in old {
                // Rows first: a crash here leaves an orphan file the startup sweep removes,
                // never a history entry whose archive is already gone.
                let idc = id.clone();
                let snap = row.snapshot.clone();
                if let Err(e) =
                    p.db.run(move |c| db::delete_backups(c, &idc, std::slice::from_ref(&snap)))
                        .await
                {
                    eprintln!("app {id}: backup retention: deleting a row: {e}");
                    return;
                }
                let path = p.backups.archive(
                    &id,
                    Trigger::parse(&row.trigger).unwrap_or(Trigger::Scheduled),
                    &row.snapshot,
                );
                if let Err(e) = tokio::task::spawn_blocking(move || release::remove_tree(&path))
                    .await
                    .expect("backup removal")
                {
                    eprintln!("app {id}: backup retention: removing an archive: {e}");
                }
            }
        });
    }

    /// D59: one scheduled pass. Opt-in apps only, one at a time, and a busy app is a logged
    /// skip that leaves its state exactly as it was.
    pub async fn backup_tick(self: &Arc<Self>, now: time::OffsetDateTime) {
        if self.stopping.load(std::sync::atomic::Ordering::Acquire) {
            return;
        }
        let rows = match self.db.run(|c| db::all_backup_settings(c)).await {
            Ok(r) => r,
            Err(e) => {
                eprintln!("backup scheduler: reading settings: {e}");
                return;
            }
        };
        for (id, settings) in rows {
            if !settings.scheduled
                || !due(
                    now,
                    settings.last_attempt_at.as_deref(),
                    settings.interval_minutes,
                )
            {
                continue;
            }
            let Ok(app) = self.app_row(&id).await else {
                continue;
            };
            if app.lifecycle != "deployed" || app.active_version.is_none() {
                continue;
            }
            self.scheduled_backup(&id, app).await;
        }
    }

    /// A scheduled backup: enter the app's exclusive offline maintenance, drain, stop,
    /// capture, and restore exactly the prior run/sleep/disabled behaviour.
    async fn scheduled_backup(self: &Arc<Self>, id: &str, app: db::AppRow) {
        let rt = self.runtime_for(&app.id, app.port);
        let Ok(_op) = rt.op_lock.clone().try_lock_owned() else {
            self.note_skip(id, "another operation on this app is running");
            return;
        };
        let Ok(app) = self.app_row(id).await else {
            return;
        };
        let (Some(version), "deployed") = (app.active_version.clone(), app.lifecycle.as_str())
        else {
            return;
        };
        if app.activation_intent.is_some() {
            self.note_skip(id, "the app is in another operation");
            return;
        }
        let mode = self.app_mode(id).await;
        let mut slot = rt.worker.lock().await;
        let running = match slot.as_mut() {
            Some(w) => matches!(w.child.try_wait(), Ok(None)),
            None => false,
        };
        if !running {
            drop(slot.take());
            rt.state.store(
                crate::platform::RT_STOPPED,
                std::sync::atomic::Ordering::Release,
            );
        }
        let attempt = Attempt::new(
            &format!("a_{}", random_hex()),
            "backup",
            &version,
            Some(&version),
            &app.lifecycle,
        );
        if let Err(e) = self.enter_maintenance(id, &attempt, None).await {
            drop(slot);
            self.note_skip(
                id,
                &format!("the app could not enter maintenance: {}", e.message),
            );
            return;
        }
        self.drain(&rt).await;
        if rt
            .ordinary_inflight
            .load(std::sync::atomic::Ordering::Acquire)
            > 0
        {
            // Bounded drain failure: nothing was stopped, so finish and keep serving.
            drop(slot);
            self.note_skip(id, "requests did not drain within 5 s");
            if let Err(e) = self.finish(id, Some(&version), None, None, None).await {
                eprintln!("app {id}: recording the backup skip: {}", e.message);
            }
            let _ = self.reload_routes().await;
            return;
        }
        let capacity = match slot.take() {
            Some(w) => Some(self.stop_worker(&rt, w, "backup").await),
            None => None,
        };
        let result = self.backup_stopped(id, &version, Trigger::Scheduled).await;
        // Put the prior behaviour back exactly: restart only a worker that was running. A
        // backup changes neither code nor data, so a dormant, sleeping or disabled app is
        // left as it was and needs no validation start.
        let mut worker = None;
        let mut health = "ok";
        if let Some(capacity) = capacity
            && mode != crate::platform::Mode::Disabled
        {
            match self
                .launch(
                    &rt,
                    id,
                    &version,
                    capacity,
                    crate::lifecycle::StartReason::BackupRestore,
                )
                .await
            {
                Ok(w) => worker = Some(w),
                Err((e, _)) => {
                    health = "start_failed";
                    self.note_start_failure(&rt);
                    self.logs.lifecycle(
                        id,
                        Level::Error,
                        format!("the app did not restart after the backup: {}", e.message),
                        json!({"operation": "backup", "stage": "restart", "release": version}),
                    );
                }
            }
        }
        *slot = worker;
        drop(slot);
        if let Err(e) = self
            .finish(id, Some(&version), Some(health), None, None)
            .await
        {
            eprintln!("app {id}: recording the backup outcome: {}", e.message);
        }
        let _ = self.reload_routes().await;
        if let Err(f) = result {
            let at = db::now_string();
            let reason = f.reason.clone();
            let idc = id.to_string();
            let _ = self
                .db
                .run(move |c| db::record_backup_attempt(c, &idc, &at, "failed", Some(&reason)))
                .await;
            let level = if f.space || f.too_large {
                Level::Warn
            } else {
                Level::Error
            };
            self.logs.lifecycle(
                id,
                level,
                format!("scheduled backup failed: {}", f.reason),
                json!({"operation": "backup", "trigger": "scheduled", "release": version}),
            );
        }
    }

    fn note_skip(&self, id: &str, reason: &str) {
        {
            let mut skips = self.backups.skips.lock().expect("backup skips");
            if let Some(at) = skips.get(id)
                && at.elapsed() < SKIP_LOG_EVERY
            {
                return;
            }
            skips.insert(id.to_string(), Instant::now());
        }
        self.logs.lifecycle(
            id,
            Level::Warn,
            format!("scheduled backup skipped: {reason}"),
            json!({"operation": "backup", "trigger": "scheduled", "outcome": "skipped"}),
        );
    }

    /// The scheduler loop, beside the reconciler and the wake monitor.
    pub async fn backup_loop(self: Arc<Self>) {
        while !self.stopping.load(std::sync::atomic::Ordering::Acquire) {
            self.backup_tick(time::OffsetDateTime::now_utc()).await;
            sleep(SCHEDULER_TICK).await;
        }
    }

    /// Whether this app opted into the required pre-activation backup (default off).
    pub(crate) async fn pre_activation_backup_enabled(&self, id: &str) -> bool {
        let idc = id.to_string();
        self.db
            .run(move |c| db::backup_settings(c, &idc))
            .await
            .map(|s| s.pre_activation)
            .unwrap_or(false)
    }

    /// The required pre-activation backup, taken inside the activation operation that has
    /// already entered maintenance, drained and stopped the worker. A failure is returned as
    /// a start error, so activation aborts before the target release runs and the previous
    /// code and data stay exactly as they were.
    pub(crate) async fn pre_activation_backup(
        self: &Arc<Self>,
        id: &str,
        version: &str,
    ) -> Result<db::BackupRow, crate::lifecycle::StartError> {
        match self
            .backup_stopped(id, version, Trigger::PreActivation)
            .await
        {
            Ok(row) => Ok(row),
            Err(f) => {
                let at = db::now_string();
                let reason = f.reason.clone();
                let idc = id.to_string();
                let _ = self
                    .db
                    .run(move |c| db::record_backup_attempt(c, &idc, &at, "failed", Some(&reason)))
                    .await;
                self.logs.lifecycle(
                    id,
                    Level::Error,
                    format!(
                        "pre-activation backup failed; activation aborted: {}",
                        f.reason
                    ),
                    json!({"operation": "backup", "trigger": "pre_activation", "release": version}),
                );
                Err(crate::lifecycle::StartError {
                    version: version.to_string(),
                    stage: "snapshot",
                    message: format!("the required pre-activation backup failed: {}", f.reason),
                    spawned: false,
                })
            }
        }
    }

    // ---------------------------------------------------------------- restore

    pub(crate) async fn restore_backup(
        self: &Arc<Self>,
        id: &str,
        req: &RestoreRequest,
    ) -> Result<Value, ApiError> {
        if !valid_backup_id(&req.id) {
            return Err(ApiError::bad_request(
                "id must be the exact 64-character lowercase hexadecimal backup ID",
            ));
        }
        if !req.confirm {
            return Err(ApiError::bad_request(
                "confirm must be true: a restore replaces the app's data with the archive's copy",
            ));
        }
        let app = self.app_row(id).await?;
        let rt = self.runtime_for(&app.id, app.port);
        let Ok(_op) = rt.op_lock.clone().try_lock_owned() else {
            return Err(self.busy(id).await);
        };
        let app = self.app_row(id).await?;
        let Some(current) = app
            .active_version
            .clone()
            .filter(|_| app.lifecycle == "deployed")
        else {
            return Err(app_undeployed());
        };
        // Ownership binding: the archive must be recorded *for this app*, by exact ID.
        let idc = id.to_string();
        let wanted = req.id.clone();
        let row = self
            .db
            .run(move |c| db::backup_by_snapshot(c, &idc, &wanted))
            .await?
            .ok_or_else(backup_not_found)?;
        let trigger = Trigger::parse(&row.trigger).ok_or_else(backup_not_found)?;
        let release = row.release.clone();
        let archive_path = self.backups.archive(id, trigger, &row.snapshot);
        if !archive_path.is_file() {
            return Err(backup_not_found());
        }
        let idc = id.to_string();
        let rel = release.clone();
        let release_row = self.db.run(move |c| db::get_release(c, &idc, &rel)).await?;
        let Some(_release_row) = release_row else {
            return Err(release_missing(&release));
        };
        let app_dir = self.app_dir(id);
        let live_release = self
            .release_path(id, &release)
            .map_err(|_| release_missing(&release))?;
        let mode = self.app_mode(id).await;
        let mut slot = rt.worker.lock().await;
        let running = match slot.as_mut() {
            Some(w) => matches!(w.child.try_wait(), Ok(None)),
            None => false,
        };
        if !running {
            drop(slot.take());
            rt.state.store(
                crate::platform::RT_STOPPED,
                std::sync::atomic::Ordering::Release,
            );
        }
        let reserved = if running {
            None
        } else {
            match self.capacity.try_acquire() {
                Some(g) => Some(g),
                None => self.evict_idle(&rt).await,
            }
        };
        if !running && reserved.is_none() {
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "capacity",
                "no worker slot is free to validate the restored data; try again later",
            )
            .state(self.state_of(id).await.unwrap_or(Value::Null)));
        }
        let attempt = Attempt::new(
            &format!("a_{}", random_hex()),
            "restore",
            &release,
            Some(&current),
            &app.lifecycle,
        );
        self.persist_maintenance(id, &attempt, None).await?;
        self.reload_routes().await?;
        self.drain(&rt).await;
        if rt
            .ordinary_inflight
            .load(std::sync::atomic::Ordering::Acquire)
            > 0
        {
            // Nothing has been stopped or changed: leave the app exactly as it was.
            drop(slot);
            drop(reserved);
            if let Err(e) = self.finish(id, Some(&current), None, None, None).await {
                eprintln!("app {id}: recording the aborted restore: {}", e.message);
            }
            let _ = self.reload_routes().await;
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "operation_in_progress",
                "ordinary requests did not drain within 5 s; nothing was restored, try again",
            )
            .state(self.state_of(id).await.unwrap_or(Value::Null)));
        }
        let capacity = match (slot.take(), reserved) {
            (Some(w), _) => Some(self.stop_worker(&rt, w, "restore").await),
            (None, Some(g)) => Some(g),
            (None, None) => None,
        };
        let uid = self.app_uid(id).await.ok();
        let keep = mode == crate::platform::Mode::AlwaysOn
            || (mode == crate::platform::Mode::OnDemand && running);

        // Stage and validate the exact archive before touching the live tree.
        let staged = self
            .stage_restore(&app_dir, id, &archive_path, &row, &live_release)
            .await;
        let (staged_data, stage_dir) = match staged {
            Ok(v) => v,
            Err(e) => {
                let details = e.details.clone();
                let message = e.message.clone();
                self.abort_restore(id, &rt, &current, capacity, mode, running, uid)
                    .await?;
                let mut out = restore_failed(message);
                if let Some(d) = details {
                    out = out.details(*d);
                }
                return Err(out.state(self.state_of(id).await.unwrap_or(Value::Null)));
            }
        };

        // Swap the validated pair in. The original stays at `.restore-old` until the
        // restored pair has passed readiness.
        let old = app_dir.join(RESTORE_OLD);
        let swapped = (|| -> std::io::Result<()> {
            release::remove_tree(&old)?;
            fs::rename(app_dir.join("pb_data"), &old)?;
            fs::rename(&staged_data, app_dir.join("pb_data"))?;
            File::open(&app_dir)?.sync_all()
        })();
        if let Err(e) = swapped {
            // Put back whatever moved; the live tree is authoritative.
            if !app_dir.join("pb_data").is_dir() {
                let _ = fs::rename(&old, app_dir.join("pb_data"));
            }
            release::remove_tree(&stage_dir).ok();
            self.abort_restore(id, &rt, &current, capacity, mode, running, uid)
                .await?;
            return Err(restore_failed(format!(
                "the restored data could not be moved into place: {e}"
            ))
            .state(self.state_of(id).await.unwrap_or(Value::Null)));
        }
        if let (Some(owner), true) = (uid, self.isolation.identities)
            && let Err(e) = crate::isolation::prepare_app_tree(&app_dir, owner)
        {
            // Ownership could not be restored: roll the pair back rather than serve it.
            release::remove_tree(&app_dir.join("pb_data")).ok();
            let _ = fs::rename(&old, app_dir.join("pb_data"));
            let _ = crate::isolation::prepare_app_tree(&app_dir, owner);
            release::remove_tree(&stage_dir).ok();
            self.abort_restore(id, &rt, &current, capacity, mode, running, Some(owner))
                .await?;
            return Err(restore_failed(format!(
                "the restored data could not be handed to the app identity: {e}"
            ))
            .state(self.state_of(id).await.unwrap_or(Value::Null)));
        }

        let Some(capacity) = capacity else {
            // Unreachable: a validation start always reserved a slot.
            release::remove_tree(&old).ok();
            release::remove_tree(&stage_dir).ok();
            return Err(ApiError::internal("restore", "no capacity guard"));
        };
        match self
            .launch(
                &rt,
                id,
                &release,
                capacity,
                crate::lifecycle::StartReason::DataRestore,
            )
            .await
        {
            Ok(w) => {
                let worker = if keep {
                    Some(w)
                } else {
                    drop(self.stop_worker(&rt, w, "restore").await);
                    None
                };
                // The pair is coherent: the original may now go.
                release::remove_tree(&old).ok();
                release::remove_tree(&stage_dir).ok();
                self.finish(id, Some(&release), Some("ok"), None, None)
                    .await?;
                *slot = worker;
                drop(slot);
                self.reload_routes().await?;
                self.logs.lifecycle(
                    id,
                    Level::Info,
                    format!(
                        "restored backup {} (v{}) over v{current}",
                        row.snapshot.chars().take(8).collect::<String>(),
                        row.release
                    ),
                    json!({
                        "operation": "restore",
                        "backup": row.snapshot,
                        "release": release,
                        "previous_release": current,
                        "trigger": row.trigger,
                    }),
                );
                Ok(json!({
                    "app_id": app.id,
                    "id": row.snapshot,
                    "trigger": row.trigger,
                    "release": release,
                    "captured_at": row.created_at,
                    "previous_release": current,
                    "outcome": "restored",
                    "state": self.state_of(id).await.unwrap_or(Value::Null),
                }))
            }
            Err((e, capacity)) => {
                // The restored pair did not pass readiness: roll the whole pair back and put
                // the previous release and data back exactly as they were.
                release::remove_tree(&app_dir.join("pb_data")).ok();
                let _ = fs::rename(&old, app_dir.join("pb_data"));
                if let (Some(uid), true) = (uid, self.isolation.identities) {
                    let _ = crate::isolation::prepare_app_tree(&app_dir, uid);
                }
                release::remove_tree(&stage_dir).ok();
                let mut health = "unknown";
                let mut worker = None;
                if mode != crate::platform::Mode::Disabled
                    && (running || mode == crate::platform::Mode::AlwaysOn)
                {
                    match self
                        .launch(
                            &rt,
                            id,
                            &current,
                            capacity,
                            crate::lifecycle::StartReason::BackupRestore,
                        )
                        .await
                    {
                        Ok(w) => {
                            worker = if keep {
                                Some(w)
                            } else {
                                drop(self.stop_worker(&rt, w, "restore").await);
                                None
                            };
                            health = "ok";
                        }
                        Err((_start, g)) => {
                            drop(g);
                            health = "start_failed";
                            self.note_start_failure(&rt);
                        }
                    }
                }
                self.finish(id, Some(&current), Some(health), None, None)
                    .await?;
                *slot = worker;
                drop(slot);
                self.reload_routes().await?;
                self.logs.lifecycle(
                    id,
                    Level::Error,
                    format!(
                        "restore of {} was rolled back: the restored pair did not start",
                        row.snapshot.chars().take(8).collect::<String>()
                    ),
                    json!({
                        "operation": "restore",
                        "backup": row.snapshot,
                        "release": release,
                        "previous_release": current,
                        "outcome": "rolled_back",
                        "error": e.message,
                    }),
                );
                Err(restore_failed(
                    "the restored release did not start; the previous release and data were put back",
                )
                .details(json!({
                    "id": row.snapshot,
                    "release": release,
                    "previous_release": current,
                    "errors": [{"stage": e.stage, "message": e.message}],
                }))
                .state(self.state_of(id).await.unwrap_or(Value::Null)))
            }
        }
    }

    /// Extract and validate the exact archive into a private staging directory: paths, sizes
    /// and digests from `backup.json`, the app/release binding, a consistent PocketBase DB,
    /// and the release tree hashing to the stored release row's D8 content hash.
    async fn stage_restore(
        self: &Arc<Self>,
        app_dir: &Path,
        app: &str,
        archive_path: &Path,
        row: &db::BackupRow,
        live_release: &Path,
    ) -> Result<(PathBuf, PathBuf), ApiError> {
        let stage = app_dir.join(format!("{RESTORE_STAGE_PREFIX}{}", random_hex()));
        let mut b = fs::DirBuilder::new();
        b.mode(0o700);
        if let Err(e) = b.create(&stage) {
            return Err(restore_failed(format!(
                "the restore staging directory could not be created: {e}"
            )));
        }
        // The extracted copy needs the same headroom as the live data, above the floor.
        let size = fs::metadata(archive_path)
            .map(|m| m.len())
            .map_err(|e| restore_failed(format!("the archive cannot be read: {e}")))?;
        if let Err(e) = self.check_physical_space(size) {
            release::remove_tree(&stage).ok();
            return Err(e);
        }
        let expected_hash = self.release_hash(&row.app_id, &row.release).await;
        let p = self.clone();
        let result = tokio::task::spawn_blocking({
            let archive = archive_path.to_path_buf();
            let stage = stage.clone();
            let app = app.to_string();
            let release = row.release.clone();
            let live = live_release.to_path_buf();
            move || -> Result<(), ApiError> {
                let extracted = inspect_and_extract(
                    &p,
                    &archive,
                    Some(&stage),
                    Instant::now() + BACKUP_TIMEOUT,
                )?;
                if extracted.metadata.app_id != app {
                    return Err(ApiError::validation(
                        "the archive belongs to another app; refusing a cross-app restore",
                    ));
                }
                if extracted.metadata.release != release {
                    return Err(ApiError::validation(
                        "the archive's recorded release does not match its history entry",
                    ));
                }
                let staged_data = stage.join("pb_data");
                let staged_release = stage.join("release");
                for (what, dir) in [("pb_data", &staged_data), ("release", &staged_release)] {
                    if !fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
                        return Err(ApiError::validation(format!(
                            "the archive's {what} is missing or not a directory"
                        )));
                    }
                }
                let db_file = staged_data.join("data.db");
                // The staged copy is disposable: read-write lets SQLite recover a WAL that
                // the stopped worker left behind before the check.
                let conn = rusqlite::Connection::open_with_flags(
                    &db_file,
                    rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
                )
                .map_err(|e| {
                    ApiError::validation(format!(
                        "the archive's PocketBase data has no usable data.db: {e}"
                    ))
                })?;
                let verdict: String = conn
                    .query_row("PRAGMA integrity_check", [], |r| r.get(0))
                    .map_err(|e| {
                        ApiError::validation(format!(
                            "the archive's PocketBase data could not be checked: {e}"
                        ))
                    })?;
                if verdict != "ok" {
                    return Err(ApiError::validation(format!(
                        "the archive's PocketBase data is not consistent: {}",
                        verdict.chars().take(200).collect::<String>()
                    )));
                }
                drop(conn);
                let staged_hash = release::hash_tree(&staged_release)
                    .map_err(|e| ApiError::validation(format!("hashing the archived release: {e}")))?;
                let live_hash = release::hash_tree(&live)
                    .map_err(|e| ApiError::validation(format!("hashing the stored release: {e}")))?;
                if staged_hash != expected_hash || live_hash != expected_hash {
                    return Err(ApiError::validation(
                        "the archive's release tree does not match the stored release; refusing to restore a mismatched pair",
                    ));
                }
                Ok(())
            }
        })
        .await
        .map_err(|e| ApiError::internal("restore staging", e))?;
        match result {
            Ok(()) => Ok((stage.join("pb_data"), stage)),
            Err(e) => {
                release::remove_tree(&stage).ok();
                Err(e)
            }
        }
    }

    async fn release_hash(&self, app: &str, version: &str) -> String {
        let (idc, v) = (app.to_string(), version.to_string());
        self.db
            .run(move |c| db::get_release(c, &idc, &v))
            .await
            .ok()
            .flatten()
            .map(|r| r.content_hash)
            .unwrap_or_default()
    }

    /// Abort a restore before the live tree changed (or after it was put back): record the
    /// failure, put prior behaviour back, and leave the app on its previous release.
    #[allow(clippy::too_many_arguments)]
    async fn abort_restore(
        self: &Arc<Self>,
        id: &str,
        rt: &Arc<crate::platform::AppRuntime>,
        current: &str,
        capacity: Option<crate::platform::CapacityGuard>,
        mode: crate::platform::Mode,
        was_running: bool,
        uid: Option<u32>,
    ) -> Result<(), ApiError> {
        let keep = mode == crate::platform::Mode::AlwaysOn
            || (mode == crate::platform::Mode::OnDemand && was_running);
        let mut worker = None;
        let mut health = "unknown";
        if let Some(capacity) = capacity
            && mode != crate::platform::Mode::Disabled
            && (was_running || mode == crate::platform::Mode::AlwaysOn)
        {
            match self
                .launch(
                    rt,
                    id,
                    current,
                    capacity,
                    crate::lifecycle::StartReason::BackupRestore,
                )
                .await
            {
                Ok(w) => {
                    worker = if keep {
                        Some(w)
                    } else {
                        drop(self.stop_worker(rt, w, "restore").await);
                        None
                    };
                    health = "ok";
                }
                Err((_, _)) => {
                    health = "start_failed";
                    self.note_start_failure(rt);
                }
            }
        }
        if let (Some(uid), true) = (uid, self.isolation.identities) {
            let _ = crate::isolation::prepare_app_tree(&self.app_dir(id), uid);
        }
        self.finish(id, Some(current), Some(health), None, None)
            .await?;
        let mut slot = rt.worker.lock().await;
        *slot = worker;
        drop(slot);
        self.reload_routes().await
    }

    async fn app_mode(&self, id: &str) -> crate::platform::Mode {
        let idc = id.to_string();
        self.db
            .run(move |c| db::get_variable(c, &idc, "PLATFORM_MODE"))
            .await
            .ok()
            .flatten()
            .and_then(|v| crate::platform::Mode::parse(&v))
            .unwrap_or(crate::platform::Mode::OnDemand)
    }

    /// Startup: put back the pre-restore data of any interrupted restore, then sweep
    /// incomplete writes and orphans. Runs before the generic intent recovery clears the
    /// record, so a restore is never reported as an activation and never half applied.
    pub(crate) async fn recover_backups(&self) -> anyhow::Result<()> {
        for (id, _) in self.db.run(|c| db::pending_restores(c)).await? {
            let app_dir = self.app_dir(&id);
            let old = app_dir.join(RESTORE_OLD);
            if fs::symlink_metadata(&old).is_ok_and(|m| m.is_dir()) {
                eprintln!("app {id}: an interrupted restore is rolled back to its previous data");
                release::remove_tree(&app_dir.join("pb_data"))?;
                fs::rename(&old, app_dir.join("pb_data"))?;
                let idc = id.clone();
                if let Some(uid) = self
                    .db
                    .run(move |c| db::get_app(c, &idc))
                    .await?
                    .and_then(|a| a.uid)
                    && self.isolation.identities
                {
                    crate::isolation::prepare_app_tree(&app_dir, uid)?;
                }
            }
            self.sweep_app_restore_dirs(&app_dir);
        }
        self.sweep_backup_archives().await
    }

    fn sweep_app_restore_dirs(&self, app_dir: &Path) {
        let Ok(entries) = fs::read_dir(app_dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with(RESTORE_STAGE_PREFIX) {
                let _ = release::remove_tree(&entry.path());
            }
        }
        // A `.restore-old` without a pending intent is a stale copy: the intent is written
        // before any rename and cleared only after the pair is coherent.
        let _ = release::remove_tree(&app_dir.join(RESTORE_OLD));
    }

    /// Remove incomplete incoming files, archives whose history row is gone, and archives of
    /// apps that no longer exist. The archive set is authoritative through the DB rows.
    async fn sweep_backup_archives(&self) -> anyhow::Result<()> {
        let root = self.backups.root.clone();
        if !root.is_dir() {
            return Ok(());
        }
        let mut known = std::collections::HashSet::new();
        for app in self.db.run(|c| db::list_apps(c)).await? {
            let idc = app.id.clone();
            let rows = self
                .db
                .run(move |c| db::list_backups(c, &idc, u32::MAX))
                .await?;
            for row in rows {
                known.insert((app.id.clone(), row.trigger, row.snapshot));
            }
        }
        tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            for entry in fs::read_dir(&root)? {
                let entry = entry?;
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name.starts_with(INCOMING_PREFIX) {
                    release::remove_tree(&entry.path())?;
                    continue;
                }
                if !entry.path().is_dir() {
                    continue;
                }
                let app = name.into_owned();
                if !known.iter().any(|(k, _, _)| *k == app) {
                    release::remove_tree(&entry.path())?;
                    continue;
                }
                for trigger in fs::read_dir(entry.path())? {
                    let trigger = trigger?;
                    let t = trigger.file_name().to_string_lossy().into_owned();
                    for file in fs::read_dir(trigger.path())? {
                        let file = file?;
                        let fname = file.file_name().to_string_lossy().into_owned();
                        let Some(id) = fname.strip_suffix(".zip") else {
                            release::remove_tree(&file.path())?;
                            continue;
                        };
                        if !known.contains(&(app.clone(), t.clone(), id.to_string())) {
                            release::remove_tree(&file.path())?;
                        }
                    }
                }
            }
            Ok(())
        })
        .await
        .map_err(|e| anyhow::anyhow!("backup sweep task: {e}"))?
        .map_err(|e| anyhow::anyhow!("backup sweep: {e}"))?;
        Ok(())
    }
}

impl Drop for RestoreRequest {
    fn drop(&mut self) {
        // The ID is not a secret; kept explicit so no future field is assumed disposable.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_ids_are_exact_lowercase_hex() {
        assert!(valid_backup_id(&"a".repeat(64)));
        assert!(valid_backup_id(&"0123456789abcdef".repeat(4)));
        assert!(!valid_backup_id("latest"));
        assert!(!valid_backup_id(&"A".repeat(64)));
        assert!(!valid_backup_id(&"g".repeat(64)));
        assert!(!valid_backup_id(&"a".repeat(63)));
    }

    #[test]
    fn schedule_is_interval_based() {
        let now = db::parse_time("2026-01-02T03:04:05Z").unwrap();
        assert!(due(now, None, 1440));
        assert!(!due(now, Some("2026-01-02T00:00:00Z"), 1440));
        assert!(due(now, Some("2026-01-01T02:00:00Z"), 1440));
        assert!(due(now, Some("not a time"), 15));
        assert_eq!(
            next_due(Some("2026-01-01T00:00:00Z"), 60).as_deref(),
            Some("2026-01-01T01:00:00Z")
        );
        assert_eq!(next_due(None, 60), None);
    }

    #[test]
    fn settings_are_bounded() {
        let mut s = db::BackupSettings::default();
        assert!(validate_settings(&s).is_ok());
        s.interval_minutes = db::MIN_BACKUP_INTERVAL_MINUTES - 1;
        assert!(validate_settings(&s).is_err());
        s.interval_minutes = db::MAX_BACKUP_INTERVAL_MINUTES + 1;
        assert!(validate_settings(&s).is_err());
        s = db::BackupSettings::default();
        s.keep_scheduled = 0;
        assert!(validate_settings(&s).is_err());
        s.keep_scheduled = db::MAX_BACKUP_KEEP + 1;
        assert!(validate_settings(&s).is_err());
    }

    #[test]
    fn archive_paths_are_the_documented_layout_only() {
        for ok in [
            "pb_data/",
            "pb_data/data.db",
            "pb_data/storage/abc.png",
            "release/",
            "release/manifest.json",
            "release/pb_public/index.html",
            "backup.json",
        ] {
            assert!(backup_path(ok.as_bytes()).is_ok(), "{ok}");
        }
        for bad in [
            "../pb_data/data.db",
            "/pb_data/data.db",
            "other/file",
            "pb_data/../x",
            "release/node_modules/x.js",
            "release/pb_public/x.so",
        ] {
            assert!(backup_path(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn archive_dirs_embed_the_app_identity_and_trigger() {
        let b = Backups::new(Path::new("/data"));
        assert_eq!(
            b.archive("alpha", Trigger::Scheduled, &"a".repeat(64)),
            PathBuf::from(format!(
                "/data/backups/alpha/scheduled/{}.zip",
                "a".repeat(64)
            ))
        );
        assert_eq!(
            b.archive("alpha", Trigger::PreActivation, &"b".repeat(64)),
            PathBuf::from(format!(
                "/data/backups/alpha/pre_activation/{}.zip",
                "b".repeat(64)
            ))
        );
    }
}
