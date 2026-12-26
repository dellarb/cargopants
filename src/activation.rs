//! Release upload and deletion (D7, D8, D20), transactional
//! activation with drain, stop, start, readiness and a single code-only revert
//! (D13–D15), the variable restart (D11), and startup recovery of interrupted
//! operations and staging debris.

use crate::{
    db,
    error::ApiError,
    events::Event,
    lifecycle::StartError,
    logs::Level,
    platform::*,
    release::{self, ArchiveError, LIMITS},
};
use axum::http::StatusCode;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    path::Path,
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};
use tokio::time::{Instant as TokioInstant, sleep, timeout_at};

/// D13: ordinary requests drain for at most 5 s; the drain ends early at zero in-flight.
pub const DRAIN: Duration = Duration::from_secs(5);
const ACTIVATION_RESPONSE_TIMEOUT: Duration = Duration::from_secs(58);
/// D23: release validation and extraction.
pub const EXTRACT_TIMEOUT: Duration = Duration::from_secs(30);

/// `(free, total)` bytes of the filesystem holding `path`; free is what unprivileged writers
/// may still use.
pub fn fs_space(path: &Path) -> std::io::Result<(u64, u64)> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(std::io::Error::other)?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok((
        s.f_bavail.saturating_mul(s.f_frsize),
        s.f_blocks.saturating_mul(s.f_frsize),
    ))
}

fn activation_timeout(attempt_id: &str, version: &str) -> ApiError {
    ApiError::new(
        StatusCode::GATEWAY_TIMEOUT,
        "activation_timeout",
        "the activation response deadline elapsed; check GET /active for the attempt outcome",
    )
    .details(json!({"attempt_id": attempt_id, "attempted_version": version}))
}

/// `pinned`: the app's runtime (D84); `runnable` says whether this release can start on it.
pub fn release_json(r: &db::ReleaseRow, active: bool, pinned: &str) -> Value {
    let manifest = serde_json::from_str::<Value>(&r.manifest).unwrap_or(Value::Null);
    let runnable = manifest["pocketbase"].as_str().is_some_and(|v| {
        crate::lifecycle::runtime_compatibility(v, pinned)
            == crate::lifecycle::Compatibility::Supported
    });
    json!({
        "version": r.version,
        "content_hash": r.content_hash,
        "size_bytes": r.size_bytes,
        "uploaded_at": r.uploaded_at,
        "active": active,
        // D85: never activated; the dashboard offers Promote instead of Activate.
        "staged": !active && r.activated_at.is_none(),
        // D58: always present; null for a release uploaded with no note.
        "release_notes": r.notes,
        "manifest": manifest,
        "runnable": runnable,
    })
}

pub(crate) fn release_not_found(version: &str) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "release_not_found",
        "no such release for this app",
    )
    .details(json!({ "version": version }))
}

pub fn archive_error(e: ArchiveError) -> ApiError {
    let unprocessable = StatusCode::UNPROCESSABLE_ENTITY;
    match e {
        ArchiveError::Invalid { message, path } => {
            let e = ApiError::new(unprocessable, "archive_invalid", message);
            match path {
                Some(p) => e.details(json!({ "path": p })),
                None => e,
            }
        }
        ArchiveError::Manifest(m) => ApiError::new(unprocessable, "manifest_invalid", m),
        ArchiveError::Runtime {
            required,
            available,
        } => ApiError::new(
            unprocessable,
            "incompatible_runtime",
            "the manifest requires a PocketBase version this app cannot run (D9, D84)",
        )
        .details(json!({ "required": required, "available": available })),
        ArchiveError::TooLarge(m) => {
            ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large", m).details(json!({
                "archive_bytes": LIMITS.archive_bytes, "entries": LIMITS.entries,
                "total_bytes": LIMITS.total_bytes, "file_bytes": LIMITS.file_bytes,
                "compression_ratio": LIMITS.ratio,
            }))
        }
        ArchiveError::Timeout => ApiError::new(
            unprocessable,
            "archive_invalid",
            "validating and extracting the archive took longer than 30 s",
        ),
        ArchiveError::Io(m) => ApiError::internal("release extraction", m),
    }
}

/// Fields of an operation intent (D13); `kind` and `prior_lifecycle` are internal additions.
pub(crate) struct Attempt {
    pub(crate) intent: Value,
}
impl Attempt {
    pub(crate) fn new(
        id: &str,
        kind: &str,
        target: &str,
        previous: Option<&str>,
        prior_lifecycle: &str,
    ) -> Attempt {
        Attempt {
            intent: json!({
                "kind": kind,
                "attempt_id": id,
                "attempted_version": target,
                "previous_version": previous,
                "started_at": db::now_string(),
                "finished_at": null,
                "outcome": null,
                "recovery": null,
                "prior_lifecycle": prior_lifecycle,
            }),
        }
    }
    fn record(
        &self,
        outcome: &str,
        recovery: Option<&str>,
        data_changed: bool,
        errors: &[StartError],
    ) -> Value {
        let mut r = public_record(&self.intent);
        r["finished_at"] = json!(db::now_string());
        r["outcome"] = json!(outcome);
        r["recovery"] = json!(recovery);
        r["data_may_have_changed"] = json!(data_changed);
        r["errors"] = json!(
            errors
                .iter()
                .map(|e| json!({"version": e.version, "stage": e.stage, "message": e.message}))
                .collect::<Vec<_>>()
        );
        r
    }
}

/// The contract's `ActivationRecord`: the stored JSON without internal fields.
pub fn public_record(v: &Value) -> Value {
    let mut v = v.clone();
    if let Some(o) = v.as_object_mut() {
        o.remove("prior_lifecycle");
    }
    v
}

/// Hold the full estimate until the write finishes. Concurrent admissions
/// can be conservative while some bytes have already reached disk.
pub(crate) struct SpaceReservation<'a> {
    counter: &'a std::sync::Mutex<u64>,
    bytes: u64,
}

impl Drop for SpaceReservation<'_> {
    fn drop(&mut self) {
        *self.counter.lock().expect("space reservations") -= self.bytes;
    }
}

