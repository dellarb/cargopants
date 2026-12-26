//! D18/D80 import of an app archive (the same archive a backup writes). Keep long
//! copies off the async executor and finish publication even if the client disconnects.

pub(crate) mod archive;

use crate::{
    api::{SuperuserReq, create_error, ordinary_change, reserved_change},
    db,
    error::ApiError,
    lifecycle::provision_superuser,
    platform::{Mode, Platform, ProvisionError},
    release, validate,
};
use axum::{
    Json,
    extract::{Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use multer::{Constraints, Multipart, SizeLimit};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::HashSet,
    fs, io,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::io::AsyncWriteExt;
use zeroize::{Zeroize, Zeroizing};

const WORK_TIMEOUT: Duration = crate::backup::BACKUP_TIMEOUT;
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(600);
const OPTIONS_BYTES: u64 = 16 * 1024;
const HOST_STAGE_PREFIX: &str = ".portable-";
const SPACE_BLOCK: u64 = 4096;
static VALIDATION: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ImportOptions {
    data: Option<bool>,
    variables: Option<bool>,
    id: Option<String>,
    /// D51: custom FQDNs for the imported app, beside its generated name. The archived
    /// hostnames are never claimed implicitly.
    hostnames: Option<Vec<String>>,
    /// D80: destination security-policy overrides for the archived configuration.
    security: Option<Security>,
    /// Only for an archive without data, which starts with a fresh database.
    superuser: Option<SuperuserReq>,
}

/// D80: the app's security settings travel with its configuration. These are the explicit
/// destination overrides: each present value replaces the archived one, validated like the
/// setting itself.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Security {
    admin_ui: Option<String>,
    egress: Option<String>,
    lan_egress: Option<String>,
}

/// Turn an archive's `PLATFORM_*` settings (and any destination overrides) into validated
/// platform changes. Used by an import and by a restore.
pub(crate) fn config_changes(
    mut settings: std::collections::BTreeMap<String, String>,
    security: Option<&Security>,
) -> Result<Vec<db::VarChange>, ApiError> {
    // D51: a hostname is never carried; hostnames are the destination's own.
    settings.remove("PLATFORM_HOSTNAME");
    // D110: the managed-access choice travels with the app but is never a writable setting.
    let managed = settings.remove(db::MANAGED_ACCESS_VAR);
    if let Some(security) = security {
        for (name, value) in [
            ("PLATFORM_ADMIN_UI", &security.admin_ui),
            ("PLATFORM_EGRESS", &security.egress),
            ("PLATFORM_LAN_EGRESS", &security.lan_egress),
        ] {
            if let Some(value) = value {
                settings.insert(name.into(), value.clone());
            }
        }
    }
    let mut changes = settings
        .into_iter()
        .map(|(name, value)| reserved_change(&name, &json!({"value": value})))
        .collect::<Result<Vec<_>, _>>()?;
    if let Some(value) = managed {
        if !matches!(value.as_str(), "on" | "off") {
            return Err(invalid("the archived managed access setting is invalid"));
        }
        changes.push(db::VarChange {
            name: db::MANAGED_ACCESS_VAR.into(),
            op: db::VarOp::Set {
                plain_len: value.len(),
                value: Some(value),
                sealed: None,
                secret: false,
            },
        });
    }
    Ok(changes)
}

fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "archive_invalid", message)
}

fn integrity_failed() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "integrity_failed",
        "the archive files do not match the archive metadata",
    )
}

fn limit(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large", message)
}

fn io_error(error: io::Error) -> ApiError {
    if matches!(error.raw_os_error(), Some(libc::ENOSPC | libc::EDQUOT)) {
        return ApiError::new(
            StatusCode::INSUFFICIENT_STORAGE,
            "insufficient_storage",
            "the staging filesystem is out of space",
        );
    }
    ApiError::internal("portable archive I/O", error.kind())
}

struct Stage {
    path: PathBuf,
    owned: bool,
}

impl Stage {
    fn new(p: &Platform, parent: &Path, prefix: &str) -> Result<Self, ApiError> {
        let path = parent.join(format!("{prefix}{}", crate::crypto::random_hex::<8>()));
        p.check_space(SPACE_BLOCK)?;
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(io_error)?;
        Ok(Self { path, owned: true })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        if self.owned
            && let Err(e) = release::remove_tree(&self.path)
        {
            eprintln!("could not remove portability staging: {}", e.kind());
        }
    }
}

