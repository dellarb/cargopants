//! D17/D18 portable app archives. Keep long copies off the async executor and
//! finish lifecycle restoration or publication even if the client disconnects.

pub(crate) mod archive;

use crate::{
    activation::{Attempt, random_hex},
    api::{JsonBody, SuperuserReq, create_error, ordinary_change, reserved_change},
    crypto, db,
    error::ApiError,
    lifecycle::provision_superuser,
    platform::{Mode, POCKETBASE_VERSION, Platform, ProvisionError},
    release, validate,
};
use age::secrecy::SecretString;
use axum::{
    Json,
    body::Body,
    extract::{Path as AppPath, Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use multer::{Constraints, Multipart, SizeLimit};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use zeroize::{Zeroize, Zeroizing};

const WORK_TIMEOUT: Duration = Duration::from_secs(300);
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(600);
const OPTIONS_BYTES: u64 = 16 * 1024;
const HOST_STAGE_PREFIX: &str = ".portable-";
const SPACE_BLOCK: u64 = 4096;
const SCRYPT_WORK: u8 = 17;
static VALIDATION: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExportOptions {
    passphrase: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportOptions {
    id: Option<String>,
    /// D51: custom FQDNs for the imported app, beside its generated name. The exported
    /// hostnames are never claimed implicitly.
    hostnames: Option<Vec<String>>,
    passphrase: Option<String>,
    superuser: Option<SuperuserReq>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Variable {
    name: String,
    value: String,
    secret: bool,
}

impl Drop for Variable {
    fn drop(&mut self) {
        self.value.zeroize();
    }
}

fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "archive_invalid", message)
}

fn integrity_failed() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "integrity_failed",
        "the archive files do not match the export metadata",
    )
}

fn passphrase_invalid() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "passphrase_invalid",
        "provide the archive passphrase (16 to 1024 UTF-8 bytes)",
    )
}

