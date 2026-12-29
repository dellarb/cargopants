//! D59/D80/D106: platform-owned backups and deliberate same-app restore.
//!
//! An archive is one ZIP of the app's **active release** (`release/`) and its
//! configuration (`backup.json`: the `PLATFORM_*` settings), plus two
//! independent optional parts: its variables (`variables.json`, secrets included) and its
//! native data (`pb_data`, byte for byte, with `identity.json`: the managed PocketBase
//! identity, its settings-encryption key and any pending rotation). Everything is captured
//! together while the app's worker is stopped under the existing per-app operation lock and
//! `maintenance` lifecycle, so the copy is consistent by construction, and nothing is
//! sanitised, rewritten or re-provisioned on the way in or out. The same archive restores over
//! its own app or imports as a new one.
//!
//! ZIPs contain credentials. Store them mode 0600 under private 0700 directories.
//!
//! Host state is never captured: the platform DB, the master key, API keys, host permissions,
//! infrastructure credentials, logs, other apps, the backup directory itself and any external
//! storage an app's own settings point at.
//!
//! D83: backup policy is host-level. Named schedules (cron, an app selector, a per-app
//! count) and one deploy policy (a backup before each activation) decide what runs; manual
//! archives are never pruned. Retention is a count per app: per schedule, and for Deploy.
//! Restore is manual only, requires an
//! explicit confirmation, binds the archive to its app, stages and validates the exact
//! archive before any rename, keeps the original until the restored pair passes readiness,
//! and recovers a coherent pair (data, variables, configuration, identity) after an
//! interruption.

pub(crate) mod restic;

use crate::{
    activation::Attempt, api::JsonBody, crypto, db, error::ApiError, logs::Level,
    platform::Platform, release,
};
use axum::{
    Extension, Json,
    body::Body,
    extract::{Path as AppPath, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use jiff::tz::TimeZone;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    fs::{self, File},
    io::Write,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex as StdMutex},
    time::{Duration, Instant},
};
use tokio::time::sleep;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

const ARCHIVE_EXT: &str = "zip";

use crate::portability::archive::{self, ArchivedVariable, BLOCK, Metadata as BackupMetadata};

/// D113: the tag vocabulary one capture carries, as Restic snapshot tags in the remote
/// repository and as the same values in the archive's `backup.json`. One builder writes
/// both, so what a snapshot says about itself cannot drift from what its archive holds.
pub(crate) mod identity {
    use super::*;

    /// The format marker: one token naming `archive::FORMAT_VERSION`.
    pub(crate) const FORMAT_TAG: &str = "app-backup-v3";

    /// The archive's fields as tags, in one order, tagged identically (`key=value`), one
    /// per key in [`super::restic::UNIFIED`].
    pub(crate) fn tags(meta: &BackupMetadata) -> Vec<String> {
        let mut tags = vec![FORMAT_TAG.to_string()];
        if let Some(uuid) = &meta.app_uuid {
            tags.push(format!("app-uuid={uuid}"));
        }
        tags.push(format!("app={}", meta.app_id));
        tags.push(format!("trigger={}", meta.trigger));
        tags.push(format!("release={}", meta.release));
        tags.push(format!("pocketbase={}", meta.pocketbase));
        tags.push(format!("captured_at={}", meta.captured_at));
        tags.push(format!("variables={}", meta.variables));
        tags.push(format!("data={}", meta.data));
        tags
    }

    /// What Restic tags may safely hold: no comma, because `--tag a,b` filters by
    /// intersection, and no whitespace or control characters. Every unified value
    /// (UUID, app id, trigger, release, PocketBase runtime, RFC 3339 instant) is inside it.
    pub(crate) fn clean(value: &str) -> bool {
        !value.is_empty()
            && value.len() <= 128
            && !value
                .chars()
                .any(|c| c == ',' || c.is_whitespace() || c.is_control())
    }
}

use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

/// One archive build or extraction is bounded. A timeout is a failed backup, never a
/// silently incomplete one.
pub const BACKUP_TIMEOUT: Duration = Duration::from_secs(600);
const SCHEDULER_TICK: Duration = Duration::from_secs(20);
const SKIP_LOG_EVERY: Duration = Duration::from_secs(60);
const INCOMING_PREFIX: &str = ".incoming-";
const RESTORE_STAGE_PREFIX: &str = ".restore-stage-";
const RESTORE_OLD: &str = ".restore-old";
/// D84: the intent kind of a runtime upgrade; recovered exactly like an interrupted restore.
pub(crate) const RUNTIME_UPGRADE: &str = "runtime_upgrade";
const HISTORY_LIMIT: u32 = 1000;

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

/// Why an offline backup did not run or did not finish.
enum Refusal {
    /// Another operation holds the app; nothing was touched.
    Busy(String),
    /// The app has no active release to back up.
    Undeployed,
    Failed(Failure),
}

/// Which trigger produced an archive. The value is part of the archive's immutable identity;
/// `Deploy` keeps its stored name `pre_activation` so older archives and paths stay valid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    Scheduled,
    Deploy,
    Manual,
}
impl Trigger {
    pub fn as_str(self) -> &'static str {
        match self {
            Trigger::Scheduled => "scheduled",
            Trigger::Deploy => "pre_activation",
            Trigger::Manual => "manual",
        }
    }
    fn parse(s: &str) -> Option<Trigger> {
        match s {
            "scheduled" => Some(Trigger::Scheduled),
            "pre_activation" => Some(Trigger::Deploy),
            "manual" => Some(Trigger::Manual),
            _ => None,
        }
    }
}

/// The user-facing backup type of a stored trigger.
fn kind(trigger: &str) -> &str {
    if trigger == "pre_activation" {
        "deploy"
    } else {
        trigger
    }
}

/// D80: what an archive holds beyond the always-present release and app settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scope {
    pub variables: bool,
    pub data: bool,
}

const FULL: Scope = Scope {
    variables: true,
    data: true,
};

/// What the history records about one backup beyond its trigger: the schedule that made it
/// and the notes it starts with.
#[derive(Clone, Debug, Default)]
pub struct Origin {
    schedule_id: Option<String>,
    notes: Option<String>,
}

// ------------------------------------------------------------------ host timezone

/// D144: the zone host schedules are read in: the `timezone` host setting, or (`None`) the
/// server's own, from `TZ` or `/etc/localtime`.
pub type Zone = Option<TimeZone>;

/// A stored or requested IANA name, from the zone database built into the binary.
pub fn zone(name: &str) -> Option<TimeZone> {
    TimeZone::get(name).ok()
}

fn local_tm(at: time::OffsetDateTime) -> Option<libc::tm> {
    let t: libc::time_t = at.unix_timestamp();
    // SAFETY: `localtime_r` writes only into the zeroed `tm` it is given.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    (!unsafe { libc::localtime_r(&t, &mut tm) }.is_null()).then_some(tm)
}

/// The host zone's UTC offset at `at`, UTC when it has none.
fn local_offset(tz: &Zone, at: time::OffsetDateTime) -> time::UtcOffset {
    let seconds = match tz {
        Some(tz) => jiff::Timestamp::from_second(at.unix_timestamp())
            .ok()
            .map(|t| tz.to_offset(t).seconds()),
        None => local_tm(at).map(|tm| tm.tm_gmtoff as i32),
    };
    seconds
        .and_then(|s| time::UtcOffset::from_whole_seconds(s).ok())
        .unwrap_or(time::UtcOffset::UTC)
}

/// How the timezone cron expressions are read in is shown: `UTC` or `CEST (UTC+02:00)`.
fn tz_label(tz: &Zone) -> String {
    let now = time::OffsetDateTime::now_utc();
    let off = local_offset(tz, now).whole_seconds();
    let abbr = match tz {
        Some(tz) => jiff::Timestamp::from_second(now.unix_timestamp())
            .ok()
            .map(|t| tz.to_offset_info(t).abbreviation().to_string()),
        // SAFETY: `tm_zone` points at libc's static zone abbreviation.
        None => local_tm(now).filter(|tm| !tm.tm_zone.is_null()).map(|tm| {
            unsafe { std::ffi::CStr::from_ptr(tm.tm_zone) }
                .to_string_lossy()
                .into_owned()
        }),
    }
    .unwrap_or_default();
    if off == 0 && (abbr.is_empty() || abbr == "UTC" || abbr == "GMT") {
        return "UTC".into();
    }
    let sign = if off < 0 { '-' } else { '+' };
    let (h, m) = (off.abs() / 3600, off.abs() % 3600 / 60);
    format!("{abbr} (UTC{sign}{h:02}:{m:02})")
        .trim_start()
        .to_string()
}

/// `timezone` (a label) and `utc_offset_seconds` (now) for responses that show schedule times,
/// so the dashboard can show every time on the clock the cron expressions are read in.
fn tz_fields(tz: &Zone) -> (String, i32) {
    (
        tz_label(tz),
        local_offset(tz, time::OffsetDateTime::now_utc()).whole_seconds(),
    )
}

/// The first cron match strictly after `after`, read on the host zone's wall clock.
fn next_run(tz: &Zone, cron: &str, after: time::OffsetDateTime) -> Option<time::OffsetDateTime> {
    let schedule = crate::cron::Schedule::parse(cron)?;
    let from = (after + time::Duration::minutes(1))
        .replace_second(0)
        .ok()?
        .replace_nanosecond(0)
        .ok()?
        .to_offset(time::UtcOffset::UTC);
    let wall = |off: time::UtcOffset| time::Duration::seconds(i64::from(off.whole_seconds()));
    let next_wall = schedule.next_due(from + wall(local_offset(tz, from)))?;
    let guess = next_wall - wall(local_offset(tz, from));
    Some(next_wall - wall(local_offset(tz, guess)))
}

/// Backup bookkeeping shared by every app: nothing global is locked (each app's own
/// operation lock serialises its backups), and a busy app is a logged skip.
pub struct Backups {
    /// `<data>/backups`.
    pub root: PathBuf,
    /// One logged skip per app per minute instead of one per scheduler tick.
    skips: StdMutex<HashMap<String, Instant>>,
    /// Schedules run one at a time, whether the clock or Run Now started them.
    run: tokio::sync::Mutex<()>,
    settings: tokio::sync::Mutex<()>,
}

impl Backups {
    pub fn new(data: &Path) -> Backups {
        Backups {
            root: data.join(crate::naming::BACKUP_DIR),
            skips: StdMutex::new(HashMap::new()),
            run: tokio::sync::Mutex::new(()),
            settings: tokio::sync::Mutex::new(()),
        }
    }

    /// `<data>/backups/<app>/<trigger>` — the immutable identity is in the path.
    pub fn dir(&self, app: &str, trigger: Trigger) -> PathBuf {
        self.root.join(app).join(trigger.as_str())
    }

    pub fn archive(&self, app: &str, trigger: Trigger, id: &str) -> PathBuf {
        self.dir(app, trigger).join(format!("{id}.{ARCHIVE_EXT}"))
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

/// Due when the first cron match after the schedule's cursor has arrived. A run missed while
/// the gateway was down therefore runs once at the next tick, never as a backlog.
fn schedule_due(tz: &Zone, s: &db::BackupSchedule, now: time::OffsetDateTime) -> bool {
    db::parse_time(&s.cursor_at)
        .and_then(|cursor| next_run(tz, &s.cron, cursor))
        .is_some_and(|next| next <= now)
}

// ------------------------------------------------------------------ policy API and views

/// Trim notes; empty clears them. The archive is never touched.
fn clean_notes(notes: Option<&str>) -> Result<Option<String>, ApiError> {
    let n = notes.map(str::trim).filter(|n| !n.is_empty());
    if n.is_some_and(|n| n.chars().count() > db::MAX_BACKUP_NOTES) {
        return Err(ApiError::validation(format!(
            "notes may be at most {} characters",
            db::MAX_BACKUP_NOTES
        ))
        .details(json!({"field": "notes"})));
    }
    Ok(n.map(str::to_string))
}

fn check_keep(keep: u32) -> Result<(), ApiError> {
    if !(1..=db::MAX_BACKUP_KEEP).contains(&keep) {
        return Err(ApiError::validation(format!(
            "keep must be between 1 and {}",
            db::MAX_BACKUP_KEEP
        ))
        .details(json!({"field": "keep"})));
    }
    Ok(())
}

/// Apply a requested selection (mode and/or list) to a selector and validate the result.
fn apply_selector(
    sel: &mut db::Selector,
    mode: Option<String>,
    apps: Option<Vec<String>>,
) -> Result<(), ApiError> {
    if let Some(m) = mode {
        sel.mode = m;
    }
    if let Some(a) = apps {
        sel.apps = a;
    }
    let field = |f: &str, m: String| ApiError::validation(m).details(json!({"field": f}));
    if !["all", "include", "exclude"].contains(&sel.mode.as_str()) {
        return Err(field(
            "selection",
            "selection must be all, include or exclude".into(),
        ));
    }
    if sel.mode == "all" {
        sel.apps.clear();
    }
    sel.apps.sort();
    sel.apps.dedup();
    if sel.apps.len() > 500 {
        return Err(field("apps", "at most 500 apps may be listed".into()));
    }
    for a in &sel.apps {
        crate::validate::app_id(a).map_err(|m| field("apps", m))?;
    }
    if sel.mode == "include" && sel.apps.is_empty() {
        return Err(field("apps", "select at least one app".into()));
    }
    Ok(())
}

fn schedule_not_found() -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "schedule_not_found",
        "no such backup schedule",
    )
}

/// The schedule as the API shows it. An app's own view drops the selection, which would
/// otherwise name other apps.
fn schedule_json(tz: &Zone, s: &db::BackupSchedule, with_selection: bool) -> Value {
    let next = s
        .enabled
        .then(|| next_run(tz, &s.cron, db::parse_time(&s.cursor_at)?))
        .flatten()
        .map(db::fmt);
    let mut v = json!({
        "id": s.id,
        "name": s.name,
        "cron": s.cron,
        "variables": s.variables,
        "data": s.data,
        "keep": s.keep,
        "enabled": s.enabled,
        "next_run_at": next,
        "last_run_at": s.last_run_at,
        "last_result": s.last_result,
        "last_detail": s.last_detail,
    });
    if with_selection {
        v["selection"] = json!(s.selector.mode);
        v["apps"] = json!(s.selector.apps);
    }
    v
}

fn deploy_json(d: &db::DeployPolicy) -> Value {
    json!({"enabled": d.enabled, "selection": d.selector.mode, "apps": d.selector.apps, "keep": d.keep})
}