pub(crate) fn sweep(p: &Platform, ids: &HashSet<&str>) -> io::Result<()> {
    for entry in fs::read_dir(&p.paths.apps)? {
        let entry = entry?;
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if name.starts_with(HOST_STAGE_PREFIX)
            || (validate::app_id(name).is_ok()
                && !ids.contains(name)
                && entry.file_type()?.is_dir())
        {
            // D91: leftovers that cannot go must not keep the host down.
            if let Err(e) = release::remove_tree(&entry.path()) {
                eprintln!("startup sweep: {name} stays: {e}");
            }
        }
    }
    Ok(())
}

async fn validation_slot(
    deadline: Instant,
) -> Result<tokio::sync::SemaphorePermit<'static>, ApiError> {
    tokio::time::timeout_at(deadline.into(), VALIDATION.acquire())
        .await
        .map_err(|_| invalid("portable archive validation exceeded its 300 s deadline"))?
        .map_err(|_| ApiError::internal("archive validation", "validation admission is closed"))
}

fn media_error(message: &'static str) -> ApiError {
    ApiError::new(
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        "unsupported_media_type",
        message,
    )
}

fn multipart_error(e: multer::Error) -> ApiError {
    match e {
        multer::Error::FieldSizeExceeded { .. } | multer::Error::StreamSizeExceeded { .. } => {
            limit("the import upload exceeds its size limits")
        }
        _ => ApiError::bad_request("invalid or incomplete import multipart body"),
    }
}

/// Receive a body of exactly one `archive` part into `dest` (created new, 0600) and return
/// the client's file name for it. Used by the per-app backup import, which has no options.
pub(crate) async fn receive_archive(
    p: &Platform,
    req: Request,
    dest: &Path,
) -> Result<Option<String>, ApiError> {
    let content_type = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| media_error("send multipart/form-data with an archive part"))?;
    let boundary = multer::parse_boundary(content_type)
        .map_err(|_| media_error("send multipart/form-data with a boundary"))?;
    let max_upload = archive::ARCHIVE_BYTES + 64 * 1024;
    if let Some(len) = req
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
    {
        if len > max_upload {
            return Err(limit("the import upload exceeds its size limits"));
        }
        p.check_space(len)?;
    }
    let constraints = Constraints::new()
        .allowed_fields(vec!["archive"])
        .size_limit(
            SizeLimit::new()
                .whole_stream(max_upload)
                .for_field("archive", archive::ARCHIVE_BYTES),
        );
    let mut multipart =
        Multipart::with_constraints(req.into_body().into_data_stream(), boundary, constraints);
    tokio::time::timeout(UPLOAD_TIMEOUT, async {
        let mut name = None;
        let mut received = false;
        while let Some(mut field) = multipart.next_field().await.map_err(multipart_error)? {
            if field.name() != Some("archive") || received {
                return Err(ApiError::bad_request("send exactly one archive part"));
            }
            if field.content_type().map(|m| m.essence_str()) != Some("application/zip") {
                return Err(media_error("the archive part must be application/zip"));
            }
            name = field.file_name().map(str::to_string);
            p.check_space(SPACE_BLOCK)?;
            let out = fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(dest)
                .map_err(io_error)?;
            let mut out = tokio::fs::File::from_std(out);
            while let Some(chunk) = field.chunk().await.map_err(multipart_error)? {
                for bytes in chunk.chunks(64 * 1024) {
                    let _space =
                        p.reserve_space((bytes.len() as u64).next_multiple_of(SPACE_BLOCK))?;
                    out.write_all(bytes).await.map_err(io_error)?;
                    out.flush().await.map_err(io_error)?;
                }
            }
            out.flush().await.map_err(io_error)?;
            out.sync_all().await.map_err(io_error)?;
            p.check_space(0)?;
            received = true;
        }
        if !received {
            return Err(ApiError::bad_request("missing archive part"));
        }
        Ok(name)
    })
    .await
    .map_err(|_| ApiError::bad_request("the import upload was not received within 600 s"))?
}

/// D106: a recovered snapshot uses the identical validation and import transaction.
pub(crate) async fn import_snapshot(
    p: Arc<Platform>,
    source: &Path,
    options: ImportOptions,
) -> Result<Response, ApiError> {
    let stage = Stage::new(&p, &p.paths.apps, HOST_STAGE_PREFIX)?;
    let archive_path = stage.path().join("in.zip");
    fs::rename(source, &archive_path).map_err(io_error)?;
    let result = tokio::spawn(import_app(
        p,
        stage,
        archive_path,
        &archive::OWN,
        options,
        None,
    ))
    .await
    .map_err(|e| ApiError::internal("import task", e))??;
    Ok((StatusCode::CREATED, Json(result)).into_response())
}