fn passphrase(mut value: String) -> Result<SecretString, ApiError> {
    if !(16..=1024).contains(&value.len()) {
        value.zeroize();
        return Err(passphrase_invalid());
    }
    Ok(value.into())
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
        let path = parent.join(format!("{prefix}{}", random_hex()));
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
            release::remove_tree(&entry.path())?;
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

fn encrypt(vars: &[Variable], password: SecretString) -> Result<Vec<u8>, ApiError> {
    let mut recipient = age::scrypt::Recipient::new(password);
    recipient.set_work_factor(SCRYPT_WORK);
    let encryptor =
        age::Encryptor::with_recipients(std::iter::once(&recipient as &dyn age::Recipient))
            .map_err(|_| ApiError::internal("age", "could not initialise encryption"))?;
    let mut writer = encryptor.wrap_output(Vec::new()).map_err(io_error)?;
    let plaintext = Zeroizing::new(
        serde_json::to_vec(vars)
            .map_err(|_| ApiError::internal("age", "could not encode the variables"))?,
    );
    writer.write_all(&plaintext).map_err(io_error)?;
    let encrypted = writer.finish().map_err(io_error)?;
    if encrypted.len() as u64 > archive::VARIABLE_BYTES {
        return Err(limit("the encoded variables exceed 4 MiB"));
    }
    Ok(encrypted)
}

fn decrypt(bytes: &[u8], password: SecretString) -> Result<Vec<Variable>, ApiError> {
    let mut identity = age::scrypt::Identity::new(password);
    identity.set_max_work_factor(SCRYPT_WORK + 1);
    let decryptor = age::Decryptor::new_buffered(bytes).map_err(|_| passphrase_invalid())?;
    if !decryptor.is_scrypt() {
        return Err(passphrase_invalid());
    }
    let mut plaintext = Zeroizing::new(Vec::new());
    decryptor
        .decrypt(std::iter::once(&identity as &dyn age::Identity))
        .map_err(|_| passphrase_invalid())?
        .take(archive::VARIABLE_BYTES + 1)
        .read_to_end(&mut plaintext)
        .map_err(|_| passphrase_invalid())?;
    if plaintext.len() as u64 > archive::VARIABLE_BYTES {
        return Err(limit("the decoded variables exceed 4 MiB"));
    }
    serde_json::from_slice(&plaintext).map_err(|_| invalid("invalid encrypted variable payload"))
}

pub(crate) async fn export(
    State(p): State<Arc<Platform>>,
    AppPath(id): AppPath<String>,
    JsonBody(options): JsonBody<ExportOptions>,
) -> Result<Response, ApiError> {
    let password = passphrase(options.passphrase)?;
    let (file, len) = tokio::spawn(export_app(p, id, password))
        .await
        .map_err(|e| ApiError::internal("export task", e))??;
    // The file is opened before its staging directory is removed. Its last
    // handle closes on completion or disconnect.
    let body = Body::from_stream(futures_util::stream::try_unfold(
        (tokio::fs::File::from_std(file), len),
        |(mut file, remaining)| async move {
            if remaining == 0 {
                return Ok::<_, io::Error>(None);
            }
            let mut chunk = vec![0; remaining.min(64 * 1024) as usize];
            file.read_exact(&mut chunk).await?;
            let left = remaining - chunk.len() as u64;
            Ok(Some((axum::body::Bytes::from(chunk), (file, left))))
        },
    ));
    Ok((
        [
            (header::CONTENT_TYPE, "application/zip".to_owned()),
            (header::CONTENT_LENGTH, len.to_string()),
            (header::CACHE_CONTROL, "no-store".to_owned()),
        ],
        body,
    )
        .into_response())
}

async fn export_app(
    p: Arc<Platform>,
    id: String,
    password: SecretString,
) -> Result<(fs::File, u64), ApiError> {
    let app = p.app_row(&id).await?;
    let rt = p.runtime_for(&id, app.port);
    let Ok(op) = rt.op_lock.clone().try_lock_owned() else {
        return Err(p.busy(&id).await);
    };
    let created_at = app.created_at;
    let (app, release, rows) =
        p.db.run({
            let id = id.clone();
            move |c| -> rusqlite::Result<_> {
                let app = db::get_app(c, &id)?.filter(|app| app.created_at == created_at);
                let release = match app.as_ref().and_then(|a| a.active_version.as_deref()) {
                    Some(version) => db::get_release(c, &id, version)?,
                    None => None,
                };
                Ok((app, release, db::list_variables(c, &id)?))
            }
        })
        .await?;
    let app = app
        .filter(|a| a.lifecycle != "deleting")
        .ok_or_else(ApiError::app_not_found)?;
    if app.lifecycle == "maintenance" {
        return Err(p.busy(&id).await);
    }
    let Some(release) = release else {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "app_undeployed",
            "activate a release before exporting the app",
        ));
    };
    let version = release.version;
    let mut settings = BTreeMap::new();
    let mut variables = Vec::new();
    for row in rows {
        if validate::is_reserved_prefix(&row.name) {
            let value = row
                .value
                .ok_or_else(|| ApiError::internal("export", "missing platform setting"))?;
            settings.insert(row.name, value);
        } else {
            let value = match (row.secret, row.value, row.sealed) {
                (false, Some(value), _) => value,
                (true, _, Some(sealed)) => {
                    let bytes = p
                        .crypto
                        .open(&sealed, &crypto::aad(&id, &row.name))
                        .map_err(|_| {
                            ApiError::internal("export", "cannot decrypt stored variable")
                        })?;
                    String::from_utf8(bytes)
                        .map_err(|_| ApiError::internal("export", "invalid stored variable"))?
                }
                _ => return Err(ApiError::internal("export", "missing variable value")),
            };
            variables.push(Variable {
                name: row.name,
                value,
                secret: row.secret,
            });
        }
    }
    // D51: the archive format keeps its hostname field (an older gateway can still import
    // it) but only as the primary name at export time; an import never claims it.
    let template = app.hostname.clone();
    settings.insert("PLATFORM_HOSTNAME".into(), template.clone());
    let mode = settings
        .get("PLATFORM_MODE")
        .and_then(|mode| Mode::parse(mode.as_str()))
        .ok_or_else(|| ApiError::internal("export", "invalid stored mode"))?;
    let metadata = archive::Metadata {
        format_version: 1,
        app_id: id.clone(),
        hostname_template: template,
        platform_settings: settings,
        manifest: release::parse_manifest(release.manifest.as_bytes(), POCKETBASE_VERSION)
            .map_err(crate::activation::archive_error)?,
        pocketbase: POCKETBASE_VERSION.into(),
        files: BTreeMap::new(),
        // D58: carried in `export.json` so a restore keeps the active release's note; an
        // archive without the field imports with no note.
        release_notes: release.notes.clone(),
    };
    let app_uid = app
        .uid
        .filter(|u| crate::isolation::is_app_id(*u))
        .ok_or_else(|| ApiError::internal("export", "the app has no isolation identity"))?;
    let app_dir = p.app_dir(&id);
    let data = app_dir.join(archive::NATIVE_DATA);
    let release_dir = p
        .release_path(&id, &version)
        .map_err(|_| ApiError::internal("export", "cannot locate the active release"))?;
    let needed = tokio::task::spawn_blocking({
        let data = data.clone();
        let release_dir = release_dir.clone();
        move || archive::snapshot_size(&data, &release_dir, Instant::now() + WORK_TIMEOUT)
    })
    .await
    .map_err(|e| ApiError::internal("snapshot inventory", e))??;
    p.check_space(needed + SPACE_BLOCK)?;
    let stage = Stage::new(&p, &app_dir.join("tmp"), "staging-export-")?;
    let mut slot = rt.worker.lock().await;
    let attempt = Attempt::new(
        &format!("a_{}", random_hex()),
        "export",
        &version,
        Some(&version),
        &app.lifecycle,
    );
    p.persist_maintenance(&id, &attempt, None).await?;
    let (snapshot, capacity) = match p.reload_routes().await {
        Ok(()) => {
            p.drain(&rt).await;
            let capacity = if let Some(mut worker) = slot.take() {
                let running = matches!(worker.child.try_wait(), Ok(None));
                let capacity = p.stop_worker(&rt, worker, "export").await;
                running.then_some(capacity)
            } else {
                None
            };
            let deadline = Instant::now() + WORK_TIMEOUT;
            let copied = async {
                let stage = tokio::task::spawn_blocking({
                    let p = p.clone();
                    move || {
                        archive::snapshot(&p, &stage, &data, &release_dir, deadline)?;
                        Ok::<_, ApiError>(stage)
                    }
                })
                .await
                .map_err(|e| ApiError::internal("export copy", e))??;
                crate::delegated::sanitize_snapshot(&p, &id, app_uid, stage.path()).await?;
                // The app may be removed once the operation lock is released.
                let mut stage = stage;
                let detached = p
                    .paths
                    .apps
                    .join(format!("{HOST_STAGE_PREFIX}export-{}", random_hex()));
                fs::rename(stage.path(), &detached).map_err(io_error)?;
                stage.path = detached;
                Ok::<_, ApiError>(stage)
            }
            .await;
            (copied, capacity)
        }
        Err(error) => (Err(error), None),
    };

    let mut restarted = Ok(());
    if let Some(capacity) = capacity
        && mode != Mode::Disabled
    {
        match p
            .launch(
                &rt,
                &id,
                &version,
                capacity,
                crate::lifecycle::StartReason::ExportRestore,
            )
            .await
        {
            Ok(worker) => *slot = Some(worker),
            Err((_error, _capacity)) => {
                p.note_start_failure(&rt);
                restarted = Err(ApiError::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "restart_failed",
                    "the app did not restart after the export copy",
                ));
            }
        }
    }
    p.finish(
        &id,
        Some(&version),
        restarted.is_err().then_some("start_failed"),
        None,
        None,
    )
    .await?;
    drop(slot);
    p.reload_routes().await?;
    if let Err(error) = restarted {
        return Err(error.state(p.state_of(&id).await.unwrap_or_default()));
    }
    let stage = snapshot?;
    drop(op);
    let deadline = Instant::now() + WORK_TIMEOUT;
    let permit = validation_slot(deadline).await?;
    tokio::task::spawn_blocking(move || {
        let encrypted = encrypt(&variables, password)?;
        drop(permit);
        drop(variables);
        archive::build_zip(&p, &stage, metadata, &encrypted, deadline)
    })
    .await
    .map_err(|e| ApiError::internal("export ZIP task", e))?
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