impl<'a> SpaceReservation<'a> {
    fn acquire(
        counter: &'a std::sync::Mutex<u64>,
        bytes: u64,
        check: impl FnOnce(u64) -> Result<(), ApiError>,
    ) -> Result<Self, ApiError> {
        let mut reserved = counter.lock().expect("space reservations");
        check(bytes.saturating_add(*reserved))?;
        *reserved += bytes;
        Ok(Self { counter, bytes })
    }
}

#[test]
fn concurrent_admissions_cannot_spend_the_same_headroom() {
    let counter = std::sync::Mutex::new(0);
    let admit = || {
        SpaceReservation::acquire(&counter, 300, |total| {
            if total <= 700 - 256 {
                Ok(())
            } else {
                Err(ApiError::bad_request("floor"))
            }
        })
    };
    let first = admit().unwrap();
    assert!(admit().is_err());
    drop(first);
    assert!(admit().is_ok());
}

impl Platform {
    pub(crate) fn reserve_space(&self, needed: u64) -> Result<SpaceReservation<'_>, ApiError> {
        SpaceReservation::acquire(&self.reserved_space, needed, |total| {
            self.check_physical_space(total)
        })
    }

    /// D7: refuse work that would cross the host free-space floor.
    pub fn check_space(&self, needed: u64) -> Result<(), ApiError> {
        self.reserve_space(needed).map(drop)
    }

    // Inside a reserved transfer, recheck actual free space for external writers.
    pub(crate) fn check_physical_space(&self, needed: u64) -> Result<(), ApiError> {
        let (free, _) = fs_space(&self.paths.data).map_err(|e| ApiError::internal("statvfs", e))?;
        let floor = self.storage_floor.load(Ordering::Acquire);
        if free < floor.saturating_add(needed) {
            return Err(ApiError::new(
                StatusCode::INSUFFICIENT_STORAGE,
                "insufficient_storage",
                "this would leave less free space than the host floor",
            )
            .details(json!({"free_bytes": free, "needed_bytes": needed, "floor_bytes": floor})));
        }
        Ok(())
    }

    /// D32: a release upload may not push the app past its storage allowance. This is the
    /// hard point of the allowance; writes by the app itself are only sampled.
    pub async fn check_allowance(&self, id: &str, needed: u64) -> Result<(), ApiError> {
        let idc = id.to_string();
        let allowance = self
            .db
            .run(move |c| db::get_variable(c, &idc, "PLATFORM_STORAGE_ALLOWANCE"))
            .await?
            .and_then(|v| v.parse::<u64>().ok());
        let Some(allowance) = allowance else {
            return Ok(());
        };
        let current = self
            .refresh_storage(id)
            .await
            .ok_or_else(|| {
                ApiError::internal("storage allowance", "incomplete storage measurement")
            })?
            .total();
        if current.saturating_add(needed) > allowance {
            return Err(ApiError::new(
                StatusCode::INSUFFICIENT_STORAGE,
                "storage_allowance_exceeded",
                "this upload would take the app past its storage allowance",
            )
            .details(json!({"current_bytes": current, "needed_bytes": needed, "allowance_bytes": allowance})));
        }
        Ok(())
    }

    pub(crate) async fn app_row(&self, id: &str) -> Result<db::AppRow, ApiError> {
        let idc = id.to_string();
        self.db
            .run(move |c| db::get_app(c, &idc))
            .await?
            .filter(|a| a.lifecycle != "deleting")
            .ok_or_else(ApiError::app_not_found)
    }

    pub(crate) async fn state_of(&self, id: &str) -> Option<Value> {
        self.load_app_json(id)
            .await
            .ok()
            .flatten()
            .and_then(|v| v.get("state").cloned())
    }

    pub(crate) async fn busy(&self, id: &str) -> ApiError {
        ApiError::busy(self.state_of(id).await)
    }

    /// App keys are revalidated under the operation lock: a key issued for a deleted
    /// app (whose ID was reused), a multi-app key whose scope for this app is gone, a key
    /// revoked meanwhile, or one downgraded below the Deploy this operation needs cannot
    /// drive it (D5, D60, D85).
    pub(crate) async fn recheck_app_key(
        &self,
        id: &str,
        app_key: Option<&str>,
    ) -> Result<(), ApiError> {
        let Some(key_id) = app_key.map(str::to_string) else {
            return Ok(());
        };
        let idc = id.to_string();
        self.db
            .run(move |c| {
                db::check_key_app_permission(c, &key_id, &idc, crate::keys::AppPermission::Deploy)
            })
            .await?
            .map_err(crate::api::key_error)
    }

    // ------------------------------------------------------------ releases

    pub async fn list_releases(&self, id: &str) -> Result<Value, ApiError> {
        let app = self.app_row(id).await?;
        let idc = id.to_string();
        let rows = self.db.run(move |c| db::list_releases(c, &idc)).await?;
        let releases: Vec<Value> = rows
            .iter()
            .map(|r| {
                let mut view = release_json(
                    r,
                    app.active_version.as_deref() == Some(r.version.as_str()),
                    &app.pocketbase,
                );
                if !view["manifest"]["runtime"].is_null() && !self.custom_allowed(&app.app_uuid) {
                    view["runnable"] = Value::Bool(false);
                }
                view
            })
            .collect();
        Ok(json!({ "releases": releases }))
    }

    /// Validate, extract into private staging, hash, then publish atomically (D7, D8, D20).
    /// Returns `(created, ReleaseUploaded)`.
    pub async fn upload_release(
        self: &Arc<Self>,
        app: db::AppRow,
        app_key: Option<String>,
        body: axum::body::Bytes,
        notes: Option<String>,
        format: crate::release::ArchiveFormat,
    ) -> Result<(bool, Value), ApiError> {
        self.upload_from_base(app, app_key, body, notes, format, None)
            .await
    }

    pub(crate) async fn upload_from_base(
        self: &Arc<Self>,
        app: db::AppRow,
        app_key: Option<String>,
        body: axum::body::Bytes,
        notes: Option<String>,
        format: crate::release::ArchiveFormat,
        base: Option<release::Base>,
    ) -> Result<(bool, Value), ApiError> {
        let id = app.id.as_str();
        let deadline = Instant::now() + EXTRACT_TIMEOUT;
        let bytes = body.clone();
        // D84: a release for the app's pinned runtime, or for a newer supported one (staged
        // for an explicit runtime upgrade). Only a release for the pin ever starts.
        let accepted: Vec<String> = crate::runtime::supported()
            .iter()
            .filter(|v| **v == app.pocketbase || crate::runtime::is_upgrade(&app.pocketbase, v))
            .cloned()
            .collect();
        let rt = self
            .existing_runtime(id)
            .ok_or_else(ApiError::app_not_found)?;
        // Hold the publication lock from base lookup through extraction and commit.
        let guard = if base.is_some() {
            Some(rt.releases.lock().await)
        } else {
            None
        };
        let source = if let Some(base) = base {
            let app_id = id.to_owned();
            let version = base.version.clone();
            let row = self
                .db
                .run(move |c| db::get_release(c, &app_id, &version))
                .await?;
            if row.is_none_or(|r| r.content_hash != base.hash) {
                return Err(ApiError::bad_request(
                    "base release changed or missing, refresh Releases",
                ));
            }
            let dir = checked_dir(&self.app_dir(id).join("releases").join(&base.version))
                .map_err(|e| ApiError::internal("base release", e))?;
            Some((dir, base))
        } else {
            None
        };
        let plan = tokio::task::spawn_blocking(move || {
            let accepted: Vec<&str> = accepted.iter().map(String::as_str).collect();
            if let Some((dir, base)) = source {
                release::inspect_tar(
                    &bytes,
                    &LIMITS,
                    &accepted,
                    format,
                    Some(deadline),
                    Some((&dir, &base)),
                )
            } else {
                release::inspect_with(&bytes, &LIMITS, &accepted, format, Some(deadline))
            }
        })
        .await
        .map_err(|e| ApiError::internal("archive inspection", e))?
        .map_err(archive_error)?;
        if plan.manifest.runtime.is_some() && !self.custom_allowed(&app.app_uuid) {
            return Err(ApiError::validation(
                "custom runtimes disabled for this app",
            ));
        }
        let _publishing = match guard {
            Some(guard) => guard,
            None => rt.releases.lock().await,
        };
        let (idc, created_at, key) = (id.to_string(), app.created_at.clone(), app_key.clone());
        let authorised = self
            .db
            .run(move |c| db::authorise_release_upload(c, &idc, &created_at, key.as_deref()))
            .await?;
        if let Err(outcome) = authorised {
            return Err(match outcome {
                db::InsertRelease::Key(k) => crate::api::key_error(k),
                _ => ApiError::app_not_found(),
            });
        }
        // D32: staging and decompression headroom (4 KiB per entry for inodes and rounding).
        let needed = body.len() as u64 + plan.declared_bytes + 4096 * plan.entry_count() as u64;
        let _space = self.reserve_space(needed)?;
        self.check_allowance(id, needed).await?;
        let app_dir =
            checked_dir(&self.app_dir(id)).map_err(|e| ApiError::internal("app dir", e))?;
        let tmp =
            checked_dir(&app_dir.join("tmp")).map_err(|e| ApiError::internal("app tmp", e))?;
        let staging = tmp.join(format!("staging-{}", crate::crypto::random_hex::<8>()));
        let manifest = plan.manifest.clone();
        let st = staging.clone();
        let extracted = tokio::task::spawn_blocking(move || {
            let r = release::extract(&body, &plan, &st, &LIMITS, deadline);
            if r.is_err() {
                let _ = release::remove_tree(&st);
            }
            r
        })
        .await
        .map_err(|e| ApiError::internal("archive extraction", e))?
        .map_err(archive_error)?;
        let discard = |p: std::path::PathBuf| async move {
            let _ = tokio::task::spawn_blocking(move || release::remove_tree(&p)).await;
        };
        let row = db::ReleaseRow {
            version: manifest.version.clone(),
            content_hash: extracted.content_hash.clone(),
            size_bytes: extracted.size_bytes as i64,
            manifest: serde_json::to_string(&manifest).expect("manifest JSON"),
            uploaded_at: db::now_string(),
            notes,
            activated_at: None,
        };
        let (idc, created_at, key, candidate) = (
            id.to_string(),
            app.created_at.clone(),
            app_key.clone(),
            row.clone(),
        );
        let existing = self
            .db
            .run(move |c| {
                db::check_release_upload(c, &idc, &created_at, key.as_deref(), &candidate)
            })
            .await;
        match existing {
            Ok((Some(outcome), active)) => {
                discard(staging).await;
                return Self::release_outcome(active.as_deref(), &app.pocketbase, outcome, &row);
            }
            Ok((None, _)) => {}
            Err(e) => {
                discard(staging).await;
                return Err(e.into());
            }
        }
        let target = app_dir.join("releases").join(&row.version);
        let (t, s) = (target.clone(), staging.clone());
        let releases_dir = app_dir.join("releases");
        let moved = tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            // A directory without a row is debris of a crashed publication.
            release::remove_tree(&t)?;
            std::fs::rename(&s, &t)?;
            release::seal_root(&t)?;
            std::fs::File::open(&releases_dir)?.sync_all()?;
            std::fs::File::open(&tmp)?.sync_all()
        })
        .await
        .map_err(|e| ApiError::internal("publish task", e))?;
        if let Err(e) = moved {
            discard(staging).await;
            discard(target).await;
            return Err(ApiError::internal("publishing the release", e));
        }
        let (idc, created_at, r) = (id.to_string(), app.created_at.clone(), row.clone());
        let inserted = self
            .db
            .run(move |c| db::insert_release(c, &idc, &created_at, app_key.as_deref(), &r))
            .await;
        match inserted {
            Ok(db::InsertRelease::Created(r)) => Ok((
                true,
                json!({"release": release_json(&r, false, &app.pocketbase), "created": true}),
            )),
            Ok(other) => {
                if matches!(
                    other,
                    db::InsertRelease::AppNotFound | db::InsertRelease::Key(_)
                ) {
                    discard(target).await;
                }
                Self::release_outcome(app.active_version.as_deref(), &app.pocketbase, other, &row)
            }
            // If commit failed ambiguously, keep the tree for the startup sweep to reconcile.
            Err(e) => Err(e.into()),
        }
    }

    fn release_outcome(
        active_version: Option<&str>,
        pinned: &str,
        outcome: db::InsertRelease,
        uploaded: &db::ReleaseRow,
    ) -> Result<(bool, Value), ApiError> {
        match outcome {
            db::InsertRelease::Created(r) => Ok((
                true,
                json!({"release": release_json(&r, false, pinned), "created": true}),
            )),
            db::InsertRelease::Existing(r) => {
                let active = active_version == Some(r.version.as_str());
                Ok((
                    false,
                    json!({"release": release_json(&r, active, pinned), "created": false}),
                ))
            }
            db::InsertRelease::Conflict(r) => Err(ApiError::new(
                StatusCode::CONFLICT,
                "version_conflict",
                "this version already exists with different content; upload it under a new version",
            )
            .details(json!({
                "version": r.version,
                "existing_hash": r.content_hash,
                "uploaded_hash": uploaded.content_hash,
            }))),
            db::InsertRelease::AppNotFound => Err(ApiError::app_not_found()),
            db::InsertRelease::Key(k) => Err(crate::api::key_error(k)),
        }
    }

    /// D143: one release as a tar.gz, built into an unlinked temporary file so a slow
    /// reader holds no lock and a deletion cannot cut the download short.
    pub async fn release_archive(
        self: &Arc<Self>,
        id: &str,
        version: &str,
    ) -> Result<(std::fs::File, u64), ApiError> {
        let app = self.app_row(id).await?;
        if crate::validate::release_version(version).is_err() {
            return Err(release_not_found(version));
        }
        let rt = self.runtime_for(&app.id, app.port);
        let _publishing = rt.releases.lock().await;
        let (idc, v) = (id.to_string(), version.to_string());
        let row = self
            .db
            .run(move |c| db::get_release(c, &idc, &v))
            .await?
            .ok_or_else(|| release_not_found(version))?;
        // Headroom for 512-byte tar headers on top of an incompressible tree.
        let _space = self.reserve_space(row.size_bytes.max(0) as u64 + (8 << 20))?;
        let app_dir =
            checked_dir(&self.app_dir(id)).map_err(|e| ApiError::internal("app dir", e))?;
        let dir = app_dir.join("releases").join(version);
        // The `staging-` prefix gets a crash's leftover removed at startup.
        let path = app_dir.join("tmp").join(format!(
            "staging-download-{}",
            crate::crypto::random_hex::<8>()
        ));
        tokio::task::spawn_blocking(move || -> std::io::Result<(std::fs::File, u64)> {
            use std::{io::Seek, os::unix::fs::OpenOptionsExt};
            let mut file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)?;
            std::fs::remove_file(&path)?;
            release::pack_tree(&dir, &mut file)?;
            let len = file.stream_position()?;
            file.rewind()?;
            Ok((file, len))
        })
        .await
        .map_err(|e| ApiError::internal("release download task", e))?
        .map_err(|e| ApiError::internal("release download", e.kind()))
    }

    /// Delete an inactive release: the row first, then the sealed tree (I10).
    pub async fn delete_release(
        self: &Arc<Self>,
        id: &str,
        version: &str,
        app_key: Option<String>,
    ) -> Result<(), ApiError> {
        let app = self.app_row(id).await?;
        if crate::validate::release_version(version).is_err() {
            return Err(release_not_found(version));
        }
        let rt = self.runtime_for(&app.id, app.port);
        let Ok(_op) = rt.op_lock.clone().try_lock_owned() else {
            return Err(self.busy(id).await);
        };
        let _publishing = rt.releases.lock().await;
        let (idc, v) = (id.to_string(), version.to_string());
        match self
            .db
            .run(move |c| db::delete_release(c, &idc, &v, app_key.as_deref()))
            .await?
        {
            db::DeleteRelease::Deleted => {}
            db::DeleteRelease::NotFound => return Err(release_not_found(version)),
            db::DeleteRelease::Active => {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    "release_active",
                    "the active release cannot be deleted; activate another version first",
                )
                .details(json!({ "version": version })));
            }
            db::DeleteRelease::AppNotFound => return Err(ApiError::app_not_found()),
            db::DeleteRelease::Key(k) => return Err(crate::api::key_error(k)),
        }
        let dir = self.app_dir(id).join("releases").join(version);
        // A failure here leaves a directory without a row, which startup removes.
        if let Err(e) = tokio::task::spawn_blocking(move || release::remove_tree(&dir))
            .await
            .expect("removal task")
        {
            eprintln!("app {id}: removing release {version}: {e}");
        }
        self.queue_storage(id, "release_delete");
        Ok(())
    }

    // ------------------------------------------------------------ activation

    pub async fn active_view(&self, id: &str) -> Result<Value, ApiError> {
        let idc = id.to_string();
        let (app, mode) = self
            .db
            .run(move |c| {
                Ok::<_, rusqlite::Error>((
                    db::get_app(c, &idc)?,
                    db::get_variable(c, &idc, "PLATFORM_MODE")?,
                ))
            })
            .await?;
        let app = app
            .filter(|a| a.lifecycle != "deleting")
            .ok_or_else(ApiError::app_not_found)?;
        let parse = |s: &Option<String>| {
            s.as_deref()
                .and_then(|t| serde_json::from_str::<Value>(t).ok())
                .map(|v| public_record(&v))
        };
        let intent = parse(&app.activation_intent);
        Ok(json!({
            "active_version": app.active_version,
            "in_progress": intent.is_some() || app.lifecycle == "maintenance",
            "intent": intent,
            "last": parse(&app.last_activation),
            "state": self.state_json(&app, mode.as_deref().unwrap_or("on-demand")),
        }))
    }

    /// `PUT /apps/{id}/active` (D13–D15). Bound the response without cancelling the operation.
    pub async fn activate(
        self: &Arc<Self>,
        id: String,
        version: String,
        app_key: Option<String>,
    ) -> Result<Value, ApiError> {
        let deadline = TokioInstant::now() + ACTIVATION_RESPONSE_TIMEOUT;
        let attempt_id = format!("a_{}", crate::crypto::random_hex::<8>());
        let timeout = activation_timeout(&attempt_id, &version);
        let p = self.clone();
        let task = tokio::spawn(async move {
            p.run_activation(&id, &version, app_key, &attempt_id, deadline)
                .await
        });
        timeout_at(deadline, task)
            .await
            .map_err(|_| timeout)?
            .map_err(|e| ApiError::internal("activation task", e))?
    }

    async fn run_activation(
        self: &Arc<Self>,
        id: &str,
        version: &str,
        app_key: Option<String>,
        attempt_id: &str,
        deadline: TokioInstant,
    ) -> Result<Value, ApiError> {
        let app = self.app_row(id).await?;
        let rt = self.runtime_for(&app.id, app.port);
        let Ok(_op) = rt.op_lock.clone().try_lock_owned() else {
            return Err(self.busy(id).await);
        };
        // Preflight (≤ 1 s, no state change).
        self.recheck_app_key(id, app_key.as_deref()).await?;
        let app = self.app_row(id).await?;
        if app.lifecycle == "maintenance" || app.activation_intent.is_some() {
            return Err(self.busy(id).await);
        }
        let (idc, v) = (id.to_string(), version.to_string());
        let (release_row, vars, mode) = self
            .db
            .run(move |c| {
                Ok::<_, rusqlite::Error>((
                    db::get_release(c, &idc, &v)?,
                    db::list_variables(c, &idc)?,
                    db::get_variable(c, &idc, "PLATFORM_MODE")?,
                ))
            })
            .await?;
        let Some(release_row) = release_row else {
            return Err(release_not_found(version));
        };
        let manifest: release::Manifest = serde_json::from_str(&release_row.manifest)
            .map_err(|e| ApiError::internal("stored manifest", e))?;
        if manifest.runtime.is_some() && !self.custom_allowed(&app.app_uuid) {
            return Err(ApiError::validation(
                "custom runtimes disabled for this app",
            ));
        }
        // The same D9 policy the upload and every start use: a stored release whose manifest
        // no longer matches the bundled runtime is reported before any state change.
        if let crate::lifecycle::Compatibility::Incompatible { required } =
            crate::lifecycle::runtime_compatibility(&manifest.pocketbase, &app.pocketbase)
        {
            return Err(archive_error(ArchiveError::Runtime {
                required,
                available: app.pocketbase.clone(),
            }));
        }
        let mode = mode
            .as_deref()
            .and_then(Mode::parse)
            .unwrap_or(Mode::OnDemand);
        let same = app.active_version.as_deref() == Some(version);
        // D129: where the app answers, so a deploy can be checked. A disabled app has no such place.
        let url = match crate::lifecycle::primary_public_url(&app.hostnames) {
            url if mode != Mode::Disabled && !url.is_empty() => Value::String(url),
            _ => Value::Null,
        };
        if same && app.health == "ok" {
            return Ok(json!({
                "outcome": "unchanged",
                "attempted_version": version,
                "active_version": app.active_version,
                "url": url,
                "state": self.state_of(id).await,
            }));
        }
        let set: HashSet<&str> = vars.iter().map(|v| v.name.as_str()).collect();
        let missing: Vec<&String> = manifest
            .required_variables
            .iter()
            .filter(|n| !set.contains(n.as_str()))
            .collect();
        if !missing.is_empty() {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "missing_variables",
                "set every required variable before activating this release",
            )
            .details(json!({ "missing": missing, "version": version })));
        }
        self.preflight_runtime(id, &app.pocketbase, Some(version))
            .await?;
        self.check_space(0)?;
        let mut mandatory = manifest.runtime.is_some();
        if let Some(prev) = app.active_version.as_deref() {
            let (aid, old) = (id.to_owned(), prev.to_owned());
            mandatory |= self
                .db
                .run(move |c| db::get_release(c, &aid, &old))
                .await?
                .is_some_and(|r| crate::custom::declared(&r.manifest));
            self.check_deploy_backup(id, prev, version, mandatory)
                .await?;
        }
        let mut slot = rt.worker.lock().await;
        let running = match slot.as_mut() {
            Some(w) => matches!(w.child.try_wait(), Ok(None)),
            None => false,
        };
        if !running && let Some(w) = slot.take() {
            drop(w); // exited on its own; frees its capacity slot
            rt.state.store(RT_STOPPED, Ordering::Release);
        }
        // Validation always starts a worker, so a slot under the host cap must exist.
        let reserved = if running {
            None
        } else {
            let slot_free = match self.capacity.try_acquire() {
                Some(g) => Some(g),
                None => self.evict_idle(&rt).await,
            };
            match slot_free {
                Some(g) => Some(g),
                None => {
                    return Err(ApiError::new(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "capacity",
                        "no worker slot is free to validate the release; try again later",
                    )
                    .state(self.state_of(id).await.unwrap_or(Value::Null)));
                }
            }
        };
        let previous = app.active_version.clone();
        let revert_to = previous.clone().filter(|p| p != version);
        let attempt = Attempt::new(
            attempt_id,
            "activation",
            version,
            previous.as_deref(),
            &app.lifecycle,
        );
        self.enter_maintenance(id, &attempt, Some(deadline)).await?;

        // An explicit operator action starts from a clean slate (D30).
        rt.cooldown.lock().expect("cooldown").clear();
        // Drain, stop, start the target.
        self.drain(&rt).await;
        let mut capacity = match (slot.take(), reserved) {
            (Some(w), _) => self.stop_worker(&rt, w, "activation").await,
            (None, Some(g)) => g,
            (None, None) => unreachable!("a running worker or a reserved slot"),
        };
        let keep = |m: Mode| m == Mode::AlwaysOn || (m == Mode::OnDemand && running);
        let mut errors = Vec::new();
        // D59/D83: a required deploy backup (host policy) of the pair that is about to be replaced,
        // under this same exclusive operation and after the worker stopped. An existing
        // deployed app only: a first deploy has no prior pair to capture. A failure aborts
        // before the target release runs, and the code-only revert below puts the previous
        // release back with its data untouched.
        let backup_failure = match previous.as_deref() {
            Some(prev) => self
                .pre_activation_backup(id, prev, version, mandatory)
                .await
                .err(),
            None => None,
        };
        let started = match backup_failure {
            Some(e) => Err((e, capacity)),
            None => {
                self.launch(
                    &rt,
                    id,
                    version,
                    capacity,
                    crate::lifecycle::StartReason::Activation,
                )
                .await
            }
        };
        match started {
            Ok(w) => {
                let w = self.keep_or_stop(&rt, w, keep(mode), "activation").await;
                let record = attempt.record("activated", Some("not_needed"), true, &[]);
                if let Err(e) = self
                    .finish(id, Some(version), Some("ok"), Some(&record))
                    .await
                {
                    if let Some(w) = w {
                        self.stop_worker(&rt, w, "activation").await;
                    }
                    return Err(e);
                }
                *slot = w;
                drop(slot);
                self.reload_routes().await?;
                self.queue_storage(id, "deploy");
                self.log_event(
                    id,
                    Event::Activated,
                    Level::Info,
                    format!("release {version} activated"),
                    json!({"version": version, "attempt_id": attempt_id}),
                );
                return Ok(json!({
                    "outcome": "activated",
                    "attempted_version": version,
                    "active_version": version,
                    "url": url,
                    "record": public_record(&record),
                    "state": self.state_of(id).await,
                }));
            }
            Err((e, g)) => {
                capacity = g;
                errors.push(e);
            }
        }
        if self.stopping.load(Ordering::Acquire) {
            // Shutdown, not a release failure: leave the intent for startup recovery.
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "app_unavailable",
                "the platform is stopping; the attempt is recorded as interrupted on the next start",
            ));
        }
        let data_changed = errors[0].spawned;
        let (outcome, recovery, active, health, worker) = match revert_to.as_deref() {
            Some(prev) => match self
                .launch(
                    &rt,
                    id,
                    prev,
                    capacity,
                    crate::lifecycle::StartReason::Rollback,
                )
                .await
            {
                Ok(w) => {
                    let w = self.keep_or_stop(&rt, w, keep(mode), "rollback").await;
                    ("reverted", "reverted", Some(prev), "ok", w)
                }
                Err((e, _)) => {
                    errors.push(e);
                    // D129: the mode stays. The cooldown bounds further starts.
                    self.note_start_failure(&rt);
                    (
                        "revert_failed",
                        "revert_failed",
                        Some(prev),
                        "start_failed",
                        None,
                    )
                }
            },
            // Retrying the active (unhealthy) version: there is nothing else to revert to.
            None if same => (
                "failed",
                "no_previous",
                previous.as_deref(),
                "start_failed",
                None,
            ),
            None => ("failed", "no_previous", None, app.health.as_str(), None),
        };
        let record = attempt.record(outcome, Some(recovery), data_changed, &errors);
        if let Err(e) = self.finish(id, active, Some(health), Some(&record)).await {
            if let Some(w) = worker {
                self.stop_worker(&rt, w, "activation").await;
            }
            return Err(e);
        }
        *slot = worker;
        drop(slot);
        self.reload_routes().await?;
        self.log_event(
            id,
            Event::ActivationFailed,
            Level::Error,
            format!("activation of {version} failed: {outcome}"),
            json!({"version": version, "outcome": outcome, "attempt_id": attempt_id, "stage": record["errors"][0]["stage"]}),
        );
        let state = self.state_of(id).await.unwrap_or(Value::Null);
        Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "activation_failed",
            match outcome {
                "reverted" => "the new release failed to start; the previous release was restarted (code only, data was not rolled back)",
                "revert_failed" => "the new release and the previous release both failed to start; the app keeps its mode and is not serving until a release starts",
                _ => "the release failed to start",
            },
        )
        .details(json!({
            "outcome": outcome,
            "attempted_version": version,
            "active_version": active,
            "recovery": recovery,
            "data_may_have_changed": data_changed,
            "errors": record["errors"],
            "record": public_record(&record),
        }))
        .state(state))
    }

    /// D11: after a committed variable change, restart a running worker once with the same
    /// release. Called with the operation lock held. `Ok` is the `restart.outcome`.
    pub async fn restart_for_variables(
        self: &Arc<Self>,
        id: &str,
        rt: &Arc<AppRuntime>,
    ) -> Result<&'static str, Vec<StartError>> {
        let mut slot = rt.worker.lock().await;
        let running = match slot.as_mut() {
            Some(w) => matches!(w.child.try_wait(), Ok(None)),
            None => false,
        };
        let app = match self.app_row(id).await {
            Ok(a) => a,
            Err(_) => return Ok("dormant"),
        };
        let (true, Some(version), "deployed") =
            (running, app.active_version.clone(), app.lifecycle.as_str())
        else {
            return Ok("dormant");
        };
        let attempt_id = format!("a_{}", crate::crypto::random_hex::<8>());
        let attempt = Attempt::new(
            &attempt_id,
            "restart",
            &version,
            Some(&version),
            &app.lifecycle,
        );
        rt.cooldown.lock().expect("cooldown").clear();
        if self.enter_maintenance(id, &attempt, None).await.is_err() {
            return Err(vec![StartError {
                version,
                stage: "start",
                message: "the app could not enter maintenance".into(),
                spawned: false,
            }]);
        }
        self.drain(rt).await;
        let capacity = self
            .stop_worker(rt, slot.take().expect("running worker"), "settings_restart")
            .await;
        let result = self
            .launch(
                rt,
                id,
                &version,
                capacity,
                crate::lifecycle::StartReason::SettingsRestart,
            )
            .await;
        let (health, worker, outcome) = match result {
            Ok(w) => ("ok", Some(w), Ok("restarted")),
            Err((e, _)) => ("start_failed", None, Err(vec![e])),
        };
        if let Err(e) = self.finish(id, Some(&version), Some(health), None).await {
            eprintln!("app {id}: persisting the restart outcome: {}", e.message);
            if let Some(w) = worker {
                self.stop_worker(rt, w, "settings_restart").await;
            }
            return Err(vec![StartError {
                version,
                stage: "start",
                message: "the restart outcome could not be saved".into(),
                spawned: true,
            }]);
        }
        *slot = worker;
        drop(slot);
        let _ = self.reload_routes().await;
        outcome
    }

    /// D30: a worker is stopped because the app became `disabled`: the setting is already
    /// committed; drain ordinary requests for ≤ 5 s inside `maintenance`, then stop it.
    /// Called with the operation lock held. `Ok(true)` when a worker was stopped.
    pub async fn stop_for_mode(
        self: &Arc<Self>,
        id: &str,
        rt: &Arc<AppRuntime>,
    ) -> Result<bool, ApiError> {
        let mut slot = rt.worker.lock().await;
        let running = match slot.as_mut() {
            Some(w) => matches!(w.child.try_wait(), Ok(None)),
            None => false,
        };
        let app = self.app_row(id).await?;
        let (true, Some(version), "deployed") =
            (running, app.active_version.clone(), app.lifecycle.as_str())
        else {
            // Nothing is running (or it exited): drop a dead handle and keep the slot honest.
            if !running {
                drop(slot.take());
                rt.state.store(RT_STOPPED, Ordering::Release);
            }
            return Ok(false);
        };
        let attempt = Attempt::new(
            &format!("a_{}", crate::crypto::random_hex::<8>()),
            "mode",
            &version,
            Some(&version),
            &app.lifecycle,
        );
        self.enter_maintenance(id, &attempt, None).await?;
        self.drain(rt).await;
        drop(
            self.stop_worker(rt, slot.take().expect("running worker"), "mode_disabled")
                .await,
        );
        self.finish(id, Some(&version), None, None).await?;
        drop(slot);
        self.reload_routes().await?;
        Ok(true)
    }

    /// `POST /apps/{id}/restart` (D30): drain, stop, start the active release again.
    /// `always-on` keeps the new worker; `on-demand` and `disabled` validate and stop it.
    pub async fn explicit_restart(self: &Arc<Self>, id: &str) -> Result<Value, ApiError> {
        let app = self.app_row(id).await?;
        let rt = self.runtime_for(&app.id, app.port);
        let Ok(_op) = rt.op_lock.clone().try_lock_owned() else {
            return Err(self.busy(id).await);
        };
        let app = self.app_row(id).await?;
        let (Some(version), "deployed") = (app.active_version.clone(), app.lifecycle.as_str())
        else {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "app_undeployed",
                "this app has no active release to restart",
            )
            .state(self.state_of(id).await.unwrap_or(Value::Null)));
        };
        let mode = self
            .db
            .run({
                let idc = id.to_string();
                move |c| db::get_variable(c, &idc, "PLATFORM_MODE")
            })
            .await?
            .and_then(|v| Mode::parse(&v))
            .unwrap_or(Mode::OnDemand);
        self.preflight_runtime(id, &app.pocketbase, Some(&version))
            .await?;
        let mut slot = rt.worker.lock().await;
        let running = match slot.as_mut() {
            Some(w) => matches!(w.child.try_wait(), Ok(None)),
            None => false,
        };
        if !running && let Some(w) = slot.take() {
            drop(w);
            rt.state.store(RT_STOPPED, Ordering::Release);
        }
        let reserved = if running {
            None
        } else {
            let free = match self.capacity.try_acquire() {
                Some(g) => Some(g),
                None => self.evict_idle(&rt).await,
            };
            match free {
                Some(g) => Some(g),
                None => {
                    return Err(ApiError::new(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "capacity",
                        "no worker slot is free to restart the app; try again later",
                    )
                    .state(self.state_of(id).await.unwrap_or(Value::Null)));
                }
            }
        };
        let attempt_id = format!("a_{}", crate::crypto::random_hex::<8>());
        let attempt = Attempt::new(&attempt_id, "restart", &version, Some(&version), "deployed");
        self.enter_maintenance(id, &attempt, None).await?;
        rt.cooldown.lock().expect("cooldown").clear();
        self.drain(&rt).await;
        let capacity = match (slot.take(), reserved) {
            (Some(w), _) => self.stop_worker(&rt, w, "restart").await,
            (None, Some(g)) => g,
            (None, None) => unreachable!("a running worker or a reserved slot"),
        };
        let result = self
            .launch(
                &rt,
                id,
                &version,
                capacity,
                crate::lifecycle::StartReason::Restart,
            )
            .await;
        let (health, worker, outcome) = match result {
            Ok(w) => {
                let keep = mode == Mode::AlwaysOn;
                let w = self.keep_or_stop(&rt, w, keep, "restart").await;
                ("ok", w, Ok(()))
            }
            Err((e, _)) => ("start_failed", None, Err(e)),
        };
        if let Err(e) = self.finish(id, Some(&version), Some(health), None).await {
            if let Some(w) = worker {
                self.stop_worker(&rt, w, "restart").await;
            }
            return Err(e);
        }
        *slot = worker;
        drop(slot);
        self.reload_routes().await?;
        let state = self.state_of(id).await.unwrap_or(Value::Null);
        match outcome {
            Ok(()) => {
                self.log_event(
                    id,
                    Event::Restarted,
                    Level::Info,
                    format!("release {version} restarted"),
                    json!({"version": version, "attempt_id": attempt_id, "reason": "restart"}),
                );
                Ok(state)
            }
            Err(e) => {
                self.note_start_failure(&rt);
                Err(ApiError::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "restart_failed",
                    "the active release did not start again; mode and code are unchanged",
                )
                .details(json!({
                    "errors": [{"version": e.version, "stage": e.stage, "message": e.message}],
                }))
                .state(state))
            }
        }
    }

    pub(crate) async fn enter_maintenance(
        &self,
        id: &str,
        attempt: &Attempt,
        deadline: Option<TokioInstant>,
    ) -> Result<(), ApiError> {
        self.persist_maintenance(id, attempt, deadline).await?;
        self.reload_routes().await
    }

    pub(crate) async fn persist_maintenance(
        &self,
        id: &str,
        attempt: &Attempt,
        deadline: Option<TokioInstant>,
    ) -> Result<(), ApiError> {
        let (idc, intent) = (id.to_string(), attempt.intent.to_string());
        let started = self
            .db
            .run(move |c| db::begin_operation(c, &idc, &intent, deadline))
            .await?;
        let Some(started) = started else {
            return Err(activation_timeout(
                attempt.intent["attempt_id"].as_str().expect("attempt ID"),
                attempt.intent["attempted_version"]
                    .as_str()
                    .expect("attempted version"),
            ));
        };
        if !started {
            return Err(self.busy(id).await);
        }
        Ok(())
    }

    pub(crate) async fn drain(&self, rt: &AppRuntime) {
        let _ = tokio::time::timeout(DRAIN, async {
            while rt.ordinary_inflight.load(Ordering::Acquire) > 0 {
                sleep(Duration::from_millis(25)).await;
            }
        })
        .await;
    }

    /// Stop a just-started validation worker under the caller's own reason
    /// (D55): the operation that started it is the initiator of this stop.
    async fn keep_or_stop(
        &self,
        rt: &AppRuntime,
        w: Worker,
        keep: bool,
        stop_reason: &'static str,
    ) -> Option<Worker> {
        if keep {
            Some(w)
        } else {
            drop(self.stop_worker(rt, w, stop_reason).await);
            None
        }
    }

    pub(crate) async fn finish(
        &self,
        id: &str,
        active: Option<&str>,
        health: Option<&str>,
        record: Option<&Value>,
    ) -> Result<(), ApiError> {
        if self.stopping.load(Ordering::Acquire) {
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "app_unavailable",
                "the platform is stopping; the attempt is recorded as interrupted on the next start",
            ));
        }
        let idc = id.to_string();
        let active = active.map(str::to_string);
        let health = health.map(str::to_string);
        let last = record.map(Value::to_string);
        self.db
            .run(move |c| {
                db::finish_operation(
                    c,
                    &idc,
                    &db::Finish {
                        active_version: active.as_deref(),
                        health: health.as_deref(),
                        last: last.as_deref(),
                    },
                )
            })
            .await?;
        Ok(())
    }

    // ------------------------------------------------------------ recovery

    /// State machine: at startup a persisted intent means the gateway died mid-operation. The
    /// worker died with it (parent-death signal); record `interrupted` and leave maintenance.
    /// Apps in `held` could not be put back yet and keep their intent (D130).
    pub async fn recover_operations(&self, held: Vec<String>) -> anyhow::Result<()> {
        let done = self
            .db
            .run(move |c| db::interrupt_operations(c, |id| !held.iter().any(|h| h == id)))
            .await?;
        for id in done {
            eprintln!(
                "app {id}: an operation was interrupted by a restart; recorded as interrupted"
            );
        }
        Ok(())
    }

    /// D130: an operation holds the app's lock from before its intent is written until after it
    /// is cleared. An intent under a free lock therefore belongs to an operation that ended
    /// without recording its outcome (a failed database write, a panic), and nothing else would
    /// ever clear it. Each such app is recovered on its own task, which owns the lock.
    pub async fn recover_stranded(self: &Arc<Self>) -> Vec<tokio::task::JoinHandle<()>> {
        let Ok(ids) = self.db.run(|c| db::apps_in_operation(c)).await else {
            return Vec::new();
        };
        let mut tasks = Vec::new();
        for id in ids {
            let Some(rt) = self.existing_runtime(&id) else {
                continue;
            };
            let Ok(op) = rt.op_lock.clone().try_lock_owned() else {
                continue;
            };
            let p = self.clone();
            tasks.push(tokio::spawn(async move {
                let _op = op;
                match p.recover_one(&id, &rt).await {
                    Ok(()) => rt.recovery_failures.store(0, Ordering::Release),
                    // Retried on every pass; said on the 1st, 2nd, 4th, 8th… failure.
                    Err(e) => {
                        let n = rt.recovery_failures.fetch_add(1, Ordering::AcqRel) + 1;
                        if n.is_power_of_two() {
                            eprintln!(
                                "app {id}: recovering an unfinished operation (attempt {n}): {e:#}"
                            );
                        }
                    }
                }
            }));
        }
        tasks
    }

    async fn recover_one(&self, id: &str, rt: &AppRuntime) -> anyhow::Result<()> {
        // The operation may have finished between the listing and the lock. A stopping gateway
        // leaves intents for the next start on purpose.
        let row = self
            .app_row(id)
            .await
            .map_err(|e| anyhow::anyhow!("{}", e.message))?;
        if self.stopping.load(Ordering::Acquire)
            || row.lifecycle == "deleting"
            || (row.activation_intent.is_none() && row.lifecycle != "maintenance")
        {
            return Ok(());
        }
        let restoring = self
            .db
            .run(|c| db::pending_restores(c))
            .await?
            .iter()
            .any(|(pending, _)| pending == id);
        let mut slot = rt.worker.lock().await;
        // A restore may have swapped the data under this worker; any other operation leaves a
        // running worker that still matches the recorded release.
        if restoring && let Some(w) = slot.take() {
            drop(self.stop_worker(rt, w, "restore").await);
        }
        if slot.is_none() {
            rt.state.store(RT_STOPPED, Ordering::Release);
        }
        if restoring {
            self.recover_restore(id).await?;
        }
        let idc = id.to_string();
        self.db
            .run(move |c| db::interrupt_operations(c, |i| i == idc))
            .await?;
        drop(slot);
        self.reload_routes()
            .await
            .map_err(|e| anyhow::anyhow!("{}", e.message))?;
        self.logs.lifecycle(
            id,
            Level::Warn,
            "an operation ended without recording its outcome; the app is back on its previous release".into(),
            json!({"operation": "recovery", "restore": restoring, "release": row.active_version}),
        );
        Ok(())
    }

    /// Remove staging directories and release directories that have no row (a crash
    /// between extraction and publication, or during release deletion).
    pub async fn sweep_release_debris(&self) -> anyhow::Result<()> {
        let (apps, rows) = self
            .db
            .run(|c| Ok::<_, rusqlite::Error>((db::list_apps(c)?, db::all_release_versions(c)?)))
            .await?;
        let rows: HashSet<(String, String)> = rows.into_iter().collect();
        crate::portability::sweep(self, &apps.iter().map(|a| a.id.as_str()).collect())?;
        for app in apps {
            let dir = self.app_dir(&app.id);
            if let Ok(entries) = std::fs::read_dir(dir.join("tmp")) {
                for e in entries.flatten() {
                    if e.file_name().to_string_lossy().starts_with("staging-") {
                        eprintln!("app {}: removing staging leftover", app.id);
                        // D91: debris that cannot go must not keep the host down.
                        if let Err(err) = release::remove_tree(&e.path()) {
                            eprintln!("app {}: staging leftover stays: {err}", app.id);
                        }
                    }
                }
            }
            if let Ok(entries) = std::fs::read_dir(dir.join("releases")) {
                for e in entries.flatten() {
                    let name = e.file_name().to_string_lossy().into_owned();
                    if !rows.contains(&(app.id.clone(), name.clone())) {
                        eprintln!(
                            "app {}: removing release directory {name:?} without a row",
                            app.id
                        );
                        if let Err(err) = release::remove_tree(&e.path()) {
                            eprintln!("app {}: release debris {name:?} stays: {err}", app.id);
                        }
                    }
                }
            }
        }
        Ok(())
    }
}