pub(crate) async fn import(
    State(p): State<Arc<Platform>>,
    axum::Extension(caller): axum::Extension<crate::api::Caller>,
    req: Request,
) -> Result<Response, ApiError> {
    // D83: an app-set key imports with its create duty (checked before the body is read) and
    // then owns the new app; hostnames, security overrides and a superuser stay host-only.
    let creator = match &caller {
        crate::api::Caller::Apps { key_id, .. } => Some(key_id.clone()),
        _ => None,
    };
    let content_type = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| media_error("send multipart/form-data with archive and JSON parts"))?;
    let boundary = multer::parse_boundary(content_type)
        .map_err(|_| media_error("send multipart/form-data with a boundary"))?;
    let max_upload = archive::ARCHIVE_BYTES + OPTIONS_BYTES + 64 * 1024;
    if let Some(len) = req
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
    {
        if len > max_upload {
            return Err(limit("the import upload exceeds its size limits"));
        }
        p.check_space(len)?;
    }
    let stage = Stage::new(&p, &p.paths.apps, HOST_STAGE_PREFIX)?;
    let archive_path = stage.path().join("in.zip");
    let constraints = Constraints::new()
        .allowed_fields(vec!["archive", "options"])
        .size_limit(
            SizeLimit::new()
                .whole_stream(max_upload)
                .for_field("archive", archive::ARCHIVE_BYTES)
                .for_field("options", OPTIONS_BYTES),
        );
    let mut multipart =
        Multipart::with_constraints(req.into_body().into_data_stream(), boundary, constraints);
    let options = tokio::time::timeout(UPLOAD_TIMEOUT, async {
        let mut options = None;
        let mut received = false;
        while let Some(mut field) = multipart.next_field().await.map_err(multipart_error)? {
            let ct = field.content_type().map(|m| m.essence_str());
            match field.name() {
                Some("options") if options.is_none() => {
                    if ct != Some("application/json") {
                        return Err(media_error("the options part must be application/json"));
                    }
                    let mut bytes = Zeroizing::new(Vec::new());
                    while let Some(chunk) = field.chunk().await.map_err(multipart_error)? {
                        bytes.extend_from_slice(&chunk);
                    }
                    options = Some(
                        serde_json::from_slice::<ImportOptions>(&bytes)
                            .map_err(|_| ApiError::bad_request("invalid import options"))?,
                    );
                }
                Some("archive") if !received => {
                    if ct != Some("application/zip") {
                        return Err(media_error("the archive part must be application/zip"));
                    }
                    p.check_space(SPACE_BLOCK)?;
                    let out = fs::OpenOptions::new()
                        .create_new(true)
                        .write(true)
                        .mode(0o600)
                        .open(&archive_path)
                        .map_err(io_error)?;
                    let mut out = tokio::fs::File::from_std(out);
                    while let Some(chunk) = field.chunk().await.map_err(multipart_error)? {
                        for bytes in chunk.chunks(64 * 1024) {
                            let _space = p.reserve_space(
                                (bytes.len() as u64).next_multiple_of(SPACE_BLOCK),
                            )?;
                            out.write_all(bytes).await.map_err(io_error)?;
                            out.flush().await.map_err(io_error)?;
                        }
                    }
                    out.flush().await.map_err(io_error)?;
                    p.check_space(0)?;
                    received = true;
                }
                _ => {
                    return Err(ApiError::bad_request(
                        "send exactly one archive part and one options part",
                    ));
                }
            }
        }
        if !received {
            return Err(ApiError::bad_request("missing archive part"));
        }
        options.ok_or_else(|| ApiError::bad_request("missing options part"))
    })
    .await
    .map_err(|_| ApiError::bad_request("the import upload was not received within 600 s"))??;
    if creator.is_some()
        && (options.hostnames.is_some()
            || options.security.is_some()
            || options.superuser.is_some())
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "forbidden_scope",
            "an app-creating key cannot set hostnames, security overrides or a superuser; those are host-only",
        ));
    }
    if let Some(key) = creator.clone() {
        p.db.run(move |c| Ok::<_, ApiError>(db::check_app_slot(c, &key)))
            .await?
            .map_err(crate::api::slot_error)?;
    }
    let result = tokio::spawn(import_app(
        p,
        stage,
        archive_path,
        &archive::UPLOADED,
        options,
        creator,
    ))
    .await
    .map_err(|e| ApiError::internal("import task", e))??;
    Ok((StatusCode::CREATED, Json(result)).into_response())
}