pub(crate) async fn import(
    State(p): State<Arc<Platform>>,
    req: Request,
) -> Result<Response, ApiError> {
    let content_type = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| media_error("send multipart/form-data with ZIP and JSON parts"))?;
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
    let result = tokio::spawn(import_app(p, stage, archive_path, options))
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
}

fn import_settings(
    p: &Platform,
    options: &ImportOptions,
    unpacked: archive::Unpacked,
    password: SecretString,
) -> Result<Imported, ApiError> {
    let archive::Unpacked {
        metadata,
        release,
        encrypted,
    } = unpacked;
    validate::app_id(&metadata.app_id).map_err(ApiError::validation)?;
    let id = options.id.clone().unwrap_or(metadata.app_id);
    validate::app_id(&id).map_err(ApiError::validation)?;
    let mut settings = metadata.platform_settings;
    if settings.remove("PLATFORM_HOSTNAME").as_deref() != Some(&metadata.hostname_template) {
        return Err(invalid(
            "the archived hostname does not match its platform setting",
        ));
    }
    let hostnames = crate::api::custom_hostnames(options.hostnames.as_deref().unwrap_or_default())?;
    let mode = settings
        .remove("PLATFORM_MODE")
        .filter(|m| Mode::parse(m).is_some())
        .ok_or_else(|| invalid("the exported app mode is missing or invalid"))?;
    let storage_allowance = settings
        .get("PLATFORM_STORAGE_ALLOWANCE")
        .and_then(|v| v.parse().ok());
    let mut changes = Vec::new();
    for (name, value) in settings {
        // Validate the source setting and replace safety settings below.
        let change = reserved_change(&name, &json!({"value": value}))?;
        // D18/D66: safety settings are never restored from an archive.
        if !matches!(
            name.as_str(),
            "PLATFORM_ADMIN_UI" | "PLATFORM_EGRESS" | "PLATFORM_LAN_EGRESS"
        ) {
            changes.push(change);
        }
    }
    for name in [
        "PLATFORM_ADMIN_UI",
        "PLATFORM_EGRESS",
        "PLATFORM_LAN_EGRESS",
    ] {
        changes.push(reserved_change(name, &serde_json::Value::Null)?);
    }
    let mut names = HashSet::new();
    let mut total = 0;
    for mut var in decrypt(&encrypted, password)? {
        validate::variable_name(&var.name).map_err(ApiError::validation)?;
        if !names.insert(var.name.clone())
            || validate::is_reserved_prefix(&var.name)
            || validate::is_launcher_controlled(&var.name)
        {
            return Err(invalid(
                "duplicate or reserved name in the encrypted variable payload",
            ));
        }
        total += var.value.len();
        if total > validate::MAX_APP_VARIABLE_BYTES {
            return Err(ApiError::validation(
                "the imported variables exceed 256 KiB in total",
            ));
        }
        changes.push(ordinary_change(
            p,
            &id,
            &var.name,
            std::mem::take(&mut var.value),
            var.secret,
        )?);
    }
    Ok(Imported {
        id,
        hostnames,
        mode,
        storage_allowance,
        changes,
        release,
    })
}