fn backup_json(r: &db::BackupRow) -> Value {
    json!({
        "id": r.snapshot,
        "storage":restic::storage(r.repository.is_some()),
        "short_id": r.snapshot.chars().take(8).collect::<String>(),
        "app_id": r.app_id,
        "type": kind(&r.trigger),
        "schedule_id": r.schedule_id,
        "notes": r.notes,
        "release": r.release,
        "created_at": r.created_at,
        "size_bytes": r.size_bytes,
        "files": r.files,
        "variables": r.variables,
        "data": r.data,
        "pocketbase": r.pocketbase,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleBody {
    name: Option<String>,
    selection: Option<String>,
    apps: Option<Vec<String>>,
    cron: Option<String>,
    variables: Option<bool>,
    data: Option<bool>,
    keep: Option<u32>,
    enabled: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeployBody {
    enabled: Option<bool>,
    selection: Option<String>,
    apps: Option<Vec<String>>,
    keep: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotesBody {
    /// A string, or `null` to clear. Required, so an empty body cannot clear by accident.
    notes: Value,
}

#[derive(Deserialize)]
pub struct HistoryQuery {
    app: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
}

/// `GET /backups`: the consolidated history of every app, with the host's total backup
/// storage. Optional `app` and `type` (manual, scheduled, deploy) filters.
pub async fn history(
    State(p): State<Arc<Platform>>,
    axum::extract::Query(q): axum::extract::Query<HistoryQuery>,
) -> Result<Response, ApiError> {
    let trigger = match q.kind.as_deref() {
        None => None,
        Some("manual") => Some("manual"),
        Some("scheduled") => Some("scheduled"),
        Some("deploy") => Some("pre_activation"),
        Some(_) => {
            return Err(
                ApiError::validation("type must be manual, scheduled or deploy")
                    .details(json!({"field": "type"})),
            );
        }
    };
    let (app, trigger) = (q.app, trigger);
    let (rows, total) =
        p.db.run(move |c| {
            Ok::<_, rusqlite::Error>((
                db::list_backups(c, app.as_deref(), trigger, HISTORY_LIMIT)?,
                db::backup_bytes(c)?,
            ))
        })
        .await?;
    let (timezone, utc_offset_seconds) = tz_fields(&p.zone());
    Ok(Json(json!({
        "timezone": timezone,
        "utc_offset_seconds": utc_offset_seconds,
        "total_bytes": total,
        "backups": rows.iter().map(backup_json).collect::<Vec<_>>(),
    }))
    .into_response())
}

/// `GET /backup-schedules`: every schedule, with its next run in the host's timezone.
pub async fn list_schedules(State(p): State<Arc<Platform>>) -> Result<Response, ApiError> {
    let schedules = p.db.run(|c| db::list_schedules(c)).await?;
    let zone = p.zone();
    let (timezone, utc_offset_seconds) = tz_fields(&zone);
    Ok(Json(json!({
        "timezone": timezone,
        "utc_offset_seconds": utc_offset_seconds,
        "schedules": schedules.iter().map(|s| schedule_json(&zone, s, true)).collect::<Vec<_>>(),
    }))
    .into_response())
}

fn apply_schedule(s: &mut db::BackupSchedule, b: ScheduleBody) -> Result<(), ApiError> {
    if let Some(n) = b.name {
        let n = n.trim().to_string();
        if n.is_empty() || n.chars().count() > 80 {
            return Err(ApiError::validation("name must be 1 to 80 characters")
                .details(json!({"field": "name"})));
        }
        s.name = n;
    }
    if let Some(c) = b.cron {
        let c = c.split_whitespace().collect::<Vec<_>>().join(" ");
        if crate::cron::Schedule::parse(&c).is_none() {
            return Err(ApiError::validation(
                "cron must be five fields (minute hour day month weekday) or a macro such as @daily",
            )
            .details(json!({"field": "cron"})));
        }
        s.cron = c;
    }
    apply_selector(&mut s.selector, b.selection, b.apps)?;
    s.variables = b.variables.unwrap_or(s.variables);
    s.data = b.data.unwrap_or(s.data);
    s.enabled = b.enabled.unwrap_or(s.enabled);
    if let Some(k) = b.keep {
        s.keep = k;
    }
    check_keep(s.keep)
}

#[derive(Deserialize)]
pub struct PreviewQuery {
    cron: String,
}

/// `GET /backup-schedules/preview?cron=`: the next three runs of an expression in the host
/// timezone, so the calendar editor never carries a scheduling engine of its own.
pub async fn preview_schedule(
    State(p): State<Arc<Platform>>,
    axum::extract::Query(q): axum::extract::Query<PreviewQuery>,
) -> Result<Response, ApiError> {
    let cron = q.cron.split_whitespace().collect::<Vec<_>>().join(" ");
    if crate::cron::Schedule::parse(&cron).is_none() {
        return Err(
            ApiError::validation("not a valid cron expression").details(json!({"field": "cron"}))
        );
    }
    let tz = p.zone();
    let mut at = time::OffsetDateTime::now_utc();
    let mut next_runs = Vec::new();
    while next_runs.len() < 3 {
        let Some(t) = next_run(&tz, &cron, at) else {
            break;
        };
        next_runs.push(db::fmt(t));
        at = t;
    }
    let (timezone, utc_offset_seconds) = tz_fields(&tz);
    Ok(Json(json!({"timezone": timezone, "utc_offset_seconds": utc_offset_seconds, "next_runs": next_runs})).into_response())
}

/// `POST /backup-schedules`: nothing runs until the first cron match after now.
pub async fn create_schedule(
    State(p): State<Arc<Platform>>,
    JsonBody(body): JsonBody<ScheduleBody>,
) -> Result<Response, ApiError> {
    if body.name.is_none() || body.cron.is_none() {
        return Err(ApiError::validation("name and cron are required"));
    }
    let now = db::now_string();
    let mut s = db::BackupSchedule {
        id: format!("bs_{}", &crypto::random_hex::<8>()[..16]),
        name: String::new(),
        selector: db::Selector {
            mode: "all".into(),
            apps: vec![],
        },
        cron: String::new(),
        variables: true,
        data: true,
        keep: 3,
        enabled: true,
        created_at: now.clone(),
        cursor_at: now,
        last_run_at: None,
        last_result: None,
        last_detail: None,
    };
    apply_schedule(&mut s, body)?;
    let stored = s.clone();
    p.db.run(move |c| db::put_schedule(c, &stored)).await?;
    Ok((
        StatusCode::CREATED,
        Json(schedule_json(&p.zone(), &s, true)),
    )
        .into_response())
}

/// `PATCH /backup-schedules/{schedule}`: changing the cron or enabling restarts the clock
/// from now, so a stale schedule never fires a backlog. Existing backups are untouched.
pub async fn patch_schedule(
    State(p): State<Arc<Platform>>,
    AppPath(id): AppPath<String>,
    JsonBody(body): JsonBody<ScheduleBody>,
) -> Result<Response, ApiError> {
    let idc = id.clone();
    let mut s =
        p.db.run(move |c| db::get_schedule(c, &idc))
            .await?
            .ok_or_else(schedule_not_found)?;
    let (was_enabled, was_cron) = (s.enabled, s.cron.clone());
    apply_schedule(&mut s, body)?;
    if s.cron != was_cron || (s.enabled && !was_enabled) {
        s.cursor_at = db::now_string();
    }
    let stored = s.clone();
    p.db.run(move |c| db::put_schedule(c, &stored)).await?;
    Ok(Json(schedule_json(&p.zone(), &s, true)).into_response())
}

/// `DELETE /backup-schedules/{schedule}`: the backups it made stay.
pub async fn delete_schedule(
    State(p): State<Arc<Platform>>,
    AppPath(id): AppPath<String>,
) -> Result<Response, ApiError> {
    if !p.db.run(move |c| db::delete_schedule(c, &id)).await? {
        return Err(schedule_not_found());
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// `POST /backup-schedules/{schedule}/run`: run the schedule now with its own apps, contents
/// and retention, and answer with the outcome. A disabled schedule can still be run.
pub async fn run_schedule_now(
    State(p): State<Arc<Platform>>,
    AppPath(id): AppPath<String>,
) -> Result<Response, ApiError> {
    // A dropped connection must not abandon the run half way.
    let zone = p.zone();
    let s = tokio::spawn(async move { p.run_schedule(&id, None).await })
        .await
        .map_err(|e| ApiError::internal("backup run", e))??
        .ok_or_else(schedule_not_found)?;
    Ok(Json(schedule_json(&zone, &s, true)).into_response())
}

/// `GET /backup-deploy`: the deploy policy.
pub async fn get_deploy(State(p): State<Arc<Platform>>) -> Result<Response, ApiError> {
    let d = p.db.run(|c| db::deploy_policy(c)).await?;
    Ok(Json(deploy_json(&d)).into_response())
}

/// `PATCH /backup-deploy`.
pub async fn patch_deploy(
    State(p): State<Arc<Platform>>,
    JsonBody(b): JsonBody<DeployBody>,
) -> Result<Response, ApiError> {
    let mut d = p.db.run(|c| db::deploy_policy(c)).await?;
    apply_selector(&mut d.selector, b.selection, b.apps)?;
    d.enabled = b.enabled.unwrap_or(d.enabled);
    d.keep = b.keep.unwrap_or(d.keep);
    check_keep(d.keep)?;
    let stored = d.clone();
    p.db.run(move |c| db::put_deploy_policy(c, &stored)).await?;
    Ok(Json(deploy_json(&d)).into_response())
}

/// `GET /apps/{id}/backups`: the app's history and the automatic policies that apply to it.
/// No archive is opened here, so a long backup cannot stall a read.
pub async fn view(
    State(p): State<Arc<Platform>>,
    AppPath(id): AppPath<String>,
) -> Result<Response, ApiError> {
    Ok(Json(p.backups_view(&id).await?).into_response())
}

/// `PATCH /apps/{id}/backups/{backup}`: edit the notes (database only).
pub async fn patch_notes(
    State(p): State<Arc<Platform>>,
    AppPath((id, backup)): AppPath<(String, String)>,
    JsonBody(body): JsonBody<NotesBody>,
) -> Result<Response, ApiError> {
    let notes = match &body.notes {
        Value::Null => None,
        Value::String(s) => clean_notes(Some(s))?,
        _ => {
            return Err(ApiError::validation("notes must be a string or null")
                .details(json!({"field": "notes"})));
        }
    };
    let (mut row, _) = p.recorded_archive(&id, &backup).await?;
    let (idc, snap, stored) = (id, row.snapshot.clone(), notes.clone());
    p.db.run(move |c| db::set_backup_notes(c, &idc, &snap, stored.as_deref()))
        .await?;
    row.notes = notes;
    Ok(Json(backup_json(&row)).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreRequest {
    /// The exact 64-hex backup ID, never a short ID, `latest` or a path.
    id: String,
    /// Required: a restore replaces what it restores with the archive's copy.
    confirm: bool,
    /// D80: restore the archive's variables. Default: whatever the archive holds.
    variables: Option<bool>,
    /// D80: restore the archive's native data and managed identity. Default: whatever the
    /// archive holds.
    data: Option<bool>,
    /// D80: explicit destination security-policy overrides for the archived configuration.
    security: Option<crate::portability::Security>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateRequest {
    /// Include the app's variables and secrets. Default true.
    variables: Option<bool>,
    /// Include the app's native data and managed identity. Default true.
    data: Option<bool>,
    /// Optional free text, editable later.
    notes: Option<String>,
}

/// `POST /apps/{id}/backups`: take one manual archive now.
pub async fn create(
    State(p): State<Arc<Platform>>,
    AppPath(id): AppPath<String>,
    JsonBody(body): JsonBody<CreateRequest>,
) -> Result<Response, ApiError> {
    let scope = Scope {
        variables: body.variables.unwrap_or(true),
        data: body.data.unwrap_or(true),
    };
    let origin = Origin {
        schedule_id: None,
        notes: clean_notes(body.notes.as_deref())?,
    };
    // A dropped connection must not abandon the capture half way: the app would stay in
    // maintenance with its worker stopped. The task runs to its own end either way.
    let row = tokio::spawn(async move { p.manual_backup(&id, origin, scope).await })
        .await
        .map_err(|e| ApiError::internal("backup task", e))??;
    Ok((StatusCode::CREATED, Json(backup_json(&row))).into_response())
}

/// `POST /apps/{id}/backups/import`: attach an uploaded archive of **this** app to its backup
/// list. Nothing is created, replaced or restored; Restore applies it, like any backup. An
/// archive of another app is refused: use the new-app import for that.
pub async fn import(
    State(p): State<Arc<Platform>>,
    AppPath(id): AppPath<String>,
    req: axum::extract::Request,
) -> Result<Response, ApiError> {
    p.app_row(&id).await?;
    // The client may disconnect; the attach still finishes or cleans up after itself.
    let row = tokio::spawn(async move { p.import_backup(&id, req).await })
        .await
        .map_err(|e| ApiError::internal("backup import task", e))??;
    Ok((StatusCode::CREATED, Json(backup_json(&row))).into_response())
}

/// `GET /apps/{id}/backups/{backup}/download`: stream one recorded archive as it is stored.
pub async fn download(
    State(p): State<Arc<Platform>>,
    AppPath((id, backup)): AppPath<(String, String)>,
) -> Result<Response, ApiError> {
    let (row, path) = p.recorded_archive(&id, &backup).await?;
    let temporary = if row.repository.is_some() {
        Some(restic::dump(&p, &row).await?)
    } else {
        None
    };
    let file = tokio::task::spawn_blocking(move || {
        archive::read_file(temporary.as_ref().map_or(&path, |tmp| &tmp.0))
    })
    .await
    .map_err(|e| ApiError::internal("backup download", e))??;
    let len = file
        .metadata()
        .map_err(|e| ApiError::internal("backup download", e.kind()))?
        .len();
    let name = format!(
        "{id}-{}.zip",
        row.snapshot.chars().take(8).collect::<String>()
    );
    // The open handle outlives a retention pass that removes the file mid-download.
    Ok(attachment(file, len, "application/zip", &name))
}

/// Stream `len` bytes of an open file as a download.
pub(crate) fn attachment(
    file: std::fs::File,
    len: u64,
    content_type: &str,
    name: &str,
) -> Response {
    let body = Body::from_stream(futures_util::stream::try_unfold(
        (tokio::fs::File::from_std(file), len),
        |(mut file, remaining)| async move {
            if remaining == 0 {
                return Ok::<_, std::io::Error>(None);
            }
            let mut chunk = vec![0; remaining.min(64 * 1024) as usize];
            tokio::io::AsyncReadExt::read_exact(&mut file, &mut chunk).await?;
            let left = remaining - chunk.len() as u64;
            Ok(Some((axum::body::Bytes::from(chunk), (file, left))))
        },
    ));
    (
        [
            (header::CONTENT_TYPE, content_type.to_owned()),
            (header::CONTENT_LENGTH, len.to_string()),
            (header::CACHE_CONTROL, "no-store".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{name}\""),
            ),
        ],
        body,
    )
        .into_response()
}

/// `DELETE /apps/{id}/backups/{backup}`: forget one archive before rotation would.
pub async fn delete(
    State(p): State<Arc<Platform>>,
    AppPath((id, backup)): AppPath<(String, String)>,
) -> Result<Response, ApiError> {
    let (row, path) = p.recorded_archive(&id, &backup).await?;
    if row.repository.is_some() {
        restic::forget(&p, &row).await?;
    }
    let (idc, snap) = (id.clone(), row.snapshot.clone());
    p.db.run(move |c| db::delete_backups(c, &idc, std::slice::from_ref(&snap)))
        .await?;
    if row.repository.is_none() {
        tokio::task::spawn_blocking(move || release::remove_tree(&path))
            .await
            .map_err(|e| ApiError::internal("backup removal", e))?
            .map_err(|e| ApiError::internal("backup removal", e.kind()))?;
    }
    p.logs.lifecycle(
        &id,
        Level::Info,
        format!(
            "backup {} deleted",
            row.snapshot.chars().take(8).collect::<String>()
        ),
        json!({"operation": "backup_delete", "backup": row.snapshot, "trigger": row.trigger}),
    );
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// `POST /apps/{id}/restores`: deliberate, confirmed restore of one recorded archive.
pub async fn restore(
    State(p): State<Arc<Platform>>,
    AppPath(id): AppPath<String>,
    JsonBody(body): JsonBody<RestoreRequest>,
) -> Result<Response, ApiError> {
    Ok(Json(p.restore_backup(&id, &body, None).await?).into_response())
}

fn failure_error(f: Failure) -> ApiError {
    if f.space {
        ApiError::new(
            StatusCode::INSUFFICIENT_STORAGE,
            "insufficient_storage",
            f.reason,
        )
    } else if f.too_large {
        ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large", f.reason)
    } else {
        ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "backup_failed", f.reason)
    }
}

/// D84: an archive restored without its data must match the app's runtime.
fn runtime_mismatch(captured: &str, pinned: &str) -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "incompatible_runtime",
        format!(
            "this archive was captured with PocketBase {captured} but the app now runs PocketBase {pinned}; restore its data with it, which returns the app to PocketBase {captured}"
        ),
    )
    .details(json!({"required": captured, "available": pinned}))
}

/// D84: an explicit runtime upgrade, carried out as a restore of its own mandatory checkpoint
/// onto `pocketbase` with `release`.
pub(crate) struct Upgrade {
    pub pocketbase: String,
    /// `None`: the active release's own files, republished for the new version (D123).
    pub release: Option<String>,
    /// D136: the app key asking, if not a host; revalidated under the operation lock.
    app_key: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpgradeRequest {
    /// The exact supported target version.
    pocketbase: String,
    /// A stored release whose manifest declares exactly `pocketbase`; absent, the app keeps the
    /// files of its active release (D123).
    #[serde(default)]
    release: Option<String>,
    /// Required: the upgrade migrates the app's data with the newer runtime.
    confirm: bool,
}

/// `POST /apps/{id}/runtime-upgrade` (D84; host or Deploy, D136): checkpoint, then restore
/// that checkpoint onto the newer runtime and its release; a failed start puts everything back.
pub async fn runtime_upgrade(
    State(p): State<Arc<Platform>>,
    AppPath(id): AppPath<String>,
    Extension(caller): Extension<crate::api::Caller>,
    JsonBody(body): JsonBody<UpgradeRequest>,
) -> Result<Response, ApiError> {
    let req = RestoreRequest {
        id: String::new(),
        confirm: body.confirm,
        variables: None,
        data: None,
        security: None,
    };
    let upgrade = Upgrade {
        pocketbase: body.pocketbase.clone(),
        release: body.release.clone(),
        app_key: crate::api::app_key_of(&caller),
    };
    // Detached, like activation: a dropped client must not cancel an upgrade half way.
    let result = tokio::spawn(async move { p.restore_backup(&id, &req, Some(&upgrade)).await })
        .await
        .map_err(|e| ApiError::internal("runtime upgrade task", e))?;
    match result {
        Ok(v) => Ok(Json(v).into_response()),
        // A refusal after the checkpoint (staging, configuration, publication) changed
        // nothing but the checkpoint itself.
        Err(mut e) if e.code == "restore_failed" => {
            e.code = "runtime_upgrade_failed";
            e.message = format!(
                "the runtime upgrade was not applied and the app was left as it was: {}",
                e.message
            );
            Err(e)
        }
        Err(e) => Err(e),
    }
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

// ------------------------------------------------------------------ archive I/O (blocking)

struct Prepared {
    row: db::BackupRow,
    upload: Option<(restic::Destination, Incoming, BackupMetadata)>,
}
struct Built {
    id: String,
    tree: Option<Incoming>,
    size_bytes: i64,
    files: i64,
    created_at: String,
    /// D113: the archive's own metadata, the source of the tags a remote snapshot carries.
    metadata: BackupMetadata,
}

/// What a build needs beyond the trees it streams: the app's configuration, and the optional
/// variables and managed identity.
struct Capture {
    app_uuid: String,
    variables: Option<Zeroizing<Vec<u8>>>,
    identity: Option<Zeroizing<Vec<u8>>>,
    platform_settings: BTreeMap<String, String>,
    release_notes: Option<String>,
    /// D84: the app's pinned runtime, recorded in the archive.
    pocketbase: String,
}

/// The unpublished archive under `<backups>/.incoming-*`. Dropped unless published, so every
/// path out of a build, a failure included, leaves nothing behind.
struct Incoming(PathBuf);

impl Drop for Incoming {
    fn drop(&mut self) {
        let _ = release::remove_tree(&self.0);
    }
}

fn api_failure(prefix: &str, e: ApiError) -> Failure {
    if e.status == StatusCode::INSUFFICIENT_STORAGE {
        Failure::space(format!("{prefix}: {}", e.message))
    } else if e.status == StatusCode::PAYLOAD_TOO_LARGE {
        Failure::too_large(format!("{prefix}: {}", e.message))
    } else {
        Failure::new(format!("{prefix}: {}", e.message))
    }
}

fn io_error(e: std::io::Error) -> Failure {
    match e.raw_os_error() {
        Some(libc::ENOSPC | libc::EDQUOT) => Failure::space("the data filesystem is out of space"),
        _ => Failure::new(format!("backup filesystem: {e}")),
    }
}

fn archive_write_failed() -> Failure {
    Failure::new("the archive could not be written")
}

// Both sinks use the same enumeration, path checks, bounds, digests and manifest.
enum Sink {
    Zip(Box<ZipWriter<File>>),
    Tree(PathBuf),
}
impl Sink {
    fn directory(&mut self, name: &str) -> Result<(), Failure> {
        match self {
            Sink::Zip(zip) => zip
                .add_directory(
                    format!("{name}/"),
                    SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
                )
                .map_err(|_| archive_write_failed()),
            Sink::Tree(root) => fs::DirBuilder::new()
                .mode(0o700)
                .create(root.join(name))
                .map_err(io_error),
        }
    }
    fn file<T>(
        &mut self,
        name: &str,
        size: u64,
        write: impl FnOnce(&mut dyn Write) -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        match self {
            Sink::Zip(zip) => {
                zip.start_file(
                    name,
                    SimpleFileOptions::default()
                        .compression_method(CompressionMethod::Stored)
                        .large_file(size >= u32::MAX as u64),
                )
                .map_err(|_| archive_write_failed())?;
                write(zip)
            }
            Sink::Tree(root) => {
                let mut out = archive::new_file(&root.join(name))
                    .map_err(|e| api_failure("backup staging", e))?;
                write(&mut out)
            }
        }
    }
    fn bytes(&mut self, name: &str, bytes: &[u8]) -> Result<(), Failure> {
        self.file(name, bytes.len() as u64, |out| {
            out.write_all(bytes).map_err(|_| archive_write_failed())
        })
    }
}

/// What one backup will hold.
struct Inventory {
    entries: Vec<archive::SnapshotEntry>,
    total: u64,
    files: i64,
}

/// List what a backup will hold and refuse one that cannot be made: too many files, or too
/// little free space. It only reads, so it also serves as the check before an app is stopped.
fn inventory(
    p: &Platform,
    data: Option<&Path>,
    release_dir: &Path,
    deadline: Instant,
) -> Result<Inventory, Failure> {
    let listing = |what: &str, e: ApiError| {
        let reason = format!("{what} cannot be backed up: {}", e.message);
        if e.status.is_server_error() {
            Failure::new(reason) // a read error, such as a file that just went away
        } else {
            Failure::too_large(reason)
        }
    };
    let mut entries = Vec::new();
    if let Some(data) = data {
        archive::list_tree(data, &mut entries, "pb_data".into(), deadline)
            .map_err(|e| listing("the app data", e))?;
    }
    archive::list_tree(release_dir, &mut entries, "release".into(), deadline)
        .map_err(|e| listing("the release", e))?;
    // `backup.json` names every file with its 64-character digest.
    let index: u64 = entries.iter().map(|e| e.name.len() as u64 + 72).sum();
    if index > archive::OWN.metadata_bytes {
        return Err(Failure::too_large(
            "the app data cannot be backed up: its file names are too long in total",
        ));
    }
    let total: u64 = entries.iter().filter_map(|e| e.size).sum();
    let files = entries.iter().filter(|e| e.size.is_some()).count() as i64;
    let needed = total.saturating_add((entries.len() as u64 + 8) * BLOCK);
    p.check_physical_space(needed).map_err(|e| {
        if e.status != StatusCode::INSUFFICIENT_STORAGE {
            return api_failure("backup space", e);
        }
        let free = e.details.as_ref().map(|d| (&d["free_bytes"], &d["floor_bytes"]));
        Failure::space(match free {
            Some((free, floor)) => format!(
                "the backup needs {needed} bytes, but only {free} are free and the host floor keeps {floor} of them"
            ),
            None => e.message,
        })
    })?;
    Ok(Inventory {
        entries,
        total,
        files,
    })
}

/// Publish a verified ZIP or return a private tree for upload.
/// Runs on the blocking pool: it reads `pb_data/` and `release/` straight from the (stopped)
/// app tree, staging only for Remote Restic.
#[allow(clippy::too_many_arguments)]
fn build_archive(
    p: &Platform,
    app: &str,
    release_version: &str,
    trigger: Trigger,
    scope: Scope,
    capture: Capture,
    remote: bool,
    data: &Path,
    release_dir: &Path,
    deadline: Instant,
) -> Result<Built, Failure> {
    p.backups.create_root().map_err(io_error)?;
    let dir = p.backups.dir(app, trigger);
    if !remote {
        p.backups.create_dir(&dir).map_err(io_error)?;
    }
    // Enumerate first: the bound is checked before any byte is written.
    let Inventory {
        entries,
        total,
        files: count,
    } = inventory(p, scope.data.then_some(data), release_dir, deadline)?;
    let floor = |e: ApiError| {
        Failure::space(format!(
            "the backup would breach the host floor: {}",
            e.message
        ))
    };
    // 64 lowercase hex characters: the archive's immutable, unguessable identity.
    let id = crypto::random_hex::<32>();
    let suffix = if remote { "" } else { ".zip" };
    let incoming = Incoming(
        p.backups
            .root
            .join(format!("{INCOMING_PREFIX}{id}{suffix}")),
    );
    let mut sink = if remote {
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&incoming.0)
            .map_err(io_error)?;
        Sink::Tree(incoming.0.clone())
    } else {
        let file = archive::new_file(&incoming.0).map_err(|e| api_failure("backup file", e))?;
        Sink::Zip(Box::new(ZipWriter::new(file)))
    };
    let mut logical = total;
    let mut files = write_entries(p, &mut sink, &entries, deadline)?;
    for (name, bytes) in [
        (archive::VARIABLES, &capture.variables),
        (archive::IDENTITY, &capture.identity),
    ] {
        let Some(bytes) = bytes else { continue };
        p.check_physical_space(bytes.len() as u64 + BLOCK)
            .map_err(floor)?;
        sink.bytes(name, bytes)?;
        logical += bytes.len() as u64;
        files.insert(
            name.to_string(),
            format!("{:x}", Sha256::digest(bytes.as_slice())),
        );
    }
    let created_at = db::now_string();
    let metadata = BackupMetadata {
        format_version: archive::FORMAT_VERSION,
        app_uuid: Some(capture.app_uuid),
        app_id: app.to_string(),
        release: release_version.to_string(),
        trigger: trigger.as_str().to_string(),
        captured_at: created_at.clone(),
        pocketbase: capture.pocketbase.clone(),
        files,
        variables: capture.variables.is_some(),
        data: scope.data,
        platform_settings: capture.platform_settings,
        backup_settings: None,
        release_notes: capture.release_notes,
    };
    let bytes = serde_json::to_vec(&metadata)
        .map_err(|_| Failure::new("the backup metadata could not be encoded"))?;
    if bytes.len() as u64 > archive::OWN.metadata_bytes {
        return Err(Failure::too_large("the backup metadata exceeds its bound"));
    }
    p.check_physical_space(bytes.len() as u64 + BLOCK)
        .map_err(floor)?;
    sink.bytes(crate::naming::BACKUP_METADATA_FILE, &bytes)?;
    let Sink::Zip(zip) = sink else {
        logical += bytes.len() as u64;
        return Ok(Built {
            id,
            tree: Some(incoming),
            size_bytes: logical as i64,
            files: count,
            created_at,
            metadata,
        });
    };
    let size = publish_zip(p, app, trigger, &id, *zip, &incoming)?;
    Ok(Built {
        id,
        tree: None,
        size_bytes: size,
        files: count,
        created_at,
        metadata,
    })
}

fn write_entries(
    p: &Platform,
    sink: &mut Sink,
    entries: &[archive::SnapshotEntry],
    deadline: Instant,
) -> Result<BTreeMap<String, String>, Failure> {
    let mut files = BTreeMap::new();
    for entry in entries {
        if Instant::now() >= deadline {
            return Err(Failure::new("the backup exceeded its time limit"));
        }
        p.check_physical_space(BLOCK)
            .map_err(|e| api_failure("backup space", e))?;
        match entry.size {
            Some(size) => {
                let reader = archive::read_file(&entry.source)
                    .map_err(|e| Failure::new(format!("backup filesystem: {}", e.message)))?;
                let release_file =
                    entry.name.starts_with("release/") && entry.name != crate::custom::ARCHIVED;
                let digest = sink.file(&entry.name, size, |out| {
                    archive::transfer(p, reader, out, size, deadline, false, release_file)
                        .map_err(|e| Failure::new(format!("writing {}: {}", entry.name, e.message)))
                })?;
                files.insert(entry.name.clone(), digest);
            }
            None => sink.directory(&entry.name)?,
        }
    }
    Ok(files)
}

fn publish_zip(
    p: &Platform,
    app: &str,
    trigger: Trigger,
    id: &str,
    zip: ZipWriter<File>,
    incoming: &Incoming,
) -> Result<i64, Failure> {
    let file = zip.finish().map_err(|_| archive_write_failed())?;
    file.sync_all().map_err(io_error)?;
    let size = file.metadata().map_err(io_error)?.len() as i64;
    drop(file);
    // Verify what was written before publishing: the archive must reopen and match
    // its own metadata. A failure leaves no published archive.
    if let Err(reason) = verify_archive(p, &incoming.0, app) {
        return Err(Failure::new(format!(
            "the written archive did not verify: {reason}"
        )));
    }
    let published = p.backups.archive(app, trigger, id);
    fs::rename(&incoming.0, &published).map_err(io_error)?;
    archive::sync_dir(&p.backups.dir(app, trigger))
        .map_err(|e| Failure::new(format!("backup directory: {}", e.message)))?;
    Ok(size)
}

/// Reopen and fully read a freshly written archive: the same validation and the same
/// per-file SHA-256 comparison restore and import apply, so a published archive is always
/// restorable.
fn verify_archive(p: &Platform, path: &Path, app: &str) -> Result<BackupMetadata, String> {
    let deadline = Instant::now() + BACKUP_TIMEOUT;
    let mut opened = archive::open(path, deadline, &archive::OWN).map_err(|e| e.message)?;
    if opened.metadata.app_id != app {
        return Err("the archive belongs to another app".into());
    }
    archive::copy_entries(
        p,
        &mut opened,
        path,
        &mut std::collections::BTreeSet::new(),
        deadline,
        |_| None,
        |_| 0,
    )
    .map(|_| opened.metadata)
    .map_err(|e| e.message)
}

/// Make a fresh release tree read-only and durable (`0555` directories, deepest first), like
/// a published upload. Its files are already `0444` from the extraction.
/// D123: the version a release gets when an upgrade reuses the files of `current`:
/// `1.4.0` becomes `1.4.0-pb0.43.1`, and `1.4.0-pb0.42.0` does too.
fn derived_version(
    current: &str,
    from: &str,
    to: &str,
    taken: impl Fn(&str) -> bool,
) -> Option<String> {
    let base = current
        .strip_suffix(&format!("-pb{from}"))
        .unwrap_or(current);
    (1..100).find_map(|n| {
        let suffix = match n {
            1 => format!("-pb{to}"),
            n => format!("-pb{to}.{n}"),
        };
        // A version is ASCII and at most 64 characters; the suffix is the part that matters.
        let keep = base.len().min(64usize.checked_sub(suffix.len())?);
        let candidate = format!("{}{suffix}", base[..keep].trim_end_matches('.'));
        (crate::validate::release_version(&candidate).is_ok() && !taken(&candidate))
            .then_some(candidate)
    })
}

/// Copy a verified release tree (regular files and directories only); returns the bytes copied.
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<u64> {
    fs::DirBuilder::new().mode(0o700).create(to)?;
    let mut size = 0;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let (kind, target) = (entry.file_type()?, to.join(entry.file_name()));
        size += if kind.is_dir() {
            copy_tree(&entry.path(), &target)?
        } else if kind.is_file() {
            let n = fs::copy(entry.path(), &target)?;
            File::open(&target)?.sync_all()?;
            n
        } else {
            return Err(std::io::Error::other("a release holds only files"));
        };
    }
    File::open(to)?.sync_all()?;
    Ok(size)
}

fn seal_tree(root: &Path) -> std::io::Result<()> {
    for entry in fs::read_dir(root)? {
        let path = entry?.path();
        if fs::symlink_metadata(&path)?.is_dir() {
            seal_tree(&path)?;
        }
    }
    release::seal_root(root)
}

/// A validated archive, extracted for a restore: its staging directory, and the parts of it
/// the platform DB needs.
struct Staged {
    dir: PathBuf,
    variables: Vec<ArchivedVariable>,
    identity: Option<Zeroizing<Vec<u8>>>,
    platform_settings: BTreeMap<String, String>,
    /// D84: the runtime the archive was captured with.
    pocketbase: String,
    /// D81: the release the archive rebuilt, when the app's own stored copy is missing or
    /// damaged. Verified in the staging directory already; publication is one rename.
    recovered: Option<Recovered>,
}

/// D81: a release rebuilt from its archive: the verified tree below the staging directory and
/// the row that describes it.
struct Recovered {
    dir: PathBuf,
    row: db::ReleaseRow,
}

/// D81: what the app itself still stores of the release a backup names — the row's recorded
/// content hash and the tree on disk. Either may be missing; the archive is then the only
/// verified copy.
struct Stored {
    hash: Option<String>,
    tree: Option<PathBuf>,
}

/// D81: a release this restore published, so a rollback can take it back.
struct Published {
    version: String,
    dir: PathBuf,
    row_inserted: bool,
}

// ------------------------------------------------------------------ Platform operations

impl Platform {
    pub(crate) async fn backups_view(&self, id: &str) -> Result<Value, ApiError> {
        let app = self.app_row(id).await?;
        let idc = id.to_string();
        let (rows, schedules, deploy) = self
            .db
            .run(move |c| {
                Ok::<_, rusqlite::Error>((
                    db::list_backups(c, Some(&idc), None, HISTORY_LIMIT)?,
                    db::list_schedules(c)?,
                    db::deploy_policy(c)?,
                ))
            })
            .await?;
        let (timezone, utc_offset_seconds) = tz_fields(&self.zone());
        Ok(json!({
            "app_id": app.id,
            "timezone": timezone,
            "utc_offset_seconds": utc_offset_seconds,
            "total_bytes": rows.iter().filter(|r| r.repository.is_none()).map(|r| r.size_bytes).sum::<i64>(),
            "policies": {
                "schedules": schedules
                    .iter()
                    .filter(|s| s.selector.selects(&app.id))
                    .map(|s| schedule_json(&self.zone(), s, false))
                    .collect::<Vec<_>>(),
                "deploy": {
                    "enabled": deploy.enabled && deploy.selector.selects(&app.id),
                    "keep": deploy.keep,
                },
            },
            "backups": rows.iter().map(backup_json).collect::<Vec<_>>(),
        }))
    }

    /// Read what the archive carries beyond the trees: the app's configuration and release
    /// note always, the variables when that part is selected, the managed identity when the
    /// data is. Everything is read as stored, then unsealed with this host's key only to be
    /// written into the archive.
    async fn capture(&self, id: &str, version: &str, scope: Scope) -> Result<Capture, Failure> {
        let (idc, v) = (id.to_string(), version.to_string());
        let (rows, release, app) = self
            .db
            .run(move |c| -> rusqlite::Result<_> {
                Ok((
                    db::list_variables(c, &idc)?,
                    db::get_release(c, &idc, &v)?,
                    db::get_app(c, &idc)?,
                ))
            })
            .await
            .map_err(|e| Failure::new(format!("reading the app's settings: {e}")))?;
        let app = app.ok_or_else(|| Failure::new("the app no longer exists"))?;
        let pocketbase = app.pocketbase;
        let mut platform_settings = BTreeMap::new();
        let mut variables = Vec::new();
        for row in rows {
            if crate::validate::is_reserved_prefix(&row.name) {
                if let Some(value) = row.value {
                    platform_settings.insert(row.name, value);
                }
                continue;
            }
            if !scope.variables {
                continue;
            }
            let value = match (row.secret, row.value, row.sealed) {
                (false, Some(value), _) => value,
                (true, _, Some(sealed)) => {
                    let bytes = self
                        .crypto
                        .open(&sealed, &crypto::aad(id, &row.name))
                        .map_err(|_| Failure::new("a stored variable cannot be decrypted"))?;
                    String::from_utf8(bytes)
                        .map_err(|_| Failure::new("a stored variable is not valid text"))?
                }
                _ => return Err(Failure::new("a stored variable has no value")),
            };
            variables.push(ArchivedVariable {
                name: row.name,
                value,
                secret: row.secret,
            });
        }
        let variables = if scope.variables {
            let bytes = Zeroizing::new(
                serde_json::to_vec(&variables)
                    .map_err(|_| Failure::new("the variables could not be encoded"))?,
            );
            if bytes.len() as u64 > archive::VARIABLE_BYTES {
                return Err(Failure::too_large("the encoded variables exceed 4 MiB"));
            }
            Some(bytes)
        } else {
            None
        };
        let identity = if scope.data {
            crate::delegated::archive_identity(self, id)
                .await
                .map_err(|e| api_failure("reading the managed identity", e))?
        } else {
            None
        };
        Ok(Capture {
            app_uuid: app.app_uuid,
            variables,
            identity,
            platform_settings,
            release_notes: release.and_then(|r| r.notes),
            pocketbase,
        })
    }

    /// D133: whether a full or partial backup of the app can be made, asked while it still runs.
    /// Only a size or space refusal counts: a file that comes or goes during the count is
    /// ordinary here, and the backup itself decides once the app has stopped.
    async fn check_backup_fits(
        self: &Arc<Self>,
        id: &str,
        version: &str,
        scope: Scope,
    ) -> Result<(), Failure> {
        let Ok(release_dir) = self.release_path(id, version) else {
            return Ok(());
        };
        let data = scope.data.then(|| self.app_dir(id).join("pb_data"));
        let p = self.clone();
        let counted = tokio::task::spawn_blocking(move || {
            let deadline = Instant::now() + BACKUP_TIMEOUT;
            inventory(&p, data.as_deref(), &release_dir, deadline).map(drop)
        })
        .await;
        match counted {
            Ok(Err(f)) if f.space || f.too_large => Err(f),
            _ => Ok(()),
        }
    }

    /// D133: refuse a deploy whose required backup cannot be made, before the app is stopped.
    pub(crate) async fn check_deploy_backup(
        self: &Arc<Self>,
        id: &str,
        previous: &str,
        target: &str,
        mandatory: bool,
    ) -> Result<(), ApiError> {
        let policy = self.db.run(|c| db::deploy_policy(c)).await?;
        if !mandatory && (!policy.enabled || !policy.selector.selects(id)) {
            return Ok(());
        }
        let Err(f) = self.check_backup_fits(id, previous, FULL).await else {
            return Ok(());
        };
        self.log_event(
            id,
            crate::events::Event::BackupFailed,
            Level::Error,
            format!("deploy of v{target} refused before it started: {}", f.reason),
            json!({"operation": "backup", "trigger": "pre_activation", "outcome": "failed", "release": previous}),
        );
        Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "deploy_backup_impossible",
            format!(
                "nothing was changed and the app is still running: a deploy first backs the app up, and {}. Fix that, or ask the host to leave this app out of deploy backups",
                f.reason
            ),
        ))
    }

    /// Build one backup of the app's active release. The caller has already stopped the
    /// worker (the scheduled/restore paths do it themselves; activation has just stopped it)
    /// and no other writer exists for this app.
    async fn backup_stopped(
        self: &Arc<Self>,
        id: &str,
        version: &str,
        trigger: Trigger,
        origin: Origin,
        scope: Scope,
    ) -> Result<db::BackupRow, Failure> {
        let prepared = self
            .prepare_backup(id, version, trigger, origin, scope)
            .await?;
        self.publish_backup(prepared).await
    }

    async fn prepare_backup(
        self: &Arc<Self>,
        id: &str,
        version: &str,
        trigger: Trigger,
        origin: Origin,
        scope: Scope,
    ) -> Result<Prepared, Failure> {
        let destination = restic::load(self)
            .await
            .map_err(|_| Failure::new("cannot read backup destination"))?
            .filter(|d| d.active());
        let remote = destination.is_some();
        let app_dir = self.app_dir(id);
        let release_dir = self
            .release_path(id, version)
            .map_err(|e| Failure::new(format!("the active release is not usable: {e}")))?;
        let data_dir = app_dir.join("pb_data");
        if scope.data && !data_dir.is_dir() {
            return Err(Failure::new("the app has no pb_data to back up"));
        }
        let capture = self.capture(id, version, scope).await?;
        let app_uuid = capture.app_uuid.clone();
        let pocketbase = capture.pocketbase.clone();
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
                scope,
                capture,
                remote,
                &dir,
                &rel,
                Instant::now() + BACKUP_TIMEOUT,
            )
        })
        .await
        .map_err(|e| Failure::new(format!("the backup task failed: {e}")))??;
        let row = db::BackupRow {
            app_uuid: Some(app_uuid),
            app_id: id.to_string(),
            snapshot: built.id,
            repository: destination.as_ref().map(|d| d.repository_id.clone()),
            trigger: trigger.as_str().to_string(),
            release: version.to_string(),
            created_at: built.created_at,
            size_bytes: built.size_bytes,
            files: built.files,
            variables: scope.variables,
            data: scope.data,
            schedule_id: origin.schedule_id,
            notes: origin.notes,
            pocketbase: Some(pocketbase),
        };
        let upload = match (destination, built.tree) {
            (Some(dest), Some(tree)) => Some((dest, tree, built.metadata)),
            (None, None) => None,
            _ => {
                return Err(Failure::new(
                    "backup staging did not match the selected destination",
                ));
            }
        };
        Ok(Prepared { row, upload })
    }

    async fn publish_backup(&self, prepared: Prepared) -> Result<db::BackupRow, Failure> {
        let Prepared { mut row, upload } = prepared;
        let trigger = Trigger::parse(&row.trigger).expect("internal trigger");
        let id = &row.app_id;
        let version = &row.release;
        if let Some((destination, tree, metadata)) = upload {
            let result = destination
                .backup(
                    self,
                    &tree.0,
                    &row,
                    &metadata,
                    Instant::now() + BACKUP_TIMEOUT,
                )
                .await;
            tokio::task::spawn_blocking(move || drop(tree))
                .await
                .map_err(|_| Failure::new("staging cleanup failed"))?;
            row.snapshot = result?;
        }
        let stored = row.clone();
        self.db
            .run(move |c| db::insert_backup(c, &stored))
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
                "variables": row.variables,
                "data": row.data,
            }),
        );
        Ok(row)
    }

    /// Receive, fully verify and record one uploaded archive as a backup of `id`. It keeps the
    /// type its metadata names (restore compares it with the history row).
    async fn import_backup(
        self: &Arc<Self>,
        id: &str,
        req: axum::extract::Request,
    ) -> Result<db::BackupRow, ApiError> {
        let snapshot = crypto::random_hex::<32>();
        self.backups
            .create_root()
            .map_err(|e| ApiError::internal("backup import", e.kind()))?;
        let incoming = Incoming(
            self.backups
                .root
                .join(format!("{INCOMING_PREFIX}{snapshot}.{ARCHIVE_EXT}")),
        );
        let file_name = crate::portability::receive_archive(self, req, &incoming.0).await?;
        let p = self.clone();
        let uuid = self.app_row(id).await?.app_uuid;
        let (path, app) = (incoming.0.clone(), id.to_string());
        let (metadata, size) = tokio::task::spawn_blocking(move || {
            let deadline = Instant::now() + BACKUP_TIMEOUT;
            let opened = archive::open(&path, deadline, &archive::UPLOADED)?;
            if opened.metadata.app_id != app {
                return Err(ApiError::validation(format!(
                    "this archive belongs to app {}, not {app}; use Import app on the Apps page to create an app from it",
                    opened.metadata.app_id.chars().take(64).collect::<String>()
                )));
            }
            if opened.metadata.app_uuid.as_ref().is_some_and(|v| v != &uuid) {
                return Err(ApiError::validation("This archive has a different application UUID. Use Import app to recover a new copy."));
            }
            let metadata = opened.metadata;
            drop(opened.zip);
            verify_archive(&p, &path, &app).map_err(ApiError::validation)?;
            let size = fs::metadata(&path)
                .map(|m| m.len() as i64)
                .map_err(|e| ApiError::internal("backup import", e.kind()))?;
            Ok::<_, ApiError>((metadata, size))
        })
        .await
        .map_err(|e| ApiError::internal("backup import validation", e))??;
        let trigger = Trigger::parse(&metadata.trigger)
            .ok_or_else(|| ApiError::validation("the archive names an unknown backup type"))?;
        let notes = file_name
            .map(|n| {
                n.chars()
                    .filter(|c| !c.is_control())
                    .collect::<String>()
                    .trim()
                    .to_string()
            })
            .filter(|n| !n.is_empty())
            .map(|n| {
                let n: String = n.chars().take(db::MAX_BACKUP_NOTES - 16).collect();
                format!("Imported from {n}")
            })
            .or_else(|| Some("Imported archive".to_string()));
        let row = db::BackupRow {
            app_uuid: metadata.app_uuid.clone(),
            app_id: id.to_string(),
            snapshot: snapshot.clone(),
            repository: None,
            trigger: trigger.as_str().to_string(),
            release: metadata.release.clone(),
            created_at: metadata.captured_at.clone(),
            size_bytes: size,
            files: metadata
                .files
                .keys()
                .filter(|k| k.as_str() != archive::VARIABLES && k.as_str() != archive::IDENTITY)
                .count() as i64,
            variables: metadata.variables,
            data: metadata.data,
            schedule_id: None,
            notes,
            pocketbase: Some(metadata.pocketbase.clone()),
        };
        let dir = self.backups.dir(id, trigger);
        self.backups
            .create_dir(&dir)
            .map_err(|e| ApiError::internal("backup import", e.kind()))?;
        fs::rename(&incoming.0, self.backups.archive(id, trigger, &snapshot))
            .map_err(|e| ApiError::internal("backup import", e.kind()))?;
        archive::sync_dir(&dir)?;
        let stored = row.clone();
        if let Err(e) = self.db.run(move |c| db::insert_backup(c, &stored)).await {
            // No row, no archive: never leave a file the history does not know.
            let _ = fs::remove_file(self.backups.archive(id, trigger, &snapshot));
            return Err(e.into());
        }
        self.logs.lifecycle(
            id,
            Level::Info,
            format!("backup {} imported from an uploaded archive", &snapshot[..8]),
            json!({"operation": "backup_import", "trigger": row.trigger, "release": row.release, "backup": snapshot, "size_bytes": size, "variables": row.variables, "data": row.data}),
        );
        Ok(row)
    }

    /// The recorded archive of this app by exact ID, and where it is stored.
    async fn recorded_archive(
        &self,
        id: &str,
        backup: &str,
    ) -> Result<(db::BackupRow, PathBuf), ApiError> {
        if !valid_backup_id(backup) {
            return Err(ApiError::bad_request(
                "the backup must be the exact 64-character lowercase hexadecimal ID",
            ));
        }
        let app = self.app_row(id).await?;
        let (idc, wanted) = (app.id.clone(), backup.to_string());
        let row = self
            .db
            .run(move |c| db::backup_by_snapshot(c, &idc, &wanted))
            .await?
            .ok_or_else(backup_not_found)?;
        if row.app_uuid.as_ref().is_some_and(|v| v != &app.app_uuid)
            || (row.repository.is_some() && row.app_uuid.is_none())
        {
            return Err(backup_not_found());
        }
        let trigger = Trigger::parse(&row.trigger).ok_or_else(backup_not_found)?;
        let path = self.backups.archive(&app.id, trigger, &row.snapshot);
        if row.repository.is_none() && !path.is_file() {
            return Err(backup_not_found());
        }
        Ok((row, path))
    }

    /// D84: an upgrade goes to a strictly newer supported runtime, with a stored release
    /// built for exactly that runtime. Checked under the operation lock.
    /// D84: whether the upgrade is one, and the release version it ends on.
    async fn check_upgrade(
        &self,
        app: &db::AppRow,
        current: &str,
        u: &Upgrade,
    ) -> Result<String, ApiError> {
        crate::api::supported_runtime(&u.pocketbase)?;
        if !crate::runtime::is_upgrade(&app.pocketbase, &u.pocketbase) {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "runtime_not_newer",
                format!(
                    "the app runs PocketBase {}; an upgrade must name a newer supported version. There is no in-place downgrade: restore a checkpoint with its data to return to an older runtime",
                    app.pocketbase
                ),
            )
            .details(json!({"pocketbase": app.pocketbase, "requested": u.pocketbase})));
        }
        let Some(release) = &u.release else {
            let idc = app.id.clone();
            let stored = self.db.run(move |c| db::list_releases(c, &idc)).await?;
            if stored
                .iter()
                .any(|r| r.version == current && crate::custom::declared(&r.manifest))
            {
                return Err(ApiError::validation(
                    "a custom runtime upgrade requires an explicit target release",
                ));
            }
            let taken = |v: &str| stored.iter().any(|r| r.version == v);
            return derived_version(current, &app.pocketbase, &u.pocketbase, taken)
                .ok_or_else(|| ApiError::internal("runtime upgrade", "no free release version"));
        };
        crate::validate::release_version(release)
            .map_err(|m| ApiError::validation(m).details(json!({"field": "release"})))?;
        let (idc, v) = (app.id.clone(), release.clone());
        let row = self
            .db
            .run(move |c| db::get_release(c, &idc, &v))
            .await?
            .ok_or_else(|| crate::activation::release_not_found(release))?;
        if crate::custom::declared(&row.manifest) && !self.custom_allowed(&app.app_uuid) {
            return Err(ApiError::validation(
                "custom runtimes disabled for this app",
            ));
        }
        let declared = serde_json::from_str::<Value>(&row.manifest)
            .ok()
            .and_then(|m| m["pocketbase"].as_str().map(str::to_string))
            .unwrap_or_default();
        if crate::lifecycle::runtime_compatibility(&declared, &u.pocketbase)
            != crate::lifecycle::Compatibility::Supported
        {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "incompatible_runtime",
                format!(
                    "release {release} is built for PocketBase {declared}, not {}; upload a release built for the target runtime, or leave `release` out to keep the active release's files",
                    u.pocketbase
                ),
            )
            .details(json!({"required": declared, "available": u.pocketbase})));
        }
        // As at activation: a named release needs its variables set before anything moves.
        let manifest: crate::release::Manifest = serde_json::from_str(&row.manifest)
            .map_err(|e| ApiError::internal("stored manifest", e))?;
        let idc = app.id.clone();
        let vars = self.db.run(move |c| db::list_variables(c, &idc)).await?;
        let missing: Vec<&String> = manifest
            .required_variables
            .iter()
            .filter(|n| !vars.iter().any(|v| v.name == **n))
            .collect();
        if !missing.is_empty() {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "missing_variables",
                "set every required variable before activating this release",
            )
            .details(json!({"missing": missing, "version": release})));
        }
        Ok(release.clone())
    }

    /// D123: the active release's files as a new release for `pocketbase`, built below the
    /// staging directory and published like a recovered release (D81): only its manifest's
    /// `version` and `pocketbase` differ.
    async fn derive_release(
        &self,
        id: &str,
        staged: &Staged,
        current: &str,
        version: &str,
        pocketbase: &str,
    ) -> Result<Recovered, ApiError> {
        // A damaged stored copy was just rebuilt from the checkpoint: use that one.
        let source = match &staged.recovered {
            Some(r) => r.dir.clone(),
            None => self.app_dir(id).join("releases").join(current),
        };
        let (idc, v) = (id.to_string(), current.to_string());
        let row = self
            .db
            .run(move |c| db::get_release(c, &idc, &v))
            .await?
            .ok_or_else(|| crate::activation::release_not_found(current))?;
        let _space = self.reserve_space(row.size_bytes.max(0) as u64 + (1 << 20))?;
        let dir = staged.dir.join("upgraded-release");
        let (version, pocketbase) = (version.to_string(), pocketbase.to_string());
        let notes = format!("v{current} moved to PocketBase {pocketbase} by a runtime upgrade");
        tokio::task::spawn_blocking(move || -> std::io::Result<Recovered> {
            let size = copy_tree(&source, &dir)?;
            let path = dir.join("manifest.json");
            let old = fs::read(&path)?;
            let mut manifest: release::Manifest = serde_json::from_slice(&old)?;
            manifest.version = version.clone();
            manifest.pocketbase = pocketbase;
            let mode = fs::metadata(&path)?.permissions();
            fs::remove_file(&path)?;
            let new = serde_json::to_vec(&manifest)?;
            let mut file = File::create(&path)?;
            file.write_all(&new)?;
            file.set_permissions(mode)?;
            file.sync_all()?;
            Ok(Recovered {
                row: db::ReleaseRow {
                    version,
                    content_hash: release::hash_tree(&dir)?,
                    size_bytes: (size - old.len() as u64 + new.len() as u64) as i64,
                    manifest: String::from_utf8(new).map_err(std::io::Error::other)?,
                    uploaded_at: db::now_string(),
                    notes: Some(notes),
                    activated_at: None,
                },
                dir,
            })
        })
        .await
        .map_err(|e| ApiError::internal("runtime upgrade", e))?
        .map_err(|e| ApiError::internal("preparing the release for the new runtime", e))
    }

    /// A recorded archive to restore, with what the app itself still stores of its release.
    /// D81: the archive carries the release tree, so a stored copy that is missing or damaged
    /// is rebuilt from it rather than refused; what is stored here is the expectation the
    /// archive is held to.
    async fn recorded_restore(
        self: &Arc<Self>,
        id: &str,
        backup: &str,
    ) -> Result<(db::BackupRow, PathBuf, Stored, Option<Incoming>), ApiError> {
        let (row, path) = self.recorded_archive(id, backup).await?;
        let (idc, rel) = (id.to_string(), row.release.clone());
        let hash = self
            .db
            .run(move |c| db::get_release(c, &idc, &rel))
            .await?
            .map(|r| r.content_hash);
        let tree = self.release_path(id, &row.release).ok();
        let tmp = if row.repository.is_some() {
            Some(restic::dump(self, &row).await?)
        } else {
            None
        };
        let path = tmp.as_ref().map_or(path, |t| t.0.clone());
        Ok((row, path, Stored { hash, tree }, tmp))
    }

    /// Count-based rotation for one app: delete the rows and files beyond `keep` for this
    /// trigger (and schedule). Only called after a complete archive is published, so a failed
    /// attempt never removes the last good backup.
    async fn retain(
        &self,
        id: &str,
        trigger: Trigger,
        schedule_id: Option<&str>,
        keep: u32,
        repository: Option<String>,
    ) {
        let (idc, sched) = (id.to_string(), schedule_id.map(str::to_string));
        let old = match self
            .db
            .run(move |c| {
                db::backups_beyond(
                    c,
                    &idc,
                    trigger.as_str(),
                    sched.as_deref(),
                    keep,
                    repository.as_deref(),
                )
            })
            .await
        {
            Ok(rows) => rows,
            Err(e) => {
                eprintln!("app {id}: backup retention: reading history: {e}");
                return;
            }
        };
        for row in old {
            // Forget only a full snapshot ID recorded here, never a tag or repository-wide policy.
            if row.repository.is_some() && restic::forget(self, &row).await.is_err() {
                self.log_event(
                    id,crate::events::Event::BackupFailed,
                    Level::Warn,
                    "Remote Restic retention failed".to_string(),
                    json!({"operation":"backup_retention","trigger":trigger.as_str(),"outcome":"retention_failed","backup":row.snapshot}),
                );
                return;
            }
            // For ZIPs, rows first: a crash leaves an orphan file the startup sweep removes,
            // never a history entry whose archive is already gone.
            let (idc, snap) = (id.to_string(), row.snapshot.clone());
            if let Err(e) = self
                .db
                .run(move |c| db::delete_backups(c, &idc, std::slice::from_ref(&snap)))
                .await
            {
                eprintln!("app {id}: backup retention: deleting a row: {e}");
                return;
            }
            if row.repository.is_some() {
                continue;
            }
            let path = self.backups.archive(id, trigger, &row.snapshot);
            if let Err(e) = tokio::task::spawn_blocking(move || release::remove_tree(&path))
                .await
                .expect("backup removal")
            {
                eprintln!("app {id}: backup retention: removing an archive: {e}");
            }
        }
    }

    /// One scheduler pass: run every enabled schedule whose next cron match has arrived.
    pub async fn backup_tick(self: &Arc<Self>, now: time::OffsetDateTime) {
        if self.stopping.load(std::sync::atomic::Ordering::Acquire) {
            return;
        }
        let schedules = match self.db.run(|c| db::list_schedules(c)).await {
            Ok(r) => r,
            Err(e) => {
                eprintln!("backup scheduler: reading schedules: {e}");
                return;
            }
        };
        for s in schedules
            .iter()
            .filter(|s| s.enabled && schedule_due(&self.zone(), s, now))
        {
            if let Err(e) = self.run_schedule(&s.id, Some(now)).await {
                eprintln!("backup scheduler: {}: {}", s.id, e.message);
            }
        }
    }

    /// Run one schedule: each app it covers, one at a time, in a lock every schedule shares.
    /// `due` is the clock's tick (the run is skipped if the schedule changed meanwhile);
    /// `None` is Run Now, which also takes the lock without waiting for a long run to end.
    /// A busy app is a logged skip and a failure is recorded; the rest still run.
    async fn run_schedule(
        self: &Arc<Self>,
        id: &str,
        due: Option<time::OffsetDateTime>,
    ) -> Result<Option<db::BackupSchedule>, ApiError> {
        let _run = match due {
            Some(_) => self.backups.run.lock().await,
            None => self.backups.run.try_lock().map_err(|_| {
                ApiError::new(
                    StatusCode::CONFLICT,
                    "backup_in_progress",
                    "a scheduled backup is already running; try again when it finishes",
                )
            })?,
        };
        let idc = id.to_string();
        let Some(s) = self.db.run(move |c| db::get_schedule(c, &idc)).await? else {
            return Ok(None);
        };
        if due.is_some_and(|now| !s.enabled || !schedule_due(&self.zone(), &s, now)) {
            return Ok(Some(s));
        }
        let started = due.map_or_else(db::now_string, db::fmt);
        let apps = self.db.run(|c| db::list_apps(c)).await?;
        let scope = Scope {
            variables: s.variables,
            data: s.data,
        };
        let (mut done, mut failed, mut skipped) = (0, 0, 0);
        let mut reason = None;
        for app in apps.iter().filter(|a| {
            s.selector.selects(&a.id) && a.lifecycle == "deployed" && a.active_version.is_some()
        }) {
            if self.stopping.load(std::sync::atomic::Ordering::Acquire) {
                break;
            }
            let origin = Origin {
                schedule_id: Some(s.id.clone()),
                notes: Some(s.name.clone()),
            };
            match self
                .offline_backup(&app.id, Trigger::Scheduled, origin, scope)
                .await
            {
                Ok(row) => {
                    done += 1;
                    self.retain(
                        &app.id,
                        Trigger::Scheduled,
                        Some(&s.id),
                        s.keep,
                        row.repository,
                    )
                    .await;
                }
                Err(Refusal::Busy(why)) => {
                    skipped += 1;
                    self.note_skip(&app.id, &why);
                }
                Err(Refusal::Undeployed) => skipped += 1,
                Err(Refusal::Failed(f)) => {
                    failed += 1;
                    reason.get_or_insert_with(|| format!("{}: {}", app.id, f.reason));
                }
            }
        }
        // D91: any skipped app makes the run `skipped`, so a partly missed run never reads `ok`.
        let result = if failed > 0 {
            "failed"
        } else if skipped > 0 {
            "skipped"
        } else {
            "ok"
        };
        let mut detail = format!("{done} backed up, {failed} failed, {skipped} skipped");
        if let Some(r) = reason {
            detail = format!("{detail}; {r}");
        }
        let (idc, at, result, detail_c) = (id.to_string(), started, result, detail);
        self.db
            .run(move |c| db::record_schedule_run(c, &idc, &at, result, &detail_c))
            .await?;
        let idc = id.to_string();
        Ok(self.db.run(move |c| db::get_schedule(c, &idc)).await?)
    }

    /// `POST /apps/{id}/backups`: the same offline capture on demand. A busy app is an
    /// error here, not a skip, because somebody is waiting for the answer.
    pub(crate) async fn manual_backup(
        self: &Arc<Self>,
        id: &str,
        origin: Origin,
        scope: Scope,
    ) -> Result<db::BackupRow, ApiError> {
        self.app_row(id).await?;
        match self
            .offline_backup(id, Trigger::Manual, origin, scope)
            .await
        {
            Ok(row) => Ok(row),
            Err(Refusal::Busy(reason)) => Err(ApiError::new(
                StatusCode::CONFLICT,
                "operation_in_progress",
                format!("{reason}; nothing was backed up, try again"),
            )),
            Err(Refusal::Undeployed) => Err(ApiError::new(
                StatusCode::CONFLICT,
                "app_undeployed",
                "activate a release before taking a backup",
            )),
            Err(Refusal::Failed(f)) => Err(failure_error(f)),
        }
    }

    /// Enter the app's exclusive offline maintenance, drain, stop, capture, and restore
    /// exactly the prior run/sleep/disabled behaviour.
    async fn offline_backup(
        self: &Arc<Self>,
        id: &str,
        trigger: Trigger,
        origin: Origin,
        scope: Scope,
    ) -> Result<db::BackupRow, Refusal> {
        let Ok(app) = self.app_row(id).await else {
            return Err(Refusal::Undeployed);
        };
        let rt = self.runtime_for(&app.id, app.port);
        let Ok(_op) = rt.op_lock.clone().try_lock_owned() else {
            return Err(Refusal::Busy(
                "another operation on this app is running".into(),
            ));
        };
        let Ok(app) = self.app_row(id).await else {
            return Err(Refusal::Undeployed);
        };
        let (Some(version), "deployed") = (app.active_version.clone(), app.lifecycle.as_str())
        else {
            return Err(Refusal::Undeployed);
        };
        if app.activation_intent.is_some() {
            return Err(Refusal::Busy("the app is in another operation".into()));
        }
        if let Err(f) = self.check_backup_fits(id, &version, scope).await {
            return Err(self.backup_refused(id, &version, trigger, f));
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
            &format!("a_{}", crypto::random_hex::<8>()),
            "backup",
            &version,
            Some(&version),
            &app.lifecycle,
        );
        if let Err(e) = self.enter_maintenance(id, &attempt, None).await {
            drop(slot);
            return Err(Refusal::Busy(format!(
                "the app could not enter maintenance: {}",
                e.message
            )));
        }
        self.drain(&rt).await;
        if rt
            .ordinary_inflight
            .load(std::sync::atomic::Ordering::Acquire)
            > 0
        {
            // Bounded drain failure: nothing was stopped, so finish and keep serving.
            drop(slot);
            if let Err(e) = self.finish(id, Some(&version), None, None).await {
                eprintln!("app {id}: recording the backup skip: {}", e.message);
            }
            let _ = self.reload_routes().await;
            return Err(Refusal::Busy("requests did not drain within 5 s".into()));
        }
        let capacity = match slot.take() {
            Some(w) => Some(self.stop_worker(&rt, w, "backup").await),
            None => None,
        };
        let result = self
            .prepare_backup(id, &version, trigger, origin, scope)
            .await;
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
        if let Err(e) = self.finish(id, Some(&version), Some(health), None).await {
            eprintln!("app {id}: recording the backup outcome: {}", e.message);
        }
        let _ = self.reload_routes().await;
        // The worker is routable again before any network I/O. Keep the app
        // operation lock until publication so deletion cannot race the upload.
        let result = match result {
            Ok(prepared) => self.publish_backup(prepared).await,
            Err(f) => Err(f),
        };
        match result {
            Ok(row) => Ok(row),
            Err(f) => Err(self.backup_refused(id, &version, trigger, f)),
        }
    }

    fn backup_refused(&self, id: &str, version: &str, trigger: Trigger, f: Failure) -> Refusal {
        let level = if f.space || f.too_large {
            Level::Warn
        } else {
            Level::Error
        };
        self.log_event(
                    id,
                    crate::events::Event::BackupFailed,
                    level,
                    format!("{} backup failed: {}", trigger.as_str(), f.reason),
                    json!({"operation": "backup", "trigger": trigger.as_str(), "outcome": "failed", "release": version}),
                );
        Refusal::Failed(f)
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
        // D91: a skipped backup is a missing backup; it reaches notifications too.
        self.log_event(
            id,
            crate::events::Event::BackupFailed,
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

    /// The required deploy backup of the pair about to be replaced (`previous`, then
    /// `target`), taken inside the activation operation that has already entered
    /// maintenance, drained and stopped the worker. A failure is returned as a start error,
    /// so activation aborts before the target release runs and the previous code and data
    /// stay exactly as they were. Always core, variables and data.
    pub(crate) async fn pre_activation_backup(
        self: &Arc<Self>,
        id: &str,
        previous: &str,
        target: &str,
        mandatory: bool,
    ) -> Result<(), crate::lifecycle::StartError> {
        let origin = Origin {
            schedule_id: None,
            notes: Some(format!("v{previous} \u{2192} v{target}")),
        };
        let result = async {
            let policy = self
                .db
                .run(|c| db::deploy_policy(c))
                .await
                .map_err(|_| Failure::new("cannot read deploy backup policy"))?;
            if !mandatory && (!policy.enabled || !policy.selector.selects(id)) {
                return Ok(());
            }
            let prepared = self
                .prepare_backup(id, previous, Trigger::Deploy, origin, FULL)
                .await?;
            let row = self.publish_backup(prepared).await?;
            self.retain(id, Trigger::Deploy, None, policy.keep, row.repository)
                .await;
            Ok::<(), Failure>(())
        }
        .await;
        match result {
            Ok(()) => Ok(()),
            Err(f) => {
                self.log_event(
                    id,crate::events::Event::BackupFailed,
                    Level::Error,
                    format!(
                        "deploy backup failed; activation aborted: {}",
                        f.reason
                    ),
                    json!({"operation": "backup", "trigger": "pre_activation", "outcome":"failed", "release": previous}),
                );
                Err(crate::lifecycle::StartError {
                    version: previous.to_string(),
                    stage: "snapshot",
                    message: format!("the required deploy backup failed: {}", f.reason),
                    spawned: false,
                })
            }
        }
    }

    // ---------------------------------------------------------------- restore

    /// A confirmed restore of one recorded archive, or (D84, `upgrade`) a runtime upgrade:
    /// the same pipeline restoring a checkpoint taken here, under this operation, onto the
    /// target runtime and release, so a failed start puts the previous runtime, release,
    /// data and variables back exactly as a failed restore does.
    pub(crate) async fn restore_backup(
        self: &Arc<Self>,
        id: &str,
        req: &RestoreRequest,
        upgrade: Option<&Upgrade>,
    ) -> Result<Value, ApiError> {
        if upgrade.is_none() && !valid_backup_id(&req.id) {
            return Err(ApiError::bad_request(
                "id must be the exact 64-character lowercase hexadecimal backup ID",
            ));
        }
        if !req.confirm {
            return Err(ApiError::bad_request(if upgrade.is_some() {
                "confirm must be true: an upgrade migrates the app's data with the newer runtime"
            } else {
                "confirm must be true: a restore replaces the app's data with the archive's copy"
            }));
        }
        let app = self.app_row(id).await?;
        let rt = self.runtime_for(&app.id, app.port);
        let Ok(_op) = rt.op_lock.clone().try_lock_owned() else {
            return Err(self.busy(id).await);
        };
        if let Some(u) = upgrade {
            self.recheck_app_key(id, u.app_key.as_deref()).await?;
        }
        let app = self.app_row(id).await?;
        let Some(current) = app
            .active_version
            .clone()
            .filter(|_| app.lifecycle == "deployed")
        else {
            return Err(app_undeployed());
        };
        // D123: a release derived for an upgrade picks a free version now and is published later;
        // no upload may take that version in between.
        let derive = upgrade.is_some_and(|u| u.release.is_none());
        let _publishing = if derive {
            Some(rt.releases.lock().await)
        } else {
            None
        };
        let (recorded, want_data, want_variables, release) = match upgrade {
            None => {
                let (row, archive_path, stored, tmp) = self.recorded_restore(id, &req.id).await?;
                let want_data = req.data.unwrap_or(row.data);
                let want_variables = req.variables.unwrap_or(row.variables);
                if (want_data && !row.data) || (want_variables && !row.variables) {
                    return Err(ApiError::bad_request(
                        "this backup does not hold the data or variables you asked to restore",
                    ));
                }
                // D84: refused up front when the history row records another runtime; an
                // older row without one is held to the same rule once the archive is open.
                if let Some(captured) = row.pocketbase.as_deref()
                    && !want_data
                    && captured != app.pocketbase
                {
                    return Err(runtime_mismatch(captured, &app.pocketbase));
                }
                let release = row.release.clone();
                // D137: before anything stops. Rows older than pins name no runtime; their
                // start downloads it, and a failure puts the current pair back.
                let target = if want_data {
                    row.pocketbase.clone()
                } else {
                    Some(app.pocketbase.clone())
                };
                if let Some(target) = target.filter(|t| crate::runtime::is_supported(t)) {
                    self.preflight_runtime(id, &target, Some(&release)).await?;
                }
                (
                    Some((row, archive_path, stored, tmp)),
                    want_data,
                    want_variables,
                    release,
                )
            }
            // D84: the checkpoint holds everything, and all of it is restored.
            Some(u) => {
                let release = self.check_upgrade(&app, &current, u).await?;
                // D137: the target, and the current one the rollback would need.
                self.preflight_runtime(id, &u.pocketbase, Some(&release))
                    .await?;
                self.preflight_runtime(id, &app.pocketbase, Some(&current))
                    .await?;
                // D133: the mandatory checkpoint has to fit, asked while the app still runs.
                self.check_backup_fits(id, &current, FULL).await.map_err(|f| {
                    let mut e = failure_error(f);
                    e.message = format!(
                        "nothing was changed and the app is still running: an upgrade first backs the app up, and {}",
                        e.message
                    );
                    e
                })?;
                (None, true, true, release)
            }
        };
        let app_dir = self.app_dir(id);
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
            &format!("a_{}", crypto::random_hex::<8>()),
            if upgrade.is_some() {
                RUNTIME_UPGRADE
            } else {
                "restore"
            },
            &release,
            Some(&current),
            &app.lifecycle,
        );
        // D130: recovery trusts these two as this restore's own rollback, so nothing an earlier,
        // committed restore failed to clean up may still be here when the intent is written.
        let stale = app_dir.join(RESTORE_OLD);
        tokio::task::spawn_blocking(move || release::remove_tree(&stale))
            .await
            .map_err(|e| ApiError::internal("restore", e))?
            .map_err(|e| ApiError::internal("clearing an earlier restore", e))?;
        let idc = id.to_string();
        self.db
            .run(move |c| db::clear_restore_state(c, &idc))
            .await?;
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
            if let Err(e) = self.finish(id, Some(&current), None, None).await {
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
        let (row, archive_path, stored, _temporary) = match recorded {
            Some(recorded) => recorded,
            None => {
                // D84: the mandatory pre-upgrade checkpoint of the runtime, release, data and
                // variables in use, taken now that the worker is stopped and verified before
                // it is published. It is a manual archive: never pruned.
                let origin = Origin {
                    schedule_id: None,
                    notes: Some(format!(
                        "Runtime upgrade checkpoint: PocketBase {} \u{2192} {} (v{current} \u{2192} v{release})",
                        app.pocketbase,
                        upgrade.map(|u| u.pocketbase.as_str()).unwrap_or_default(),
                    )),
                };
                let made = match self
                    .backup_stopped(id, &current, Trigger::Manual, origin, FULL)
                    .await
                {
                    Ok(row) => self.recorded_restore(id, &row.snapshot).await,
                    Err(f) => {
                        self.log_event(id,crate::events::Event::BackupFailed, Level::Error,
                            format!("runtime upgrade checkpoint failed: {}",f.reason),
                            json!({"operation":"backup","trigger":"manual","outcome":"failed","release":current}));
                        Err(failure_error(f))
                    }
                };
                match made {
                    Ok(recorded) => recorded,
                    Err(e) => {
                        drop(slot);
                        self.abort_restore(id, &rt, &current, capacity, mode, running, uid)
                            .await?;
                        return Err(ApiError::new(
                            e.status,
                            e.code,
                            format!(
                                "the pre-upgrade checkpoint failed, so nothing was changed: {}",
                                e.message
                            ),
                        )
                        .state(self.state_of(id).await.unwrap_or(Value::Null)));
                    }
                }
            }
        };

        // Stage and validate the exact archive before touching the live tree. What a restore
        // can change in the platform DB is read first: it is the rollback.
        let idc = id.to_string();
        let previous = self.db.run(move |c| db::capture_app_state(c, &idc)).await?;
        let staged = self
            .stage_restore(&app_dir, id, &archive_path, &row, &stored, want_data, uid)
            .await;
        let staged = match (staged, upgrade.filter(|_| derive)) {
            (Ok(mut staged), Some(u)) => {
                match self
                    .derive_release(id, &staged, &current, &release, &u.pocketbase)
                    .await
                {
                    Ok(derived) => {
                        staged.recovered = Some(derived);
                        Ok(staged)
                    }
                    Err(e) => {
                        release::remove_tree(&staged.dir).ok();
                        Err(e)
                    }
                }
            }
            (staged, _) => staged,
        };
        let staged = match staged {
            Ok(v) => v,
            Err(e) => {
                let details = e.details.clone();
                let message = e.message.clone();
                // `abort_restore` takes the worker slot again.
                drop(slot);
                self.abort_restore(id, &rt, &current, capacity, mode, running, uid)
                    .await?;
                let mut out = restore_failed(message);
                if let Some(d) = details {
                    out = out.details(*d);
                }
                return Err(out.state(self.state_of(id).await.unwrap_or(Value::Null)));
            }
        };
        let stage_dir = staged.dir.clone();
        let staged_data = want_data.then(|| stage_dir.join("pb_data"));
        let mut staged = staged;
        // D81: the release the archive rebuilt, published once the rest validates.
        let recovered = staged.recovered.take();
        // The state the restore will leave behind, built (and validated) before anything moves.
        let next = match self.restored_state(
            id,
            &previous,
            staged,
            want_variables,
            want_data,
            req,
            upgrade.map(|u| u.pocketbase.as_str()),
        ) {
            Ok(next) => next,
            Err(e) => {
                release::remove_tree(&stage_dir).ok();
                drop(slot);
                self.abort_restore(id, &rt, &current, capacity, mode, running, uid)
                    .await?;
                return Err(restore_failed(format!(
                    "the archive's configuration could not be applied: {}",
                    e.message
                ))
                .state(self.state_of(id).await.unwrap_or(Value::Null)));
            }
        };

        // D81: a release rebuilt from the archive is published before the pair is swapped, so
        // the restored release exists when the worker starts. Publication is one rename of the
        // verified tree; a failed restore takes it back.
        let recovered = match recovered {
            Some(recovered) => match self.publish_recovered_release(id, recovered).await {
                Ok(published) => Some(published),
                Err(e) => {
                    release::remove_tree(&stage_dir).ok();
                    drop(slot);
                    self.abort_restore(id, &rt, &current, capacity, mode, running, uid)
                        .await?;
                    return Err(restore_failed(format!(
                        "the archive's release could not be published: {}",
                        e.message
                    ))
                    .state(self.state_of(id).await.unwrap_or(Value::Null)));
                }
            },
            None => None,
        };

        // Swap the validated pair in. The original stays at `.restore-old` until the
        // restored pair has passed readiness.
        let old = app_dir.join(RESTORE_OLD);
        let rollback_data = || -> Result<(), ApiError> {
            let live = app_dir.join("pb_data");
            release::remove_tree(&live)
                .and_then(|_| fs::rename(&old, &live))
                .and_then(|_| File::open(&app_dir)?.sync_all())
                .map_err(|e| ApiError::internal("restore rollback", e))
        };
        let mut moved = false;
        let swapped = (|| -> std::io::Result<()> {
            let Some(staged_data) = &staged_data else {
                return Ok(());
            };
            release::remove_tree(&old)?;
            fs::rename(app_dir.join("pb_data"), &old)?;
            moved = true;
            fs::rename(staged_data, app_dir.join("pb_data"))?;
            File::open(&app_dir)?.sync_all()
        })();
        if let Err(e) = swapped {
            // Put back whatever moved; the live tree is authoritative.
            if moved {
                rollback_data()?;
            }
            if let Some(published) = &recovered {
                self.unpublish_recovered_release(id, published, &current)
                    .await;
            }
            release::remove_tree(&stage_dir).ok();
            // `abort_restore` takes the worker slot again.
            drop(slot);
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
            if want_data {
                rollback_data()?;
            }
            let _ = crate::isolation::prepare_app_tree(&app_dir, owner);
            if let Some(published) = &recovered {
                self.unpublish_recovered_release(id, published, &current)
                    .await;
            }
            release::remove_tree(&stage_dir).ok();
            // `abort_restore` takes the worker slot again.
            drop(slot);
            self.abort_restore(id, &rt, &current, capacity, mode, running, Some(owner))
                .await?;
            return Err(restore_failed(format!(
                "the restored data could not be handed to the app identity: {e}"
            ))
            .state(self.state_of(id).await.unwrap_or(Value::Null)));
        }

        // The archive's parts replace the app's own in one transaction that also records what
        // they replaced, so a failure here, a failed start below or an interruption puts the
        // data, variables, configuration and managed identity back together.
        let applied = {
            let idc = id.to_string();
            let before = previous.clone();
            self.db
                .run(move |c| -> rusqlite::Result<()> {
                    let tx =
                        c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                    db::save_restore_state(&tx, &idc, &before)?;
                    db::write_app_state(&tx, &idc, &next)?;
                    // D110: access that ends with the restore takes its grants and mail with it.
                    if db::state_managed_access_off(&next) && !db::state_managed_access_off(&before)
                    {
                        db::end_native_grants(&tx, &idc)?;
                    }
                    tx.commit()
                })
                .await
        };
        if let Err(e) = applied {
            if want_data {
                rollback_data()?;
                if let (Some(uid), true) = (uid, self.isolation.identities) {
                    let _ = crate::isolation::prepare_app_tree(&app_dir, uid);
                }
            }
            if let Some(published) = &recovered {
                self.unpublish_recovered_release(id, published, &current)
                    .await;
            }
            release::remove_tree(&stage_dir).ok();
            // `abort_restore` takes the worker slot again.
            drop(slot);
            self.abort_restore(id, &rt, &current, capacity, mode, running, uid)
                .await?;
            return Err(
                restore_failed(format!("the archive could not be applied: {e}"))
                    .state(self.state_of(id).await.unwrap_or(Value::Null)),
            );
        }
        // The restored configuration may have changed the app's mode.
        let restored_mode = self.app_mode(id).await;
        let keep_restored = restored_mode == crate::platform::Mode::AlwaysOn
            || (restored_mode == crate::platform::Mode::OnDemand && running);
        let Some(capacity) = capacity else {
            // Keep the rollback tree and intent for recovery.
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
                let worker = if keep_restored {
                    Some(w)
                } else {
                    drop(self.stop_worker(&rt, w, "restore").await);
                    None
                };
                // Keep the old tree until the durable intent has cleared.
                if let Err(e) = self.finish(id, Some(&release), Some("ok"), None).await {
                    // Not committed: recovery puts the previous data back, so nothing may
                    // still be writing to the restored copy (D130).
                    if let Some(w) = worker {
                        self.stop_worker(&rt, w, "restore").await;
                    }
                    return Err(e);
                }
                // D154: disabling an app ends its sharing, whichever way it was disabled.
                if restored_mode == crate::platform::Mode::Disabled {
                    rt.stop_preview(&self.hostlog, "restore").await;
                }
                release::remove_tree(&old).ok();
                release::remove_tree(&stage_dir).ok();
                // The intent is gone: the restore is committed, so what it replaced is too.
                let idc = id.to_string();
                if let Err(e) = self.db.run(move |c| db::clear_restore_state(c, &idc)).await {
                    eprintln!("app {id}: clearing the restore state: {e}");
                }
                *slot = worker;
                drop(slot);
                self.reload_routes().await?;
                self.queue_storage(id, "restore");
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
                        "release_recovered": recovered.is_some() && !derive,
                    }),
                );
                let pocketbase = self.app_row(id).await?.pocketbase;
                if let Some(u) = upgrade {
                    self.logs.lifecycle(
                        id,
                        Level::Info,
                        format!(
                            "runtime upgraded: PocketBase {} \u{2192} {} (v{current} \u{2192} v{release})",
                            app.pocketbase, u.pocketbase
                        ),
                        json!({
                            "operation": RUNTIME_UPGRADE,
                            "pocketbase": u.pocketbase,
                            "previous_pocketbase": app.pocketbase,
                            "release": release,
                            "previous_release": current,
                            "checkpoint": row.snapshot,
                        }),
                    );
                }
                Ok(json!({
                    "app_id": app.id,
                    "id": row.snapshot,
                    "trigger": row.trigger,
                    "release": release,
                    "captured_at": row.created_at,
                    "previous_release": current,
                    "variables": want_variables,
                    "data": want_data,
                    "release_recovered": recovered.is_some() && !derive,
                    "pocketbase": pocketbase,
                    "previous_pocketbase": app.pocketbase,
                    "outcome": if upgrade.is_some() { "upgraded" } else { "restored" },
                    "state": self.state_of(id).await.unwrap_or(Value::Null),
                }))
            }
            Err((e, capacity)) => {
                // The restored pair did not pass readiness: roll the whole pair back and put
                // the previous release and data back exactly as they were.
                if want_data {
                    rollback_data()?;
                }
                if let (Some(uid), true) = (uid, self.isolation.identities) {
                    let _ = crate::isolation::prepare_app_tree(&app_dir, uid);
                }
                self.put_back_state(id).await?;
                if let Some(published) = &recovered {
                    self.unpublish_recovered_release(id, published, &current)
                        .await;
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
                if let Err(e) = self.finish(id, Some(&current), Some(health), None).await {
                    if let Some(w) = worker {
                        self.stop_worker(&rt, w, "restore").await;
                    }
                    return Err(e);
                }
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
                let details = json!({
                    "id": row.snapshot,
                    "release": release,
                    "previous_release": current,
                    "pocketbase": app.pocketbase,
                    "errors": [{"stage": e.stage, "message": e.message}],
                });
                let state = self.state_of(id).await.unwrap_or(Value::Null);
                Err(match upgrade {
                    None => restore_failed(
                        "the restored release did not start; the previous release and data were put back",
                    ),
                    // D84: honest about what a database restore can and cannot undo.
                    Some(u) => ApiError::new(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "runtime_upgrade_failed",
                        format!(
                            "release {release} did not start on PocketBase {}; the previous runtime ({}), release, data and variables were put back from the checkpoint. Anything the attempt did outside the app's data (emails, webhooks, outbound calls) is not undone.",
                            u.pocketbase, app.pocketbase
                        ),
                    ),
                }
                .details(details)
                .state(state))
            }
        }
    }

    /// Open and validate the exact archive, extract its data (when wanted) into
    /// a private staging directory and verify every file against the SHA-256 captured in
    /// `backup.json` before anything is moved: paths, sizes, digests, the app/release binding,
    /// a consistent PocketBase DB, and the release tree hashing to the stored release row's D8
    /// content hash. D81: when that stored copy is missing or damaged, the archive's release
    /// tree is extracted and verified instead of refusing the restore. Nothing is started and
    /// nothing live is touched.
    #[allow(clippy::too_many_arguments)]
    async fn stage_restore(
        self: &Arc<Self>,
        app_dir: &Path,
        app: &str,
        archive_path: &Path,
        row: &db::BackupRow,
        stored: &Stored,
        want_data: bool,
        owner: Option<u32>,
    ) -> Result<Staged, ApiError> {
        // The extracted copy needs the same headroom as the live data, above the floor.
        let size = fs::metadata(archive_path)
            .map(|m| m.len())
            .map_err(|e| restore_failed(format!("the archive cannot be read: {e}")))?;
        let stage = app_dir.join(format!(
            "{RESTORE_STAGE_PREFIX}{}",
            crypto::random_hex::<8>()
        ));
        let mut b = fs::DirBuilder::new();
        b.mode(0o700);
        if let Err(e) = b.create(&stage) {
            return Err(restore_failed(format!(
                "the restore staging directory could not be created: {e}"
            )));
        }
        if let Err(e) = self.check_physical_space(size) {
            release::remove_tree(&stage).ok();
            return Err(e);
        }
        let p = self.clone();
        let result = tokio::task::spawn_blocking({
            let archive = archive_path.to_path_buf();
            let stage = stage.clone();
            let app = app.to_string();
            let recorded = row.clone();
            let live = stored.tree.clone();
            let stored_hash = stored.hash.clone();
            move || -> Result<Staged, ApiError> {
                let deadline = Instant::now() + BACKUP_TIMEOUT;
                let mut opened = archive::open(&archive, deadline, &archive::OWN)?;
                if opened.manifest.runtime.is_some()
                    && !recorded.app_uuid.as_deref().is_some_and(|uuid| p.custom_allowed(uuid))
                {
                    return Err(ApiError::validation("custom runtimes disabled for this app"));
                }
                if opened.metadata.app_id != app || opened.metadata.app_uuid != recorded.app_uuid {
                    return Err(ApiError::validation(
                        "the archive belongs to another app; refusing a cross-app restore",
                    ));
                }
                if opened.metadata.release != recorded.release
                    || opened.metadata.trigger != recorded.trigger
                    || opened.metadata.captured_at != recorded.created_at
                    || opened.metadata.data != recorded.data
                    || opened.metadata.variables != recorded.variables
                {
                    return Err(ApiError::validation(
                        "the archive metadata does not match its history entry",
                    ));
                }
                // D81: the stored pair is only trusted when the app's own tree still hashes to
                // the recorded row. A missing row, a missing tree or a damaged one is rebuilt
                // from the archive, whose files all carry their captured digest.
                let live_hash = live
                    .as_deref()
                    .and_then(|dir| release::hash_tree(dir).ok());
                let recover = match (&stored_hash, &live_hash) {
                    (Some(stored), Some(live)) => stored != live,
                    _ => true,
                };
                // Data (and, when recovering, the release tree) goes to the staging directory;
                // a trusted stored release is read and verified in place, since it is what runs.
                let release_stage = stage.join(archive::RELEASE);
                let mut dirs = std::collections::BTreeSet::new();
                let digests = archive::copy_entries(
                    &p,
                    &mut opened,
                    &stage,
                    &mut dirs,
                    deadline,
                    |name| {
                        let staged = (want_data
                            && (name == archive::NATIVE_DATA
                                || name.starts_with("pb_data/")))
                            || (recover && name.starts_with("release/"));
                        staged.then(|| stage.join(name))
                    },
                    |name| {
                        if name == crate::custom::ARCHIVED {
                            0o400
                        } else if name.starts_with("release/") {
                            0o444
                        } else {
                            0o600
                        }
                    },
                )?;
                let staged_data = stage.join("pb_data");
                if want_data {
                    if !fs::symlink_metadata(&staged_data).is_ok_and(|m| m.is_dir()) {
                        return Err(ApiError::validation(
                            "the archive's pb_data is missing or not a directory",
                        ));
                    }
                    archive::check_data_db(&p, &staged_data, owner)?;
                }
                let lines: std::collections::BTreeMap<&str, String> = digests
                    .iter()
                    .filter_map(|(name, digest)| {
                        let relative = name.strip_prefix("release/")?;
                        Some((relative, format!("{digest}  {relative}\n")))
                    })
                    .collect();
                let staged_hash = release::hash_lines(lines.values());
                if let Some(recorded_hash) = &stored_hash
                    && &staged_hash != recorded_hash
                {
                    return Err(ApiError::validation(
                        "the archive's release tree does not match the stored release; refusing to restore a mismatched pair",
                    ));
                }
                if recover {
                    crate::custom::validate_tree(&release_stage, &opened.manifest)
                        .map_err(|_| ApiError::validation("invalid custom runtime"))?;
                }
                let recovered = if recover {
                    // The rebuilt tree gets the same layout as a published release; it is
                    // sealed after the rename, because a directory cannot be renamed while it
                    // is read-only.
                    for native in release::NATIVE_DIRS {
                        archive::make_dirs(&p, &release_stage.join(native), &stage, &mut dirs)?;
                    }
                    Some(Recovered {
                        dir: release_stage,
                        row: archive::release_row(&opened, &digests)?,
                    })
                } else {
                    if live_hash.as_deref() != Some(staged_hash.as_str()) {
                        return Err(ApiError::validation(
                            "the stored release could not be verified against the archive",
                        ));
                    }
                    None
                };
                Ok(Staged {
                    dir: stage.clone(),
                    variables: std::mem::take(&mut opened.variables),
                    identity: opened.identity.take(),
                    platform_settings: std::mem::take(&mut opened.metadata.platform_settings),
                    pocketbase: opened.metadata.pocketbase.clone(),
                    recovered,
                })
            }
        })
        .await
        .map_err(|e| ApiError::internal("restore staging", e))?;
        match result {
            Ok(staged) => Ok(staged),
            Err(e) => {
                release::remove_tree(&stage).ok();
                Err(e)
            }
        }
    }

    /// D81: publish a release the archive rebuilt, by renaming the sealed staging tree into
    /// `releases/<version>`: the app has either the whole verified tree or nothing. A
    /// directory already at the target is the damaged copy this restore replaces, or debris
    /// of an interrupted publication. The row is written after the tree, like an upload, so a
    /// crash between the two leaves removable debris rather than a row without its tree.
    async fn publish_recovered_release(
        self: &Arc<Self>,
        id: &str,
        recovered: Recovered,
    ) -> Result<Published, ApiError> {
        let releases = self.app_dir(id).join("releases");
        let target = releases.join(&recovered.row.version);
        let (t, s, dir) = (target.clone(), recovered.dir.clone(), releases.clone());
        let moved = tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            let step = |what: &str| {
                let what = what.to_string();
                move |e: std::io::Error| std::io::Error::new(e.kind(), format!("{what}: {e}"))
            };
            if !dir.is_dir() {
                fs::DirBuilder::new()
                    .mode(0o700)
                    .create(&dir)
                    .map_err(step("creating the releases directory"))?;
            }
            release::remove_tree(&t).map_err(step("clearing the target"))?;
            fs::rename(&s, &t).map_err(step("renaming the recovered tree into place"))?;
            seal_tree(&t).map_err(step("sealing the recovered tree"))?;
            File::open(&dir)
                .and_then(|d| d.sync_all())
                .map_err(step("syncing the releases directory"))
        })
        .await
        .map_err(|e| ApiError::internal("release recovery", e))?;
        if let Err(e) = moved {
            release::remove_tree(&target).ok();
            return Err(ApiError::internal("publishing the recovered release", e));
        }
        let (idc, row) = (id.to_string(), recovered.row);
        let (created, existing) = self
            .db
            .run({
                let idc = idc.clone();
                let row = row.clone();
                move |c| {
                    Ok::<_, rusqlite::Error>((
                        db::insert_recovered_release(c, &idc, &row)?,
                        db::get_release(c, &idc, &row.version)?,
                    ))
                }
            })
            .await?;
        if !created && existing.as_ref().map(|r| &r.content_hash) != Some(&row.content_hash) {
            release::remove_tree(&target).ok();
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "version_conflict",
                "this release was published concurrently with different content; the recovered tree was discarded",
            ));
        }
        Ok(Published {
            version: row.version,
            dir: target,
            row_inserted: created,
        })
    }

    /// D81: take a published release back when the restore it belonged to is rolled back: the
    /// tree first, then the row this restore created. The release the app is falling back to
    /// is never removed, even when the archive's release is that same version.
    async fn unpublish_recovered_release(&self, id: &str, published: &Published, current: &str) {
        if published.version == current {
            return;
        }
        let dir = published.dir.clone();
        if let Err(e) = tokio::task::spawn_blocking(move || release::remove_tree(&dir)).await {
            eprintln!("app {id}: removing the recovered release: {e}");
        }
        if published.row_inserted {
            let (idc, version) = (id.to_string(), published.version.clone());
            if let Err(e) = self
                .db
                .run(move |c| db::drop_recovered_release(c, &idc, &version))
                .await
            {
                eprintln!("app {id}: removing the recovered release row: {e}");
            }
        }
    }

    /// The platform-DB state a restore leaves behind, validated before anything moves. The
    /// archive's configuration always replaces the app's; its variables replace the ordinary
    /// ones only when asked for; its managed identity (resealed with this host's key, or none
    /// when the app had none) replaces the app's exactly when the data does.
    #[allow(clippy::too_many_arguments)]
    fn restored_state(
        &self,
        id: &str,
        previous: &db::AppState,
        staged: Staged,
        want_variables: bool,
        want_data: bool,
        req: &RestoreRequest,
        upgrade: Option<&str>,
    ) -> Result<db::AppState, ApiError> {
        let Staged {
            variables,
            identity,
            platform_settings,
            pocketbase,
            ..
        } = staged;
        // D84: data and its runtime are one pair. Restoring the data restores the runtime it
        // was captured with (the only way back to an older runtime); without the data the
        // archive's runtime must be the one the app runs. An upgrade moves to its target.
        let pinned = previous.pocketbase.as_deref().unwrap_or_default();
        let pocketbase = match upgrade {
            Some(target) => target.to_string(),
            None if want_data || pocketbase == pinned => pocketbase,
            None => return Err(runtime_mismatch(&pocketbase, pinned)),
        };
        let mut rows: Vec<db::StoredVar> = previous
            .variables
            .iter()
            .filter(|v| !want_variables && !crate::validate::is_reserved_prefix(&v.name))
            .cloned()
            .collect();
        let mut configuration =
            crate::portability::config_changes(platform_settings, req.security.as_ref())?;
        // D110: managed access belongs to the data and its managed account. Restoring data
        // brings the archive's choice with it (an archive that never recorded one is on); a
        // restore that leaves the data alone leaves the choice alone.
        let archived_on = !configuration.iter().any(|c| {
            c.name == db::MANAGED_ACCESS_VAR
                && matches!(&c.op, db::VarOp::Set { value: Some(v), .. } if v == "off")
        });
        let was_on = !previous
            .variables
            .iter()
            .any(|v| v.name == db::MANAGED_ACCESS_VAR && v.value.as_deref() == Some("off"));
        configuration.retain(|c| c.name != db::MANAGED_ACCESS_VAR);
        if want_data {
            if !was_on && archived_on && identity.is_some() {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    "managed_access_disabled",
                    "this backup holds the managed PocketBase account but managed access is off for this app; create managed access first so the restore cannot bring it back unnoticed",
                ));
            }
            if !archived_on {
                configuration.push(db::VarChange {
                    name: db::MANAGED_ACCESS_VAR.into(),
                    op: db::VarOp::Set {
                        plain_len: 3,
                        value: Some("off".into()),
                        sealed: None,
                        secret: false,
                    },
                });
            }
        } else if !was_on {
            configuration.push(db::VarChange {
                name: db::MANAGED_ACCESS_VAR.into(),
                op: db::VarOp::Set {
                    plain_len: 3,
                    value: Some("off".into()),
                    sealed: None,
                    secret: false,
                },
            });
        }
        rows.extend(db::stored_vars(configuration));
        if want_variables {
            rows.extend(db::stored_vars(crate::portability::archive_changes(
                self, id, variables,
            )?));
        }
        let identity = if want_data {
            identity
                .map(|bytes| crate::delegated::reseal_identity(self, id, &bytes))
                .transpose()?
        } else {
            previous.identity.clone()
        };
        Ok(db::AppState {
            variables: rows,
            identity,
            pocketbase: Some(pocketbase),
        })
    }

    /// Roll the DB half of a failed restore back: variables, configuration
    /// and managed identity exactly as they were, in one transaction.
    async fn put_back_state(&self, id: &str) -> Result<(), ApiError> {
        let idc = id.to_string();
        self.db
            .run(move |c| db::rollback_restore_state(c, &idc))
            .await?;
        Ok(())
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
        if let Err(e) = self.finish(id, Some(current), Some(health), None).await {
            if let Some(w) = worker {
                self.stop_worker(rt, w, "restore").await;
            }
            return Err(e);
        }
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
    /// D130: returns the apps that could not be put back. They keep their intent, so they stay
    /// in maintenance, and their `.restore-old`: it is the only copy of the previous data.
    pub(crate) async fn recover_backups(&self) -> anyhow::Result<Vec<String>> {
        let mut held = Vec::new();
        for (id, _) in self.db.run(|c| db::pending_restores(c)).await? {
            if let Err(e) = self.recover_restore(&id).await {
                eprintln!(
                    "app {id}: its interrupted restore could not be rolled back; the app stays in maintenance and this is retried: {e:#}"
                );
                held.push(id);
            }
        }
        for app in self.db.run(|c| db::list_apps(c)).await? {
            if !held.contains(&app.id) {
                self.sweep_app_restore_dirs(&self.app_dir(&app.id));
            }
        }
        // A saved state without a pending restore belongs to a restore that committed.
        let pending: Vec<String> = self
            .db
            .run(|c| db::pending_restores(c))
            .await?
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        self.db
            .run(move |c| db::clear_stale_restore_states(c, &pending))
            .await?;
        self.sweep_backup_archives().await?;
        Ok(held)
    }

    /// Put one interrupted restore back: the data first, then the variables, configuration and
    /// identity it came with. Safe to repeat from any interruption point.
    pub(crate) async fn recover_restore(&self, id: &str) -> anyhow::Result<()> {
        let app_dir = self.app_dir(id);
        let old = app_dir.join(RESTORE_OLD);
        // Only absence means the swap never began or rollback already moved the
        // original back. On a lookup failure keep the intent and the rollback copy.
        let moved = match fs::symlink_metadata(&old) {
            Ok(meta) if meta.is_dir() => true,
            Ok(_) => anyhow::bail!("restore rollback path is not a directory"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(e.into()),
        };
        if moved {
            eprintln!("app {id}: an interrupted restore is rolled back to its previous data");
            let dir = app_dir.clone();
            tokio::task::spawn_blocking(move || -> std::io::Result<()> {
                let live = dir.join("pb_data");
                release::remove_tree(&live)?;
                fs::rename(dir.join(RESTORE_OLD), &live)?;
                File::open(&dir)?.sync_all()
            })
            .await??;
            let idc = id.to_string();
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
        self.put_back_state(id)
            .await
            .map_err(|e| anyhow::anyhow!("{}", e.message))?;
        self.sweep_app_restore_dirs(&app_dir);
        Ok(())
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
                .run(move |c| db::list_backups(c, Some(&idc), None, u32::MAX))
                .await?;
            for row in rows {
                if row.repository.is_none() {
                    known.insert((
                        app.id.clone(),
                        row.trigger,
                        format!("{}.{ARCHIVE_EXT}", row.snapshot),
                    ));
                }
            }
        }
        tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            // D91: one unreadable or stray entry is logged and skipped; it must not stop
            // the gateway (and so every app) from starting.
            let drop_path = |path: &Path| {
                if let Err(e) = release::remove_tree(path) {
                    eprintln!("backup sweep: {} stays: {e}", path.display());
                }
            };
            for entry in fs::read_dir(&root)? {
                let Ok(entry) = entry else { continue };
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name == ".restic-cache" {
                    continue;
                }
                if name.starts_with(INCOMING_PREFIX) {
                    drop_path(&entry.path());
                    continue;
                }
                if !entry.path().is_dir() {
                    continue;
                }
                let app = name.into_owned();
                if !known.iter().any(|(k, _, _)| *k == app) {
                    drop_path(&entry.path());
                    continue;
                }
                let Ok(triggers) = fs::read_dir(entry.path()) else {
                    continue;
                };
                for trigger in triggers.flatten() {
                    let t = trigger.file_name().to_string_lossy().into_owned();
                    let Ok(files) = fs::read_dir(trigger.path()) else {
                        // A stray file where a trigger directory belongs.
                        continue;
                    };
                    for file in files.flatten() {
                        let fname = file.file_name().to_string_lossy().into_owned();
                        if !known.contains(&(app.clone(), t.clone(), fname)) {
                            drop_path(&file.path());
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

    fn schedule(cron: &str, cursor: &str) -> db::BackupSchedule {
        db::BackupSchedule {
            id: "bs_x".into(),
            name: "n".into(),
            selector: db::Selector {
                mode: "all".into(),
                apps: vec![],
            },
            cron: cron.into(),
            variables: true,
            data: true,
            keep: 3,
            enabled: true,
            created_at: cursor.into(),
            cursor_at: cursor.into(),
            last_run_at: None,
            last_result: None,
            last_detail: None,
        }
    }

    /// D133: ZIP64 is read only from an archive this platform wrote, and only when its end
    /// records agree with each other.
    #[test]
    fn a_zip64_archive_opens_as_our_own_and_never_as_an_upload() {
        use std::os::unix::fs::FileExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.zip");
        let mut zip = ZipWriter::new(File::create(&path).unwrap());
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for n in 0..70_000 {
            zip.start_file(format!("pb_data/{n}"), options).unwrap();
        }
        zip.start_file("pb_data/large", options.large_file(true))
            .unwrap();
        zip.write_all(b"flagged as large").unwrap();
        zip.finish().unwrap();
        let open = |bounds| {
            archive::open_zip(&path, Instant::now() + BACKUP_TIMEOUT, bounds)
                .map(|(zip, _)| zip.len())
                .map_err(|e| e.message)
        };
        assert_eq!(open(&archive::OWN), Ok(70_001));
        assert!(open(&archive::UPLOADED).is_err());

        // The end of the file: a 56-byte ZIP64 record, its 20-byte locator, the 22-byte record.
        let file = File::options().read(true).write(true).open(&path).unwrap();
        let end = file.metadata().unwrap().len();
        for (what, back) in [
            ("record signature", 98),
            ("record size", 94),
            ("disk number", 82),
            ("entries on this disk", 74),
            ("entries", 66),
            ("index length", 58),
            ("index offset", 50),
            ("locator signature", 42),
            ("locator offset", 34),
            ("disk count", 26),
            ("short entry count", 12),
            ("short index offset", 6),
        ] {
            let mut byte = [0];
            file.read_exact_at(&mut byte, end - back).unwrap();
            file.write_all_at(&[byte[0] ^ 1], end - back).unwrap();
            assert!(open(&archive::OWN).is_err(), "{what}");
            file.write_all_at(&byte, end - back).unwrap();
        }
        assert_eq!(open(&archive::OWN), Ok(70_001));
    }

    #[test]
    fn a_schedule_is_due_at_the_first_match_after_its_cursor() {
        let at = |s| db::parse_time(s).unwrap();
        let daily = schedule("0 3 * * *", "2026-01-02T02:00:00Z");
        assert!(!schedule_due(&None, &daily, at("2026-01-02T02:59:59Z")));
        assert!(schedule_due(&None, &daily, at("2026-01-02T03:00:20Z")));
        // A run missed while the gateway was down still runs once; one already taken does not.
        assert!(schedule_due(&None, &daily, at("2026-01-05T00:00:00Z")));
        let done = schedule("0 3 * * *", "2026-01-02T03:00:10Z");
        assert!(!schedule_due(&None, &done, at("2026-01-02T03:30:00Z")));
        assert_eq!(
            next_run(&None, "*/15 * * * *", at("2026-01-02T03:04:05Z")),
            Some(at("2026-01-02T03:15:00Z"))
        );
        assert!(!schedule_due(
            &None,
            &schedule("not cron", "2026-01-01T00:00:00Z"),
            at("2026-02-01T00:00:00Z")
        ));
    }

    #[test]
    fn selectors_and_counts_are_validated() {
        let mut sel = db::Selector {
            mode: "all".into(),
            apps: vec![],
        };
        assert!(apply_selector(&mut sel, Some("include".into()), None).is_err());
        assert!(apply_selector(&mut sel, None, Some(vec!["Bad_Id".into()])).is_err());
        assert!(apply_selector(&mut sel, Some("some".into()), None).is_err());
        let mut sel = db::Selector {
            mode: "all".into(),
            apps: vec![],
        };
        apply_selector(
            &mut sel,
            Some("exclude".into()),
            Some(vec!["beta".into(), "alpha".into(), "beta".into()]),
        )
        .unwrap();
        assert_eq!(sel.apps, ["alpha", "beta"]);
        assert!(!sel.selects("alpha") && sel.selects("gamma"));
        apply_selector(&mut sel, Some("all".into()), None).unwrap();
        assert!(sel.apps.is_empty() && sel.selects("alpha"));
        assert!(check_keep(0).is_err() && check_keep(db::MAX_BACKUP_KEEP + 1).is_err());
        assert!(check_keep(1).is_ok() && check_keep(db::MAX_BACKUP_KEEP).is_ok());
        assert_eq!(clean_notes(Some("  ")).unwrap(), None);
        assert!(clean_notes(Some(&"x".repeat(db::MAX_BACKUP_NOTES + 1))).is_err());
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
            "variables.json",
            "identity.json",
        ] {
            assert!(archive::path(ok.as_bytes()).is_ok(), "{ok}");
        }
        for bad in [
            "../pb_data/data.db",
            "/pb_data/data.db",
            "other/file",
            "pb_data/../x",
            "release/node_modules/x.js",
            "release/pb_public/x.so",
            "variables.json/",
        ] {
            assert!(archive::path(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn legacy_metadata_cannot_claim_a_lossless_restore() {
        let old = r#"{"format_version":1,"app_id":"a","release":"1","trigger":"scheduled",
            "captured_at":"2026-01-01T00:00:00Z","pocketbase":"0.0.0","files":{}}"#;
        assert!(serde_json::from_str::<BackupMetadata>(old).is_err());
    }

    #[test]
    fn archives_of_earlier_builds_still_parse_and_never_carry_settings_forward() {
        let m: BackupMetadata = serde_json::from_str(
            r#"{"format_version":2,"app_id":"a","release":"1","trigger":"pre_activation",
            "captured_at":"2026-01-01T00:00:00Z","pocketbase":"0.0.0","files":{},
            "variables":true,"data":true,"platform_settings":{},
            "backup_settings":{"scheduled":true,"interval_minutes":5}}"#,
        )
        .unwrap();
        assert!(
            !serde_json::to_string(&m)
                .unwrap()
                .contains("backup_settings")
        );
        assert_eq!(kind("pre_activation"), "deploy");
    }

    /// D113: the tag vocabulary is exactly the archive's identity block, rendered the same
    /// way for every capture, and every value is safe as a Restic `--tag`.
    #[test]
    fn the_tag_vocabulary_is_the_archive_identity_block() {
        let m = BackupMetadata {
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
        };
        let tags = identity::tags(&m);
        assert_eq!(
            tags,
            [
                "app-backup-v3",
                "app-uuid=0f0e0d0c-0b0a-4908-8706-050403020100",
                "app=notes",
                "trigger=pre_activation",
                "release=1.0.0",
                "pocketbase=0.43.1",
                "captured_at=2026-01-01T00:00:00Z",
                "variables=true",
                "data=false",
            ]
        );
        assert!(tags.iter().all(|t| identity::clean(t)));
        // Every unified value of a real capture is inside the tag alphabet.
        for value in [
            "0f0e0d0c-0b0a-4908-8706-050403020100",
            "notes",
            "pre_activation",
            "1.0.0",
            "0.43.1",
            "2026-01-01T00:00:00.123456789+02:00",
        ] {
            assert!(identity::clean(value), "{value}");
        }
        for value in ["", "a,b", "a b", "a\nb", "a\u{7f}b"] {
            assert!(!identity::clean(value), "{value:?}");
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
            b.archive("alpha", Trigger::Deploy, &"b".repeat(64)),
            PathBuf::from(format!(
                "/data/backups/alpha/pre_activation/{}.zip",
                "b".repeat(64)
            ))
        );
    }
}