struct Imported {
    id: String,
    hostnames: Vec<String>,
    mode: String,
    storage_allowance: Option<u64>,
    changes: Vec<db::VarChange>,
    release: db::ReleaseRow,
    identity: Option<db::StoredIdentity>,
    data: bool,
    /// D110: the managed-access choice recorded in the archive (unset is on).
    archived_managed: bool,
    /// D142: an app-set key's import, which takes the host's defaults like creation.
    host_policy: bool,
    /// D84: the archive's runtime; the imported app is pinned to exactly this version.
    pocketbase: String,
}

/// Turn an archive's variables into validated platform changes for `id`: names are checked,
/// reserved and launcher-controlled names refused, and the total bounded. Used by an import
/// and by a restore with the variables part.
pub(crate) fn archive_changes(
    p: &Platform,
    id: &str,
    variables: Vec<archive::ArchivedVariable>,
) -> Result<Vec<db::VarChange>, ApiError> {
    let mut changes = Vec::new();
    let mut names = HashSet::new();
    let mut total = 0;
    for mut var in variables {
        validate::variable_name(&var.name).map_err(ApiError::validation)?;
        if !names.insert(var.name.clone())
            || validate::is_reserved_prefix(&var.name)
            || validate::is_launcher_controlled(&var.name)
        {
            return Err(invalid(
                "duplicate or reserved name in the archive's variables",
            ));
        }
        total += var.value.len();
        if total > validate::MAX_APP_VARIABLE_BYTES {
            return Err(ApiError::validation(
                "the archived variables exceed 256 KiB in total",
            ));
        }
        changes.push(ordinary_change(
            p,
            id,
            &var.name,
            std::mem::take(&mut var.value),
            var.secret,
        )?);
    }
    Ok(changes)
}

fn import_settings(
    p: &Platform,
    options: &ImportOptions,
    unpacked: archive::Unpacked,
    host_policy: bool,
) -> Result<Imported, ApiError> {
    let archive::Unpacked {
        metadata,
        release,
        variables,
        identity,
    } = unpacked;
    validate::app_id(&metadata.app_id).map_err(ApiError::validation)?;
    let id = options.id.clone().unwrap_or(metadata.app_id);
    validate::app_id(&id).map_err(ApiError::validation)?;
    let mut settings = metadata.platform_settings;
    let hostnames = crate::api::custom_hostnames(options.hostnames.as_deref().unwrap_or_default())?;
    let mode = settings
        .remove("PLATFORM_MODE")
        .filter(|m| Mode::parse(m).is_some())
        .ok_or_else(|| invalid("the archived app mode is missing or invalid"))?;
    let archived_managed = settings
        .get(db::MANAGED_ACCESS_VAR)
        .is_none_or(|v| v != "off");
    // D142: mode is the one archived setting an app-set key may also choose at creation.
    // Everything else is host-only, settings added later included, so none of it is read.
    if host_policy {
        settings.clear();
    }
    let storage_allowance = settings
        .get("PLATFORM_STORAGE_ALLOWANCE")
        .and_then(|v| v.parse().ok());
    let mut changes = config_changes(settings, options.security.as_ref())?;
    changes.extend(archive_changes(p, &id, variables)?);
    // The identity is resealed under the new app's ID with this host's key.
    let identity = identity
        .map(|bytes| crate::delegated::reseal_identity(p, &id, &bytes))
        .transpose()?;
    Ok(Imported {
        id,
        hostnames,
        mode,
        storage_allowance,
        changes,
        release,
        identity,
        data: metadata.data,
        archived_managed,
        host_policy,
        pocketbase: metadata.pocketbase,
    })
}