async fn import_app(
    p: Arc<Platform>,
    stage: Stage,
    archive_path: PathBuf,
    mut options: ImportOptions,
) -> Result<serde_json::Value, ApiError> {
    let password = passphrase(options.passphrase.take().ok_or_else(passphrase_invalid)?)?;
    let app = Stage::new(&p, stage.path(), "app-")?;
    let deadline = Instant::now() + WORK_TIMEOUT;
    let permit = validation_slot(deadline).await?;
    let (app, stage, options, imported) = tokio::task::spawn_blocking({
        let p = p.clone();
        move || {
            let unpacked = archive::unpack(&p, &archive_path, app.path(), deadline)?;
            let imported = import_settings(&p, &options, unpacked, password)?;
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
    } = imported;
    check_allowance(app.path(), storage_allowance)?;
    p.check_space(64 * 1024)?;
    if let Some(su) = &options.superuser {
        validate::email(&su.email)
            .and_then(|_| validate::superuser_password(&su.password))
            .map_err(|m| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "superuser_invalid", m))?;
    }
    let credentials = options
        .superuser
        .as_ref()
        .map(|su| (su.email.as_str(), su.password.as_str()));
    // D49: the imported app's own identity, reserved before its data is handed to it.
    let uid = crate::api::reserve_new_app_uid(&p, &id, &hostnames).await?;
    let provisioned = provision_superuser(&p, &id, uid, app.path(), credentials, true).await;
    if let Some(mut su) = options.superuser {
        su.password.zeroize();
    }
    // Every import gets a fresh managed identity (D42); nothing of the source's is carried.
    let managed = match provisioned {
        Ok(()) | Err(ProvisionError::Required) => {
            Some(crate::delegated::provision_new_identity(&p, &id, uid, app.path()).await?)
        }
        Err(e) => {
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
                // D72: drift names the managed identity's native record, which a staged
                // import tree has not got; it is never this path's answer.
                ProvisionError::Required | ProvisionError::Drift => unreachable!(),
            });
        }
    };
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
    let mode_for_notify = mode.clone();
    let idc = id.clone();
    p.db.run({
        let p = p.clone();
        move |c| -> Result<(), ApiError> {
            let _space = p.reserve_space(commit_headroom)?;
            let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            db::insert_app_rows(&tx, &idc, &hostnames, &mode, &p.cfg.management_host, uid)
                .map_err(create_error)?;
            if let Some(sealed) = managed {
                crate::delegated::insert_new_identity(&tx, &idc, &sealed)?;
            }
            db::apply_variables_in(&tx, &idc, &changes).map_err(|e| match e {
                db::PatchError::Db(e) => ApiError::from(e),
                _ => invalid("invalid imported app settings"),
            })?;
            db::insert_release_row(&tx, &idc, &release)?;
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
    let body = p
        .load_app_json(&id)
        .await?
        .ok_or_else(|| ApiError::internal("import", "the committed app is missing"))?;
    // D56: an import publishes a new (undeployed) app; that is a creation.
    p.notify_app_event(
        &id,
        crate::notify::Category::AppCreated,
        "app created",
        serde_json::json!({"mode": mode_for_notify, "imported": true}),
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