async fn import_app(
    p: Arc<Platform>,
    stage: Stage,
    archive_path: PathBuf,
    bounds: &'static archive::Bounds,
    options: ImportOptions,
    creator: Option<String>,
) -> Result<serde_json::Value, ApiError> {
    let app = Stage::new(&p, stage.path(), "app-")?;
    let deadline = Instant::now() + WORK_TIMEOUT;
    let permit = validation_slot(deadline).await?;
    let host_policy = creator.is_some();
    let (app, stage, options, imported) = tokio::task::spawn_blocking({
        let p = p.clone();
        move || {
            let unpacked = archive::unpack(
                &p,
                &archive_path,
                bounds,
                app.path(),
                options.data,
                options.variables,
                deadline,
            )?;
            if unpacked.metadata.data {
                archive::check_data_db(
                    &p,
                    &app.path().join(archive::NATIVE_DATA),
                    Some(crate::isolation::SCRATCH_ID),
                )?;
            }
            let imported = import_settings(&p, &options, unpacked, host_policy)?;
            drop(permit);
            archive::check_deadline(deadline)?;
            fs::remove_file(archive_path).map_err(io_error)?;
            Ok::<_, ApiError>((app, stage, options, imported))
        }
    })
    .await
    .map_err(|e| ApiError::internal("import validation task", e))??;
    let Imported {
        id,
        hostnames,
        mode,
        storage_allowance,
        changes,
        release,
        identity,
        data,
        archived_managed,
        host_policy,
        pocketbase,
    } = imported;
    // D142: the host's current defaults, exactly as for a newly created app.
    let (managed_access, storage_allowance) = if host_policy {
        let defaults =
            p.db.run(|c| Ok::<_, ApiError>(db::host_settings(c)?.application_defaults))
                .await?;
        (
            defaults.managed_access,
            defaults.storage_allowance.parse().ok(),
        )
    } else {
        (archived_managed, storage_allowance)
    };
    if crate::custom::declared(&release.manifest) && (creator.is_some() || !data) {
        return Err(ApiError::validation(
            "custom imports require host authority and archived data",
        ));
    }
    check_allowance(app.path(), storage_allowance)?;
    p.check_space(64 * 1024)?;
    // D137: an import whose runtime cannot be had publishes nothing.
    if !crate::custom::declared(&release.manifest) {
        p.preflight_runtime(&id, &pocketbase, None).await?;
    }
    if let Some(su) = &options.superuser {
        if data {
            return Err(ApiError::validation(
                "an archive with data keeps its own PocketBase accounts; import it without a superuser, or without its data",
            ));
        }
        validate::email(&su.email)
            .and_then(|_| validate::superuser_password(&su.password))
            .map_err(|m| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "superuser_invalid", m))?;
    }
    // D49: the imported app's own identity, reserved before its data is handed to it.
    let uid = crate::api::reserve_new_app_uid(&p, &id, &hostnames).await?;
    // D80: an archive with data already holds every account, the managed identity's included,
    // and the identity row travels with it: nothing is provisioned. Only an archive without
    // data starts a fresh PocketBase, and gets a fresh superuser and managed identity.
    let fresh = if data {
        None
    } else {
        if let Some(su) = &options.superuser {
            let credentials = Some((su.email.as_str(), su.password.as_str()));
            if let Err(e) =
                provision_superuser(&p, &id, uid, &pocketbase, app.path(), credentials, true).await
            {
                return Err(match e {
                    ProvisionError::Exists => ApiError::new(
                        StatusCode::CONFLICT,
                        "superuser_exists",
                        "the native superuser email already exists",
                    ),
                    ProvisionError::Rejected(m) => {
                        ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "superuser_invalid", m)
                    }
                    ProvisionError::Failed(_) => {
                        invalid("PocketBase could not open and verify the staged data")
                    }
                    ProvisionError::Storage(e) => e,
                    ProvisionError::Required | ProvisionError::Drift => {
                        invalid("could not create the requested superuser")
                    }
                });
            }
        }
        // D110: an archive taken from an app with managed access off stays off.
        if managed_access {
            Some(
                crate::delegated::provision_new_identity(&p, &id, uid, &pocketbase, app.path())
                    .await?,
            )
        } else {
            None
        }
    };
    if let Some(mut su) = options.superuser {
        su.password.zeroize();
    }
    archive::check_deadline(deadline)?;
    check_allowance(app.path(), storage_allowance)?;
    // Reserve room for SQLite rows and their journal as well as the staged files.
    let row_bytes = changes
        .iter()
        .map(|change| {
            let db::VarOp::Set { plain_len, .. } = &change.op else {
                return 0;
            };
            (plain_len + change.name.len() + 128) as u64
        })
        .sum::<u64>()
        + release.manifest.len() as u64
        + release.notes.as_ref().map_or(0, |n| n.len() as u64);
    let commit_headroom = 64 * 1024 + 3 * row_bytes;
    let _serial = p.create_lock.lock().await;
    let logged_mode = mode.clone();
    let idc = id.clone();
    p.db.run({
        let p = p.clone();
        move |c| -> Result<(), ApiError> {
            let _space = p.reserve_space(commit_headroom)?;
            let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            db::insert_app_rows(
                &tx,
                &idc,
                &hostnames,
                &mode,
                &p.cfg.management_host,
                db::AppInsertOptions {
                    uid,
                    pocketbase: &pocketbase,
                    apply_host_defaults: host_policy,
                },
            )
            .map_err(create_error)?;
            if let Some(key) = &creator {
                db::grant_created_app(&tx, key, &idc).map_err(crate::api::slot_error)?;
            }
            if let Some(sealed) = &fresh {
                crate::delegated::insert_new_identity(&tx, &idc, sealed)?;
            }
            if let Some(identity) = &identity {
                crate::delegated::insert_stored_identity(&tx, &idc, identity)?;
            }
            db::apply_variables_in(&tx, &idc, &changes).map_err(|e| match e {
                db::PatchError::Db(e) => ApiError::from(e),
                _ => invalid("invalid imported app settings"),
            })?;
            db::insert_release_row(&tx, &idc, &release)?;
            if host_policy {
                db::set_managed_access(&tx, &idc, managed_access)?;
                // D142: an account that came with the data follows the host's choice too.
                if data && managed_access != archived_managed {
                    crate::delegated::queue_access_change(&tx, &idc, managed_access)?;
                }
            }
            archive::check_deadline(deadline)?;
            p.check_physical_space(commit_headroom)?;
            archive::sync_dir(app.path())?;
            let new_path = p.app_dir(&idc);
            if new_path.symlink_metadata().is_ok() {
                return Err(ApiError::internal(
                    "import publication",
                    "unexpected app directory",
                ));
            }
            fs::rename(app.path(), &new_path).map_err(io_error)?;
            let mut published = Stage {
                path: new_path,
                owned: true,
            };
            // D49: the published tree gets the per-app ownership layout.
            if p.isolation.identities {
                crate::isolation::prepare_app_tree(&published.path, uid).map_err(io_error)?;
            }
            archive::sync_dir(&p.paths.apps)?;
            archive::sync_dir(stage.path())?;
            tx.commit()?;
            published.owned = false;
            Ok(())
        }
    })
    .await?;
    p.reload_routes().await?;
    p.queue_storage(&id, "import");
    let body = p
        .load_app_json(&id)
        .await?
        .ok_or_else(|| ApiError::internal("import", "the committed app is missing"))?;
    p.hostlog.event(
        crate::hostlog::APP_CREATED,
        crate::logs::Level::Info,
        format!("{id}: app created from an archive"),
        json!({"app_id": id, "mode": logged_mode, "imported": true}),
    );
    Ok(body)
}

fn check_allowance(app: &Path, allowance: Option<u64>) -> Result<(), ApiError> {
    if let Some(allowance) = allowance {
        let size = archive::staged_size(app)?;
        if size > allowance {
            return Err(ApiError::new(
                StatusCode::INSUFFICIENT_STORAGE,
                "storage_allowance_exceeded",
                "the imported app exceeds its storage allowance",
            )
            .details(
                json!({"current_bytes": 0, "needed_bytes": size, "allowance_bytes": allowance}),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn archived_managed_access(changes: &[db::VarChange]) -> bool {
        !changes.iter().any(|c| {
            c.name == db::MANAGED_ACCESS_VAR
                && matches!(&c.op, db::VarOp::Set { value: Some(v), .. } if v == "off")
        })
    }

    #[test]
    fn an_archived_managed_access_choice_is_carried_and_never_a_writable_setting() {
        let settings = |v: &str| {
            std::collections::BTreeMap::from([
                ("PLATFORM_MODE".to_string(), "on-demand".to_string()),
                (db::MANAGED_ACCESS_VAR.to_string(), v.to_string()),
            ])
        };
        let off = config_changes(settings("off"), None).unwrap();
        assert!(!archived_managed_access(&off));
        let on = config_changes(settings("on"), None).unwrap();
        assert!(archived_managed_access(&on));
        // An archive that never recorded a choice is on, as every older app is.
        let unset = config_changes(
            std::collections::BTreeMap::from([(
                "PLATFORM_MODE".to_string(),
                "on-demand".to_string(),
            )]),
            None,
        )
        .unwrap();
        assert!(archived_managed_access(&unset));
        assert!(config_changes(settings("maybe"), None).is_err());
        // The variables API goes through `reserved_change`, which still refuses the name.
        assert!(reserved_change(db::MANAGED_ACCESS_VAR, &json!({"value": "off"})).is_err());
    }
}
