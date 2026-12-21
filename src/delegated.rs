//! D42. A fixed management API over a private, app-specific PocketBase identity.
use crate::{
    api::{Caller, JsonBody, key_error},
    crypto, db,
    error::ApiError,
    lifecycle::provision_managed,
    logs::Level,
    platform::{AppRoute, Mode, Platform},
};
use axum::{
    Extension, Json,
    extract::FromRequest,
    extract::{Path, Request, State},
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
    time::Duration,
};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

pub const SETTINGS_ENV: &str = "PLATFORM_INTERNAL_PB_SETTINGS_KEY";
const MAX_NATIVE_BODY: usize = 512 * 1024;
const NATIVE_TIMEOUT: Duration = Duration::from_secs(4);
/// D114: how long a managed superuser token is reused before the next sign-in.
const TOKEN_TTL: Duration = Duration::from_secs(300);

/// D114: the managed superuser token of one worker generation, reused so a burst of dashboard
/// operations does not trip PocketBase's own sign-in rate limit.
pub struct CachedToken {
    generation: usize,
    identity: String,
    token: Zeroizing<String>,
    at: std::time::Instant,
}

/// Reuse the app's cached token, or sign in once and cache it. The caller holds the app
/// operation lock, so there is never more than one sign-in in flight.
async fn sign_in(
    native: &Native<'_>,
    rt: &crate::platform::AppRuntime,
    identity: &Identity,
    record_target: bool,
) -> Result<Zeroizing<String>, ApiError> {
    if let Some(c) = rt.pb_token.lock().unwrap().as_ref()
        && c.generation == native.generation
        && c.identity == identity.id
        && c.at.elapsed() < TOKEN_TTL
    {
        return Ok(c.token.clone());
    }
    let auth_path = "/api/collections/_superusers/auth-with-password";
    let auth_body = Some(json!({"identity":identity.email,"password":identity.password}));
    let auth = if record_target {
        native
            .call_record(Method::POST, auth_path, None, auth_body)
            .await?
    } else {
        native
            .call(Method::POST, auth_path, None, auth_body)
            .await?
    };
    if auth["record"]["id"] != identity.id {
        return Err(if record_target {
            identity_unavailable()
        } else {
            failed()
        });
    }
    let token = Zeroizing::new(
        auth.get("token")
            .and_then(Value::as_str)
            .ok_or_else(failed)?
            .to_owned(),
    );
    *rt.pb_token.lock().unwrap() = Some(CachedToken {
        generation: native.generation,
        identity: identity.id.clone(),
        token: token.clone(),
        at: std::time::Instant::now(),
    });
    Ok(token)
}
const USERS: &str = "_pb_users_auth_";

#[derive(Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
struct Identity {
    id: String,
    email: String,
    password: String,
    next: Option<String>,
    settings_key: String,
}

impl Identity {
    fn new() -> Self {
        let mut id = crypto::random_hex::<8>();
        id.truncate(15);
        Self {
            id,
            email: format!(
                "{}-managed-{}@{}",
                crate::naming::PROCESS_TITLE,
                crypto::random_hex::<16>(),
                crate::naming::MANAGED_IDENTITY_DOMAIN
            ),
            password: crypto::random_hex::<24>(),
            next: None,
            settings_key: crypto::random_hex::<16>(),
        }
    }

    fn clone_for_archive(&self) -> Identity {
        Identity {
            id: self.id.clone(),
            email: self.email.clone(),
            password: self.password.clone(),
            next: self.next.clone(),
            settings_key: self.settings_key.clone(),
        }
    }

    fn request(&self, operation: &str) -> Value {
        json!({"managed": operation, "id": self.id, "email": self.email,
            "password": self.password, "next": self.next})
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    collections: BTreeMap<String, BTreeSet<String>>,
}

struct Enrollment {
    identity: Identity,
    policy: Option<Policy>,
}

fn failed() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "pocketbase_unavailable",
        "the configured PocketBase worker or identity is unavailable",
    )
}

fn record_worker_unavailable() -> ApiError {
    unavailable(
        "worker_unavailable",
        "the app worker is unavailable; check app status and capacity, then retry",
    )
}

fn unavailable(reason: &'static str, message: &'static str) -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "pocketbase_unavailable",
        message,
    )
    .details(json!({"reason":reason}))
}

fn explicitly_stopped() -> ApiError {
    unavailable(
        "app_explicitly_stopped",
        "the app was explicitly stopped; visit its app hostname or start it before retrying",
    )
}

fn identity_unavailable() -> ApiError {
    unavailable(
        "managed_identity_unavailable",
        "the managed PocketBase identity was rejected; ask the host to rotate it",
    )
}

fn connection_failed() -> ApiError {
    unavailable(
        "pocketbase_connection_failed",
        "PocketBase did not complete the request; retry reads, and check a write before retrying",
    )
}

fn record_native_error(method: &Method, error: ApiError) -> ApiError {
    let reason = error
        .details
        .as_deref()
        .and_then(|details| details.get("reason"))
        .and_then(Value::as_str);
    if *method != Method::GET
        && matches!(
            reason,
            Some(
                "pocketbase_connection_failed"
                    | "pocketbase_request_failed"
                    | "pocketbase_response_invalid"
            )
        )
    {
        unavailable(
            "write_outcome_unknown",
            "PocketBase did not confirm the write; read the record to check its outcome before retrying",
        )
    } else {
        error
    }
}

/// D110: the app's managed PocketBase access is off, so nothing here may run.
pub(crate) fn access_off() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "managed_access_disabled",
        "managed PocketBase access is off for this app; a host can create it in App Settings",
    )
}

pub(crate) async fn require_access(p: &Platform, app: &str) -> Result<(), ApiError> {
    let id = app.to_owned();
    if p.db.run(move |c| db::managed_access(c, &id)).await? {
        Ok(())
    } else {
        Err(access_off())
    }
}

fn conflict() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "managed_identity_conflict",
        "PocketBase could not verify or change its managed identity",
    )
}

async fn enrollment(p: &Platform, app: &str) -> Result<Option<Enrollment>, ApiError> {
    enrollment_inner(p, app, false).await
}

async fn record_enrollment(p: &Platform, app: &str) -> Result<Option<Enrollment>, ApiError> {
    enrollment_inner(p, app, true).await
}

async fn enrollment_inner(
    p: &Platform,
    app: &str,
    record_errors: bool,
) -> Result<Option<Enrollment>, ApiError> {
    let id = app.to_owned();
    let row =
        p.db.run(move |c| {
            c.query_row(
                "SELECT identity,policy FROM delegated_admin WHERE app_id=?1",
                [&id],
                |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Option<String>>(1)?)),
            )
            .optional()
        })
        .await?;
    row.map(|(sealed, policy)| {
        let bytes = Zeroizing::new(
            p.crypto
                .open(&sealed, &crypto::aad(app, "delegated.identity"))
                .map_err(|_| {
                    if record_errors {
                        identity_unavailable()
                    } else {
                        failed()
                    }
                })?,
        );
        Ok(Enrollment {
            identity: serde_json::from_slice(&bytes).map_err(|_| {
                if record_errors {
                    identity_unavailable()
                } else {
                    failed()
                }
            })?,
            policy: policy
                .map(|s| serde_json::from_str(&s))
                .transpose()
                .map_err(|_| failed())?,
        })
    })
    .transpose()
}

// Provision before publishing an app, then commit the sealed identity in the
// same transaction as its app row. A crash leaves only removable staging data.
pub(crate) async fn provision_new_identity(
    p: &Platform,
    app: &str,
    uid: u32,
    pocketbase: &str,
    path: &std::path::Path,
) -> Result<Vec<u8>, ApiError> {
    let identity = Identity::new();
    p.provisioner
        .provision_managed(
            p,
            app,
            uid,
            pocketbase,
            path,
            identity.request("ensure"),
            &identity.settings_key,
        )
        .await
        .map_err(|e| match e {
            crate::platform::ProvisionError::Storage(error) => error,
            _ => ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "provisioning_failed",
                "could not provision the managed superuser",
            ),
        })?;
    let bytes = Zeroizing::new(serde_json::to_vec(&identity).expect("managed identity"));
    Ok(p.crypto
        .seal(&bytes, &crypto::aad(app, "delegated.identity")))
}

pub(crate) fn insert_new_identity(
    c: &rusqlite::Connection,
    app: &str,
    sealed: &[u8],
) -> Result<(), ApiError> {
    c.execute(
        "INSERT INTO delegated_admin(app_id,identity,policy) VALUES(?1,?2,NULL)",
        params![app, sealed],
    )?;
    Ok(())
}

/// D80: store an identity that came with an archive's data (already resealed for this host).
pub(crate) fn insert_stored_identity(
    c: &rusqlite::Connection,
    app: &str,
    identity: &db::StoredIdentity,
) -> Result<(), ApiError> {
    use base64::Engine;
    let sealed = base64::engine::general_purpose::STANDARD
        .decode(&identity.sealed)
        .map_err(|_| failed())?;
    c.execute(
        "INSERT INTO delegated_admin(app_id,identity,policy) VALUES(?1,?2,?3)",
        params![app, sealed, identity.policy],
    )?;
    Ok(())
}

/// D119: what the one-click native-admin sign-in needs from the managed superuser.
pub(crate) struct HandoffLogin {
    pub id: String,
    pub email: String,
    pub password: Zeroizing<String>,
}

/// D119: the managed superuser's credential for the one-click sign-in, only while managed
/// access is on and settled (no pending D111 change, no pending rotation). `None` for an app
/// with no managed account yet; the caller then falls back to the stock sign-in.
pub(crate) async fn handoff_login(p: &Platform, app: &str) -> Option<HandoffLogin> {
    let id = app.to_owned();
    let settled =
        p.db.run(move |c| -> rusqlite::Result<bool> {
            Ok(db::managed_access(c, &id)? && read_pending(c, &id)?.is_none())
        })
        .await
        .ok()?;
    if !settled {
        return None;
    }
    let identity = enrollment(p, app).await.ok().flatten()?.identity;
    if identity.next.is_some() {
        return None;
    }
    Some(HandoffLogin {
        id: identity.id.clone(),
        email: identity.email.clone(),
        password: Zeroizing::new(identity.password.clone()),
    })
}

/// Identity existence is separate from policy. An app that predates default provisioning
/// gets its identity (no policy, no access) the first time an authorized operation that
/// already stops its worker needs it; an existing identity is never replaced. The sealed
/// row is stored first and the native `ensure` is idempotent, so a run that stored the row
/// and then failed (or was killed) before PocketBase had the managed superuser is repaired
/// by simply retrying with the same credentials.
///
/// The answer is `None` when the managed record verifiably drifted from the stored
/// credential: the drift is logged for repair and the stored identity is left exactly as
/// it is, so an operation that does not need the managed credential (a host creating a
/// human superuser) can still be authorized and completed. Anything else that goes wrong
/// still fails the caller.
pub(crate) async fn ensure_identity(
    p: &Platform,
    app: &str,
    uid: u32,
) -> Result<Option<Zeroizing<String>>, ApiError> {
    // D110: with managed access off nothing is created; a retained settings key still applies.
    if require_access(p, app).await.is_err() {
        return settings_key(p, app).await;
    }
    let current = match enrollment(p, app).await? {
        Some(existing) => existing,
        None => {
            let created = Enrollment {
                identity: Identity::new(),
                policy: None,
            };
            // Store the sealed row first so a retry reuses these credentials.
            store(p, app, &created).await?;
            created
        }
    };
    // A pending rotation owns the native password until it finishes: completing it from
    // here would leave the stored password out of sync with PocketBase. The rotation is
    // resumed by its own operation instead.
    if current.identity.next.is_none() {
        let pocketbase = p.app_row(app).await?.pocketbase;
        let outcome = p
            .provisioner
            .provision_managed(
                p,
                app,
                uid,
                &pocketbase,
                &p.app_dir(app),
                current.identity.request("ensure"),
                &current.identity.settings_key,
            )
            .await;
        match outcome {
            Ok(()) => {}
            Err(crate::platform::ProvisionError::Drift) => {
                // Report, never repair silently: the native record is changed by someone
                // with native access, and rotating or overwriting it here would destroy
                // the credential that access was granted with. Recovery is a rotation.
                p.logs.lifecycle(
                    app,
                    Level::Warn,
                    "managed PocketBase identity drifted from its stored credential; rotate it to repair".into(),
                    json!({"event": "app.pocketbase_delegation",
                        "operation": "managed_identity",
                        "status": 409,
                        "reason": "managed_identity_drift",
                        "repair": "rotate"}),
                );
                return Ok(None);
            }
            Err(_) => return Err(conflict()),
        }
    }
    Ok(Some(Zeroizing::new(current.identity.settings_key.clone())))
}

async fn store(p: &Platform, app: &str, enrolled: &Enrollment) -> Result<(), ApiError> {
    let bytes = Zeroizing::new(serde_json::to_vec(&enrolled.identity).expect("managed identity"));
    let sealed = p
        .crypto
        .seal(&bytes, &crypto::aad(app, "delegated.identity"));
    let policy = enrolled
        .policy
        .as_ref()
        .map(|policy| serde_json::to_string(policy).expect("policy"));
    let id = app.to_owned();
    p.db.run(move |c| {
        c.execute(
            "INSERT INTO delegated_admin(app_id,identity,policy) VALUES(?1,?2,?3)
            ON CONFLICT(app_id) DO UPDATE SET identity=excluded.identity,policy=excluded.policy",
            params![id, sealed, policy],
        )
    })
    .await?;
    Ok(())
}

pub async fn settings_key(p: &Platform, app: &str) -> Result<Option<Zeroizing<String>>, ApiError> {
    Ok(enrollment(p, app)
        .await?
        .map(|e| Zeroizing::new(e.identity.settings_key.clone())))
}

/// D80: the managed identity exactly as this host holds it, for an archive that carries the
/// app's data: the account PocketBase's data already contains, the pending rotation password
/// if any, the settings-encryption key and the delegated policy. `None` when the app never
/// had one (its data has no managed account either).
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ArchivedIdentity {
    identity: Identity,
    policy: Option<Policy>,
}

pub(crate) async fn archive_identity(
    p: &Platform,
    app: &str,
) -> Result<Option<Zeroizing<Vec<u8>>>, ApiError> {
    Ok(enrollment(p, app).await?.map(|e| {
        Zeroizing::new(
            serde_json::to_vec(&ArchivedIdentity {
                identity: e.identity.clone_for_archive(),
                policy: e.policy,
            })
            .expect("managed identity"),
        )
    }))
}

/// D80: seal a transported identity for `app` with this host's master key, exactly as its own
/// provisioning would have: `(sealed identity, policy)` for the `delegated_admin` row. The
/// content is validated; nothing is provisioned, because the data it belongs to already holds
/// the account.
pub(crate) fn reseal_identity(
    p: &Platform,
    app: &str,
    archived: &[u8],
) -> Result<db::StoredIdentity, ApiError> {
    use base64::Engine;
    let invalid = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "archive_invalid",
            "the archive's managed identity is not valid",
        )
    };
    let parsed: ArchivedIdentity = serde_json::from_slice(archived).map_err(|_| invalid())?;
    let id = &parsed.identity;
    if id.id.is_empty()
        || id.email.is_empty()
        || id.password.is_empty()
        || id.settings_key.is_empty()
        || id.next.as_ref().is_some_and(String::is_empty)
    {
        return Err(invalid());
    }
    let bytes = Zeroizing::new(serde_json::to_vec(&parsed.identity).expect("managed identity"));
    Ok(db::StoredIdentity {
        sealed: base64::engine::general_purpose::STANDARD.encode(
            p.crypto
                .seal(&bytes, &crypto::aad(app, "delegated.identity")),
        ),
        policy: parsed
            .policy
            .map(|policy| serde_json::to_string(&policy).expect("policy")),
    })
}

fn route(p: &Platform, app: &db::AppRow) -> Result<Arc<AppRoute>, ApiError> {
    let route = p
        .route_snapshot()
        .get(&app.hostname)
        .cloned()
        .ok_or_else(failed)?;
    if route.lifecycle == "maintenance" {
        return Err(ApiError::busy(None));
    }
    if route.lifecycle != "deployed"
        || route.mode == Mode::Disabled
        || route.active_version != app.active_version
        || route.runtime.port != app.port
    {
        return Err(failed());
    }
    Ok(route)
}

fn audit(
    p: &Platform,
    id: &str,
    caller: &Caller,
    operation: &str,
    status: StatusCode,
    detail: Option<Value>,
    reason: Option<&str>,
) {
    if crate::validate::app_id(id).is_err() || p.existing_runtime(id).is_none() {
        return;
    }
    let Some(actor) = caller.key_id() else {
        return;
    };
    let mut fields = json!({"event":"app.pocketbase_delegation","actor_key_id":actor,
        "operation":operation,"status":status.as_u16()});
    // D114: a refused operation says why, so a 503 is never silent in the app log.
    if let Some(reason) = reason {
        fields["reason"] = json!(reason);
    }
    // D69: superuser changes name the target and the fields touched, never a value.
    if let Some(detail) = detail {
        let subject = if operation.starts_with("accounts.") {
            "account"
        } else {
            "superuser"
        };
        fields[subject] = detail;
    }
    p.logs.lifecycle(
        id,
        Level::Info,
        "PocketBase delegation request".into(),
        fields,
    );
}

pub async fn configure(
    State(p): State<Arc<Platform>>,
    Path(id): Path<String>,
    Extension(caller): Extension<Caller>,
    JsonBody(policy): JsonBody<Policy>,
) -> Result<StatusCode, ApiError> {
    if policy.collections.len() > 32
        || policy.collections.iter().any(|(id, fields)| {
            !identifier(id)
                || fields.is_empty()
                || fields.len() > 32
                || fields.iter().any(|name| !field_name(name))
        })
    {
        return Err(ApiError::validation(
            "invalid PocketBase collection or field policy",
        ));
    }
    host_change(p, id, caller, Some(policy)).await
}

pub async fn rotate(
    State(p): State<Arc<Platform>>,
    Path(id): Path<String>,
    Extension(caller): Extension<Caller>,
) -> Result<StatusCode, ApiError> {
    host_change(p, id, caller, None).await
}

async fn host_change(
    p: Arc<Platform>,
    id: String,
    caller: Caller,
    policy: Option<Policy>,
) -> Result<StatusCode, ApiError> {
    // Once the operation starts, keep its worker and lifecycle locks through
    // the native commit and reaping even if the HTTP caller disconnects.
    tokio::spawn(async move {
        let operation = if policy.is_some() {
            "configure"
        } else {
            "rotate"
        };
        let result = change_identity(&p, &id, policy).await;
        audit(
            &p,
            &id,
            &caller,
            operation,
            result
                .as_ref()
                .err()
                .map_or(StatusCode::NO_CONTENT, |e| e.status),
            None,
            None,
        );
        result.map(|()| StatusCode::NO_CONTENT)
    })
    .await
    .map_err(|_| failed())?
}

async fn change_identity(p: &Platform, id: &str, policy: Option<Policy>) -> Result<(), ApiError> {
    let before = p.app_row(id).await?;
    require_access(p, id).await?;
    let rt = p.runtime_for(id, before.port);
    let Ok(_op) = rt.op_lock.try_lock() else {
        return Err(p.busy(id).await);
    };
    let app = p.app_row(id).await?;
    let route = route(p, &app)?;
    if app.created_at != before.created_at || !Arc::ptr_eq(&route.runtime, &rt) {
        return Err(ApiError::app_not_found());
    }
    let mut worker = rt.worker.lock().await;
    let rotate = policy.is_none();
    // A rotation of an app that never had an identity just creates one.
    let mut fresh = false;
    let mut current = match enrollment(p, id).await? {
        Some(current) => current,
        None => {
            fresh = true;
            Enrollment {
                identity: Identity::new(),
                policy: None,
            }
        }
    };
    let rotate = rotate && !fresh;
    if rotate && current.identity.next.is_none() {
        current.identity.next = Some(crypto::random_hex::<24>());
    }
    // Store both candidate credentials before modifying native data. A retry can
    // finish a rotation interrupted on either side of the native commit.
    store(p, id, &current).await?;
    p.drain(&rt).await;
    if let Some(w) = worker.take() {
        drop(p.stop_worker(&rt, w, "pocketbase_identity").await);
    }
    let uid = app.uid.ok_or_else(failed)?;
    provision_managed(
        p,
        id,
        uid,
        &app.pocketbase,
        &p.app_dir(id),
        current
            .identity
            .request(if rotate { "rotate" } else { "ensure" }),
        Some(&current.identity.settings_key),
    )
    .await
    .map_err(|_| conflict())?;
    if let Some(next) = current.identity.next.take() {
        current.identity.password.zeroize();
        current.identity.password = next;
    }
    if policy.is_some() {
        current.policy = policy;
    }
    store(p, id, &current).await
}

/// D111: a pending managed-access change, persisted with the desired state (the reserved
/// variable) before anything else changes and cleared only when the change is complete.
#[derive(Serialize, Deserialize, Clone)]
struct Pending {
    /// The desired state this marker converges to.
    target: bool,
    /// Enable only: 1 once the fresh credentials are stored, so a resume reuses them.
    stage: u8,
    /// Disable only: host mail was on, so the app's SMTP settings still need clearing.
    clear_smtp: bool,
    attempts: u32,
    /// Unix seconds before which the maintenance loop does not retry.
    retry_at: i64,
    error: Option<String>,
    /// Retrying automatically has stopped; an operator must act (repeat the call).
    attention: bool,
}

const MAX_ATTEMPTS: u32 = 6;
const BACKOFF_FIRST: i64 = 5;
const BACKOFF_MAX: i64 = 300;

use db::{ACCESS_PENDING_PREFIX as PENDING_PREFIX, access_pending_key as pending_key};

fn read_pending(c: &rusqlite::Connection, id: &str) -> rusqlite::Result<Option<Pending>> {
    Ok(db::meta_get(c, &pending_key(id))?.and_then(|v| serde_json::from_slice(&v).ok()))
}

fn write_pending(c: &rusqlite::Connection, id: &str, m: &Pending) -> rusqlite::Result<()> {
    db::meta_set(
        c,
        &pending_key(id),
        &serde_json::to_vec(m).expect("pending"),
    )
}

fn clear_pending(c: &rusqlite::Connection, id: &str) -> rusqlite::Result<()> {
    c.execute("DELETE FROM meta WHERE key = ?1", [pending_key(id)])?;
    Ok(())
}

/// The marker's public face on the app (`null` when nothing is pending).
pub(crate) fn pending_json(c: &rusqlite::Connection, id: &str) -> Value {
    read_pending(c, id).ok().flatten().map_or(Value::Null, |m| {
        json!({
            "enabled": m.target,
            "state": if m.attention { "needs_attention" } else if m.attempts > 0 { "retrying" } else { "pending" },
            "attempts": m.attempts,
            "error": m.error,
        })
    })
}

/// D111: record the desired state and the pending marker in one transaction, before any
/// account, process or credential changes. Returns whether there is work to do. Disabling
/// is complete for the platform at this commit: the choice is off and grants, the stored
/// handoff and the relay credential are gone, whatever happens to the cleanup after.
async fn begin_change(p: &Platform, id: &str, enable: bool) -> Result<bool, ApiError> {
    let idc = id.to_owned();
    let work =
        p.db.run(move |c| {
            let tx = c.transaction()?;
            let was_on = db::managed_access(&tx, &idc)?;
            let old = read_pending(&tx, &idc)?;
            let has_identity = tx
                .query_row(
                    "SELECT 1 FROM delegated_admin WHERE app_id=?1",
                    [&idc],
                    |_| Ok(()),
                )
                .optional()?
                .is_some();
            let mut marker = Pending {
                target: enable,
                stage: 0,
                clear_smtp: false,
                attempts: 0,
                retry_at: 0,
                error: None,
                attention: false,
            };
            if enable {
                if was_on && old.is_none() {
                    return Ok(false);
                }
                match &old {
                    // The same change again: resume where it stopped.
                    Some(o) if o.target => marker.stage = o.stage,
                    // A removal that never finished: the account may still exist, so keep it.
                    Some(_) => marker.stage = 1,
                    None => {}
                }
                db::set_managed_access(&tx, &idc, true)?;
                write_pending(&tx, &idc, &marker)?;
            } else {
                if !was_on && old.is_none() {
                    return Ok(false);
                }
                marker.clear_smtp = crate::mail::enabled(&tx, &idc)?
                    || old.as_ref().is_some_and(|o| !o.target && o.clear_smtp);
                db::set_managed_access(&tx, &idc, false)?;
                db::end_native_grants(&tx, &idc)?;
                if has_identity {
                    write_pending(&tx, &idc, &marker)?;
                } else {
                    clear_pending(&tx, &idc)?;
                }
            }
            tx.commit()?;
            Ok::<_, rusqlite::Error>(enable || has_identity)
        })
        .await?;
    if !enable {
        crate::mail::drop_access(p, id);
    }
    Ok(work)
}

struct Failure {
    error: ApiError,
    /// Retrying cannot help (verified identity drift): an operator must act.
    permanent: bool,
}

impl From<ApiError> for Failure {
    fn from(error: ApiError) -> Self {
        Failure {
            error,
            permanent: false,
        }
    }
}

impl From<rusqlite::Error> for Failure {
    fn from(e: rusqlite::Error) -> Self {
        ApiError::from(e).into()
    }
}

fn busy_code(e: &ApiError) -> bool {
    e.code == "operation_in_progress"
}

/// D110/D111: create or remove the app's platform-managed PocketBase account. The desired
/// state and a pending marker are recorded first; the steps are idempotent and the marker
/// is cleared only after the last one, so a failure or a host restart is resumed by the
/// maintenance loop (`recover_managed_access`) or by repeating this call.
pub async fn change_access(
    p: &Arc<Platform>,
    id: &str,
    enable: bool,
    caller: &Caller,
) -> Result<(), ApiError> {
    p.app_row(id).await?;
    if !begin_change(p, id, enable).await? {
        return Ok(());
    }
    run_pending(p, id, caller).await
}

/// One attempt at the pending change; a failure is recorded with its backoff.
async fn run_pending(p: &Arc<Platform>, id: &str, caller: &Caller) -> Result<(), ApiError> {
    match converge(p, id, caller).await {
        Ok(()) => Ok(()),
        // Another operation holds the app: not a failure, the next pass tries again.
        Err(f) if busy_code(&f.error) => Err(f.error),
        Err(f) => {
            note_failure(p, id, &f).await;
            Err(f.error)
        }
    }
}

async fn note_failure(p: &Platform, id: &str, f: &Failure) {
    let idc = id.to_owned();
    let code = f.error.code;
    let permanent = f.permanent;
    let now = unix_now();
    let noted =
        p.db.run(move |c| {
            let Some(mut m) = read_pending(c, &idc)? else {
                return Ok::<_, rusqlite::Error>(None);
            };
            m.attempts += 1;
            m.error = Some(code.to_owned());
            m.attention = permanent || m.attempts >= MAX_ATTEMPTS;
            let wait = (BACKOFF_FIRST << (m.attempts - 1).min(8)).min(BACKOFF_MAX);
            m.retry_at = now + wait;
            write_pending(c, &idc, &m)?;
            Ok(Some((m.attention, m.attempts)))
        })
        .await;
    if let Ok(Some((attention, attempts))) = noted {
        p.logs.lifecycle(
            id,
            if attention { Level::Error } else { Level::Warn },
            if attention {
                "managed PocketBase access change needs operator attention".into()
            } else {
                "managed PocketBase access change failed and will be retried".into()
            },
            json!({"event": if attention { "managed_access.attention" } else { "managed_access.retry" },
                "code": code, "attempts": attempts}),
        );
    }
}

fn unix_now() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

/// Run the pending change to completion. Safe to call from any interruption point: every
/// step checks what is already done. Skips (busy) rather than waits.
async fn converge(p: &Arc<Platform>, id: &str, caller: &Caller) -> Result<(), Failure> {
    let idc = id.to_owned();
    let Some(mut pending) = p.db.run(move |c| read_pending(c, &idc)).await? else {
        return Ok(());
    };
    let before = p.app_row(id).await?;
    if !pending.target && pending.clear_smtp {
        // The relay credential is already revoked; this only tidies the app's own settings
        // while the managed account can still reach them. Best effort, as before.
        match crate::mail::clear_smtp_for_removal(p, id, caller).await {
            Ok(()) => {}
            Err(e) if busy_code(&e) => return Err(e.into()),
            Err(e) => p.logs.lifecycle(
                id,
                Level::Warn,
                "managed mail could not clear the app's SMTP settings".into(),
                json!({"event": "mail.disable_incomplete", "code": e.code}),
            ),
        }
        pending.clear_smtp = false;
        let (idc, m) = (id.to_owned(), pending.clone());
        p.db.run(move |c| write_pending(c, &idc, &m)).await?;
    }
    let rt = p.runtime_for(id, before.port);
    let Ok(_op) = rt.op_lock.try_lock() else {
        return Err(p.busy(id).await.into());
    };
    // No route is needed: an app that was never deployed has no worker, and the operation
    // lock already keeps activation, restart and deletion away.
    let app = p.app_row(id).await?;
    if app.created_at != before.created_at {
        return Err(ApiError::app_not_found().into());
    }
    let existing = enrollment(p, id).await?;
    let mut worker = rt.worker.lock().await;
    let uid = app.uid.ok_or_else(failed)?;
    let current = if pending.target {
        match existing {
            Some(stored) if pending.stage == 1 => stored,
            old => {
                let mut identity = Identity::new();
                if let Some(old) = &old {
                    identity.settings_key = old.identity.settings_key.clone();
                }
                let enrolled = Enrollment {
                    identity,
                    policy: None,
                };
                store(p, id, &enrolled).await?;
                pending.stage = 1;
                let (idc, m) = (id.to_owned(), pending.clone());
                p.db.run(move |c| write_pending(c, &idc, &m)).await?;
                enrolled
            }
        }
    } else {
        // Never had a managed account (created off, or one that predates default
        // provisioning): the recorded choice is all there is.
        let Some(existing) = existing else {
            let idc = id.to_owned();
            p.db.run(move |c| clear_pending(c, &idc)).await?;
            return Ok(());
        };
        existing
    };
    p.drain(&rt).await;
    if let Some(w) = worker.take() {
        drop(p.stop_worker(&rt, w, "pocketbase_identity").await);
    }
    p.provisioner
        .provision_managed(
            p,
            id,
            uid,
            &app.pocketbase,
            &p.app_dir(id),
            current
                .identity
                .request(if pending.target { "ensure" } else { "remove" }),
            &current.identity.settings_key,
        )
        .await
        .map_err(|e| match e {
            crate::platform::ProvisionError::Storage(error) => error.into(),
            crate::platform::ProvisionError::Drift => Failure {
                error: conflict(),
                permanent: true,
            },
            _ => conflict().into(),
        })?;
    if !pending.target {
        // The policy named collections for the account that no longer exists.
        let mut gone = current;
        gone.policy = None;
        store(p, id, &gone).await?;
    }
    let idc = id.to_owned();
    p.db.run(move |c| clear_pending(c, &idc)).await?;
    Ok(())
}

/// D111: the maintenance loop's pass. Only apps with a pending marker are looked at (one
/// small query); a healthy app is never woken. Each due app is retried on its own task, at
/// most one at a time, and a busy app is skipped until the next pass.
pub async fn recover_managed_access(p: &Arc<Platform>) {
    let now = unix_now();
    let Ok(rows) =
        p.db.run(|c| {
            let mut s = c.prepare("SELECT key,value FROM meta WHERE key LIKE ?1 ESCAPE '\\'")?;
            let like = format!("{}%", PENDING_PREFIX.replace('_', "\\_"));
            s.query_map([like], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()
        })
        .await
    else {
        return;
    };
    for (key, value) in rows {
        let id = key[PENDING_PREFIX.len()..].to_owned();
        let Ok(m) = serde_json::from_slice::<Pending>(&value) else {
            continue;
        };
        if m.attention || m.retry_at > now {
            continue;
        }
        let Ok(app) = p.app_row(&id).await else {
            // Deleted app: nothing left to converge.
            let idc = id.clone();
            let _ = p.db.run(move |c| clear_pending(c, &idc)).await;
            continue;
        };
        let rt = p.runtime_for(&id, app.port);
        if rt
            .access_recovery
            .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            continue;
        }
        let p2 = p.clone();
        tokio::spawn(async move {
            let caller = Caller::Host {
                key_id: "platform".into(),
                expires_at: None,
                session: None,
            };
            let done = run_pending(&p2, &id, &caller).await;
            rt.access_recovery
                .store(false, std::sync::atomic::Ordering::Release);
            if done.is_ok() {
                p2.logs.lifecycle(
                    &id,
                    Level::Info,
                    "managed PocketBase access change completed".into(),
                    json!({"event": "managed_access.recovered"}),
                );
            }
        });
    }
}

fn identifier(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && text
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
}

fn field_name(text: &str) -> bool {
    text.len() <= 64
        && text.starts_with(|c: char| c.is_ascii_alphabetic())
        && text.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        && !matches!(
            text.to_ascii_lowercase().as_str(),
            "id" | "collectionid"
                | "collectionname"
                | "expand"
                | "password"
                | "passwordconfirm"
                | "oldpassword"
                | "passwordhash"
                | "token"
                | "tokenkey"
                | "secret"
        )
}

#[derive(Clone, Copy)]
pub enum Target {
    Records,
    Users,
    /// Any non-system auth collection, with native validation (administer_app only).
    Accounts,
    AccountCollections,
    Settings,
    /// D69: the app's native PocketBase superusers (Administer this app only).
    Superusers,
}

pub async fn handle(
    State(p): State<Arc<Platform>>,
    Path(params): Path<HashMap<String, String>>,
    Extension(caller): Extension<Caller>,
    Extension(target): Extension<Target>,
    req: Request,
) -> Result<Response, ApiError> {
    let id = params.get("id").ok_or_else(ApiError::app_not_found)?;
    let method = req.method().clone();
    let operation = match (target, &method) {
        (Target::Records, &Method::GET) => "records.read",
        (Target::Records, _) => "records.write",
        (Target::Users, &Method::GET) => "users.read",
        (Target::Users, _) => "users.write",
        (Target::AccountCollections, _) => "accounts.collections",
        (Target::Accounts, &Method::DELETE) => "accounts.delete",
        (Target::Accounts, &Method::GET) => "accounts.read",
        (Target::Accounts, _) => "accounts.write",
        (Target::Settings, &Method::GET) => "settings.read",
        (Target::Settings, _) => "settings.write",
        (Target::Superusers, &Method::GET) => "superusers.read",
        (Target::Superusers, &Method::POST) => "superusers.create",
        (Target::Superusers, &Method::DELETE) => "superusers.delete",
        (Target::Superusers, _) => "superusers.update",
    };
    let mut detail = None;
    let result = execute(&p, id, &caller, target, &params, req, &mut detail).await;
    // D105: an edited or deleted native superuser may be the stored handoff credential.
    if matches!(target, Target::Superusers) && matches!(method, Method::PATCH | Method::DELETE) {
        crate::admin_handoff::forget(&p, id).await;
    }
    audit(
        &p,
        id,
        &caller,
        operation,
        match &result {
            Ok(response) => response.status(),
            Err(error) => error.status,
        },
        detail,
        match &result {
            Err(error) => error
                .details
                .as_deref()
                .and_then(|d| d.get("reason"))
                .and_then(Value::as_str),
            Ok(_) => None,
        },
    );
    result
}

fn page(query: Option<&str>, list: bool) -> Result<u32, ApiError> {
    match query {
        None => Ok(1),
        Some(query) if list => query
            .strip_prefix("page=")
            .and_then(|value| value.parse().ok())
            .filter(|page| (1..=10000).contains(page))
            .ok_or_else(|| ApiError::bad_request("use a page from 1 to 10000")),
        _ => Err(ApiError::bad_request(
            "query parameters are unavailable for this operation",
        )),
    }
}

async fn execute(
    p: &Arc<Platform>,
    id: &str,
    caller: &Caller,
    target: Target,
    params: &HashMap<String, String>,
    req: Request,
    detail: &mut Option<Value>,
) -> Result<Response, ApiError> {
    let method = req.method().clone();
    let record_target = matches!(target, Target::Records);
    if method == Method::HEAD {
        return Err(ApiError::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "method_not_allowed",
            "method is unavailable for this operation",
        ));
    }
    let record = params.get("record");
    if record.is_some_and(|id| id.len() != 15 || !identifier(id)) {
        return Err(ApiError::bad_request("invalid PocketBase record ID"));
    }
    let list = method == Method::GET && record.is_none() && !matches!(target, Target::Settings);
    let page = page(req.uri().query(), list)?;
    let mut input = if matches!(method, Method::POST | Method::PATCH) {
        Some(
            JsonBody::<Map<String, Value>>::from_request(req, &())
                .await?
                .0,
        )
    } else {
        None
    };
    let app = p.app_row(id).await?;
    require_access(p, id).await?;
    let rt = p.runtime_for(id, app.port);
    let Ok(_op) = rt.op_lock.try_lock() else {
        return Err(p.busy(id).await);
    };
    let current = p.app_row(id).await?;
    let route = route(p, &current).map_err(|error| {
        if record_target && error.code == "pocketbase_unavailable" {
            record_worker_unavailable()
        } else {
            error
        }
    })?;
    if current.created_at != app.created_at || !Arc::ptr_eq(&route.runtime, &rt) {
        return Err(ApiError::app_not_found());
    }
    let enrollment_result = if record_target {
        record_enrollment(p, id).await
    } else {
        enrollment(p, id).await
    };
    let enrolled = enrollment_result?.ok_or_else(ApiError::forbidden_scope)?;
    if enrolled.identity.next.is_some() {
        return Err(if record_target {
            identity_unavailable()
        } else {
            failed()
        });
    }
    let collection = match target {
        Target::Records => {
            let name = params
                .get("collection")
                .filter(|name| identifier(name))
                .ok_or_else(ApiError::forbidden_scope)?;
            let fields = enrolled
                .policy
                .as_ref()
                .ok_or_else(ApiError::forbidden_scope)?
                .collections
                .get(name)
                .ok_or_else(ApiError::forbidden_scope)?;
            Some((name.as_str(), Some(fields)))
        }
        Target::Users => Some((USERS, None)),
        Target::Accounts => Some((
            params
                .get("collection")
                .filter(|name| identifier(name))
                .ok_or_else(ApiError::forbidden_scope)?
                .as_str(),
            None,
        )),
        Target::Settings | Target::Superusers | Target::AccountCollections => None,
    };
    let lease = if matches!(
        target,
        Target::Records | Target::Superusers | Target::Accounts | Target::AccountCollections
    ) {
        // An operator's explicit Stop is a hold, not ordinary idle sleep. Delegated
        // record calls may wake an idle on-demand worker, but must respect that hold.
        if matches!(target, Target::Records)
            && rt
                .manually_stopped
                .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err(explicitly_stopped());
        }
        // D69 and D104 use the identity directly, independent of the collection allowlist.
        let global = p
            .requests
            .clone()
            .try_acquire_owned()
            .map_err(|_| ApiError::busy(None))?;
        let local = rt
            .requests
            .clone()
            .try_acquire_owned()
            .map_err(|_| ApiError::busy(None))?;
        Some(
            tokio::spawn(p.clone().acquire(route.clone(), global, local))
                .await
                .map_err(|_| {
                    if record_target {
                        record_worker_unavailable()
                    } else {
                        failed()
                    }
                })?
                .map_err(|_| {
                    if record_target {
                        record_worker_unavailable()
                    } else {
                        failed()
                    }
                })?,
        )
    } else {
        enrolled
            .policy
            .as_ref()
            .ok_or_else(ApiError::forbidden_scope)?;
        None
    };
    // The worker lock is held only to bind this operation to one live generation of the
    // current release. The app operation lock (`_op`, held to the end) keeps activation,
    // restart, mode changes, deletion and the reconciler away, and `Native::call` re-checks
    // the generation and the caller's key before every native request, so a slow native
    // call never makes ordinary app traffic queue behind this dispatch.
    let generation = if let Some(lease) = &lease {
        lease.generation
    } else {
        let mut slot = rt.worker.lock().await;
        let worker = slot.as_mut().ok_or_else(failed)?;
        if Some(worker.version.as_str()) != current.active_version.as_deref()
            || worker.child.try_wait().map_err(|_| failed())?.is_some()
        {
            return Err(failed());
        }
        worker.generation
    };
    let native = Native {
        p,
        port: app.port,
        caller,
        app: id,
        generation,
    };
    let identity = &enrolled.identity;
    let token = sign_in(&native, &rt, identity, record_target).await?;
    if matches!(target, Target::AccountCollections) {
        return account_collections(&native, &token).await;
    }
    if matches!(target, Target::Superusers) {
        return superusers(
            &native,
            &token,
            identity,
            &method,
            record.map(String::as_str),
            input,
            page,
            detail,
        )
        .await;
    }
    if let Some((collection, fields)) = collection {
        let schema_path = format!("/api/collections/{collection}");
        let schema = if record_target {
            native
                .call_record(Method::GET, &schema_path, Some(&token), None)
                .await?
        } else {
            native
                .call(Method::GET, &schema_path, Some(&token), None)
                .await?
        };
        let accounts = matches!(target, Target::Accounts);
        let mut projection = collection_fields(collection, fields, &schema, accounts)?;
        if accounts && method == Method::GET {
            for field in schema["fields"].as_array().ok_or_else(failed)? {
                if field["type"] == "autodate"
                    && field["hidden"] == false
                    && let Some(name @ ("created" | "updated")) = field["name"].as_str()
                {
                    projection.insert(name.to_owned());
                }
            }
        }
        if accounts && method != Method::GET {
            *detail = Some(json!({"collection":collection,"record_id":record}));
        }
        if let Some(input) = &mut input {
            if accounts
                && method == Method::PATCH
                && input.len() == 1
                && input.get("@revokeTokens") == Some(&Value::Bool(true))
            {
                input.clear();
                input.insert("tokenKey".into(), json!(crypto::random_hex::<24>()));
            } else {
                validate_record(
                    input,
                    &projection,
                    fields.is_none(),
                    accounts,
                    method == Method::POST,
                )?;
            }
        }
        let mut path = format!("/api/collections/{collection}/records");
        if let Some(record) = record {
            path.push('/');
            path.push_str(record);
        } else if list {
            path.push_str(&format!("?page={page}&perPage=25&skipTotal=1"));
        }
        let body = input.map(Value::Object);
        let result = if record_target {
            native
                .call_record(method.clone(), &path, Some(&token), body)
                .await
        } else {
            native.call(method.clone(), &path, Some(&token), body).await
        };
        let value = result.map_err(|error| {
            if record_target {
                record_native_error(&method, error)
            } else {
                error
            }
        })?;
        if method != Method::GET {
            return Ok(StatusCode::NO_CONTENT.into_response());
        }
        let value = if list {
            let items = value["items"]
                .as_array()
                .filter(|items| items.len() <= 25)
                .ok_or_else(failed)?;
            json!({"page":page,"items":items.iter().map(|item| project_record(item, &projection)).collect::<Vec<_>>()})
        } else {
            project_record(&value, &projection)
        };
        return Ok(Json(value).into_response());
    }
    let input = input.map(validate_settings).transpose()?;
    let settings = native
        .call(method, "/api/settings", Some(&token), input)
        .await?;
    Ok(Json(project_settings(&settings)).into_response())
}

/// D108: one signed-in native settings session for the managed mail change. The app's
/// operation lock and a worker lease are held while `f` runs, exactly as `execute` does for the
/// superuser operations (the lease wakes a sleeping app).
pub(crate) struct Session {
    p: Arc<Platform>,
    caller: Caller,
    app: String,
    port: u16,
    generation: usize,
    token: Zeroizing<String>,
}

impl Session {
    pub(crate) async fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value, ApiError> {
        Native {
            p: &self.p,
            port: self.port,
            caller: &self.caller,
            app: &self.app,
            generation: self.generation,
        }
        .call(method, path, Some(&self.token), body)
        .await
    }
}

pub(crate) async fn settings_session<T, F, Fut>(
    p: &Arc<Platform>,
    id: &str,
    caller: &Caller,
    f: F,
) -> Result<T, ApiError>
where
    F: FnOnce(Session) -> Fut,
    Fut: std::future::Future<Output = Result<T, ApiError>>,
{
    require_access(p, id).await?;
    session_inner(p, id, caller, f).await
}

/// D111: the removal's own settings session. The choice is already recorded off, so the
/// access check is skipped; the account still exists until the removal deletes it.
pub(crate) async fn removal_session<T, F, Fut>(
    p: &Arc<Platform>,
    id: &str,
    caller: &Caller,
    f: F,
) -> Result<T, ApiError>
where
    F: FnOnce(Session) -> Fut,
    Fut: std::future::Future<Output = Result<T, ApiError>>,
{
    session_inner(p, id, caller, f).await
}

async fn session_inner<T, F, Fut>(
    p: &Arc<Platform>,
    id: &str,
    caller: &Caller,
    f: F,
) -> Result<T, ApiError>
where
    F: FnOnce(Session) -> Fut,
    Fut: std::future::Future<Output = Result<T, ApiError>>,
{
    let app = p.app_row(id).await?;
    let rt = p.runtime_for(id, app.port);
    let Ok(_op) = rt.op_lock.try_lock() else {
        return Err(p.busy(id).await);
    };
    let current = p.app_row(id).await?;
    let route = route(p, &current)?;
    if current.created_at != app.created_at || !Arc::ptr_eq(&route.runtime, &rt) {
        return Err(ApiError::app_not_found());
    }
    let enrolled = enrollment(p, id)
        .await?
        .ok_or_else(ApiError::forbidden_scope)?;
    if enrolled.identity.next.is_some() {
        return Err(failed());
    }
    let global = p
        .requests
        .clone()
        .try_acquire_owned()
        .map_err(|_| ApiError::busy(None))?;
    let local = rt
        .requests
        .clone()
        .try_acquire_owned()
        .map_err(|_| ApiError::busy(None))?;
    let lease = tokio::spawn(p.clone().acquire(route.clone(), global, local))
        .await
        .map_err(|_| failed())?
        .map_err(|_| failed())?;
    let native = Native {
        p,
        port: app.port,
        caller,
        app: id,
        generation: lease.generation,
    };
    let identity = &enrolled.identity;
    let token = sign_in(&native, &rt, identity, false).await?;
    let session = Session {
        p: p.clone(),
        caller: caller.clone(),
        app: id.to_owned(),
        port: app.port,
        generation: lease.generation,
        token,
    };
    let out = f(session).await;
    drop(lease);
    out
}

const SUPERUSERS: &str = "_superusers";

fn superuser_not_found() -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "not_found",
        "the PocketBase resource was not found",
    )
}

fn superuser_fields(record: &Value, managed: &Identity) -> Value {
    json!({"id": record["id"], "email": record["email"], "created": record["created"],
           "updated": record["updated"], "managed": record["id"] == managed.id})
}

/// D69. Project only public metadata and reserve the platform account for internal use.
#[allow(clippy::too_many_arguments)]
async fn superusers(
    native: &Native<'_>,
    token: &str,
    managed: &Identity,
    method: &Method,
    record: Option<&str>,
    input: Option<Map<String, Value>>,
    page: u32,
    detail: &mut Option<Value>,
) -> Result<Response, ApiError> {
    let base = format!("/api/collections/{SUPERUSERS}/records");
    if method != Method::GET && record == Some(managed.id.as_str()) {
        return Err(superuser_not_found());
    }
    let is_managed_email = |email: Option<&Value>| {
        email
            .and_then(Value::as_str)
            .is_some_and(|email| email.eq_ignore_ascii_case(&managed.email))
    };
    match (method, record) {
        (&Method::GET, None) => {
            let path = format!("{base}?page={page}&perPage=25&skipTotal=1&sort=id");
            let value = native.call(Method::GET, &path, Some(token), None).await?;
            let items = value["items"]
                .as_array()
                .filter(|items| items.len() <= 25)
                .ok_or_else(failed)?;
            Ok(Json(json!({
                "page": page,
                "items": items.iter()
                    .map(|item| superuser_fields(item, managed))
                    .collect::<Vec<_>>(),
            }))
            .into_response())
        }
        (&Method::GET, Some(record)) => {
            let value = native
                .call(Method::GET, &format!("{base}/{record}"), Some(token), None)
                .await?;
            Ok(Json(superuser_fields(&value, managed)).into_response())
        }
        (&Method::POST, None) => {
            let mut input = input.ok_or_else(failed)?;
            let fields = BTreeSet::from(["email".to_owned()]);
            validate_record(&mut input, &fields, true, false, true)?;
            if input.len() != 3 || is_managed_email(input.get("email")) {
                return Err(ApiError::validation(
                    "a superuser needs only an email and a password, and may not use the managed email",
                ));
            }
            *detail = Some(json!({"fields": ["email", "password"]}));
            let value = native
                .call(Method::POST, &base, Some(token), Some(Value::Object(input)))
                .await?;
            if value["id"].as_str().is_none() || value["id"] == managed.id {
                return Err(failed());
            }
            *detail = Some(json!({
                "record_id": value["id"], "email": value["email"],
                "fields": ["email", "password"],
            }));
            Ok((StatusCode::CREATED, Json(superuser_fields(&value, managed))).into_response())
        }
        (&Method::PATCH | &Method::DELETE, Some(record)) => {
            // Read first: the audit names the account, and a missing or managed record
            // answers 404 before anything changes.
            let existing = native
                .call(Method::GET, &format!("{base}/{record}"), Some(token), None)
                .await?;
            let mut changed = Vec::new();
            let mut input = input;
            if let Some(input) = &mut input {
                changed = input.keys().cloned().collect();
                if input.get("revoke_tokens") == Some(&Value::Bool(true)) && input.len() == 1 {
                    input.clear();
                    input.insert("tokenKey".into(), json!(crypto::random_hex::<24>()));
                } else {
                    let fields = BTreeSet::from(["email".to_owned()]);
                    validate_record(input, &fields, true, false, false)?;
                    if is_managed_email(input.get("email")) {
                        return Err(ApiError::validation(
                            "a superuser may not use the managed email",
                        ));
                    }
                }
            }
            *detail = Some(json!({
                "record_id": record, "email": existing["email"], "fields": changed,
            }));
            native
                .call(
                    method.clone(),
                    &format!("{base}/{record}"),
                    Some(token),
                    input.map(Value::Object),
                )
                .await?;
            Ok(StatusCode::NO_CONTENT.into_response())
        }
        _ => Err(ApiError::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "method_not_allowed",
            "method is unavailable for this operation",
        )),
    }
}

struct Native<'a> {
    p: &'a Platform,
    port: u16,
    caller: &'a Caller,
    app: &'a str,
    generation: usize,
}

impl Native<'_> {
    async fn call(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> Result<Value, ApiError> {
        self.call_inner(method, path, token, body, false).await
    }

    async fn call_record(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> Result<Value, ApiError> {
        self.call_inner(method, path, token, body, true).await
    }

    async fn call_inner(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
        record_errors: bool,
    ) -> Result<Value, ApiError> {
        if let Caller::App { key_id, .. } | Caller::Apps { key_id, .. } = self.caller {
            let key_id = key_id.clone();
            let app = self.app.to_string();
            let key = self
                .p
                .db
                .run(move |c| {
                    let key = db::key_by_id(c, &key_id)?;
                    let scoped = match &key {
                        Some(k) => db::key_app_permission(c, k, &app)?.is_some(),
                        None => false,
                    };
                    Ok::<_, rusqlite::Error>(key.filter(|_| scoped))
                })
                .await?
                .ok_or_else(|| key_error(db::KeyError::Invalid))?;
            key.check_active().map_err(key_error)?;
        }
        if self.p.existing_runtime(self.app).is_none_or(|rt| {
            rt.generation.load(std::sync::atomic::Ordering::Acquire) != self.generation
        }) {
            return Err(failed());
        }
        let mut request = self
            .p
            .client
            .request(method, format!("http://127.0.0.1:{}{path}", self.port))
            .timeout(NATIVE_TIMEOUT);
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        if let Some(body) = body {
            request = request.json(&body);
        }
        let mut response = request.send().await.map_err(|_| {
            if record_errors {
                connection_failed()
            } else {
                failed()
            }
        })?;
        match response.status() {
            StatusCode::NO_CONTENT => return Ok(Value::Null),
            StatusCode::OK | StatusCode::CREATED => {}
            StatusCode::UNAUTHORIZED
            | StatusCode::BAD_REQUEST
            | StatusCode::UNPROCESSABLE_ENTITY
                if token.is_none() =>
            {
                return Err(if record_errors {
                    identity_unavailable()
                } else {
                    failed()
                });
            }
            StatusCode::UNAUTHORIZED => {
                // D114: a rejected cached token is dropped so the next call signs in afresh.
                if let Some(rt) = self.p.existing_runtime(self.app) {
                    *rt.pb_token.lock().unwrap() = None;
                }
                return Err(if record_errors {
                    identity_unavailable()
                } else {
                    failed()
                });
            }
            StatusCode::NOT_FOUND => {
                return Err(ApiError::new(
                    StatusCode::NOT_FOUND,
                    "not_found",
                    "the PocketBase resource was not found",
                ));
            }
            StatusCode::TOO_MANY_REQUESTS => {
                // D114: PocketBase's own rate limit refused the request; nothing was applied.
                let wait = response
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse::<u32>().ok())
                    .map_or(3, |v| v.clamp(1, 60));
                return Err(unavailable(
                    "rate_limited",
                    "PocketBase's rate limit refused the request; wait and retry",
                )
                .header("Retry-After", wait.to_string()));
            }
            StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => {
                return Err(ApiError::validation(
                    "PocketBase rejected the requested operation",
                ));
            }
            _ => {
                return Err(if record_errors {
                    unavailable(
                        "pocketbase_request_failed",
                        "PocketBase could not complete the operation; check app logs before retrying",
                    )
                } else {
                    failed()
                });
            }
        }
        let mut data = Zeroizing::new(Vec::new());
        while let Some(chunk) = response.chunk().await.map_err(|_| {
            if record_errors {
                connection_failed()
            } else {
                failed()
            }
        })? {
            if data.len() + chunk.len() > MAX_NATIVE_BODY {
                return Err(if record_errors {
                    unavailable(
                        "pocketbase_response_invalid",
                        "PocketBase returned an oversized response; check app logs before retrying",
                    )
                } else {
                    failed()
                });
            }
            data.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&data).map_err(|_| {
            if record_errors {
                unavailable(
                    "pocketbase_response_invalid",
                    "PocketBase returned an invalid response; check app logs before retrying",
                )
            } else {
                failed()
            }
        })
    }
}

async fn account_collections(native: &Native<'_>, token: &str) -> Result<Response, ApiError> {
    let mut items = Vec::new();
    for page in 1..=100 {
        let path = format!(
            "/api/collections?filter=type%3D%27auth%27%26%26system%3Dfalse&perPage=25&page={page}&sort=id"
        );
        let result = native.call(Method::GET, &path, Some(token), None).await?;
        let schemas = result["items"].as_array().ok_or_else(failed)?;
        for schema in schemas {
            let Some(id) = schema["id"].as_str().filter(|id| identifier(id)) else {
                continue;
            };
            let allowed = collection_fields(id, None, schema, true)?;
            let mut fields = Vec::new();
            for field in schema["fields"].as_array().ok_or_else(failed)? {
                let Some(name) = field["name"]
                    .as_str()
                    .filter(|name| allowed.contains(*name))
                else {
                    continue;
                };
                let mut spec =
                    json!({"name":name,"type":field["type"],"required":field["required"] == true});
                if field["type"] == "select" {
                    spec["values"] = field["values"].clone();
                }
                fields.push(spec);
            }
            items.push(json!({"id":id,"name":schema["name"],"fields":fields}));
        }
        if schemas.len() < 25 {
            return Ok(Json(json!({"items":items})).into_response());
        }
    }
    Err(failed())
}

fn collection_fields(
    collection: &str,
    allowed: Option<&BTreeSet<String>>,
    schema: &Value,
    accounts: bool,
) -> Result<BTreeSet<String>, ApiError> {
    let expected_type = if allowed.is_some() { "base" } else { "auth" };
    if schema["id"] != collection || schema["type"] != expected_type || schema["system"] != false {
        return Err(ApiError::forbidden_scope());
    }
    let scalar_type = |field: &Value| match field["type"].as_str() {
        Some("text" | "number" | "bool" | "date" | "email" | "url") => true,
        Some("select") => field["maxSelect"] == 1,
        _ => false,
    };
    if accounts {
        // Stock PocketBase validates the values; the gateway only bounds which
        // fields exist: the schema's visible, non-system scalar fields.
        let fields = schema["fields"].as_array().ok_or_else(failed)?;
        let mut names: BTreeSet<String> = ["email", "verified", "emailVisibility"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        for field in fields {
            if let Some(name) = field["name"].as_str()
                && field["hidden"] == false
                && field["system"] == false
                && scalar_type(field)
                && field_name(name)
            {
                names.insert(name.to_owned());
            }
        }
        return Ok(names);
    }
    let Some(allowed) = allowed else {
        return Ok(["email", "name", "verified"]
            .into_iter()
            .map(str::to_owned)
            .collect());
    };
    let fields = schema["fields"].as_array().ok_or_else(failed)?;
    let valid = allowed.iter().all(|name| {
        fields.iter().any(|field| {
            field["name"] == name.as_str()
                && field["hidden"] == false
                && field["system"] == false
                && scalar_type(field)
        })
    });
    if !valid {
        return Err(ApiError::forbidden_scope());
    }
    Ok(allowed.clone())
}

fn scalar(value: &Value) -> bool {
    matches!(value, Value::Bool(_) | Value::Number(_) | Value::Null)
        || value.as_str().is_some_and(|text| text.len() <= 4096)
}

fn validate_record(
    input: &mut Map<String, Value>,
    fields: &BTreeSet<String>,
    users: bool,
    custom: bool,
    create: bool,
) -> Result<(), ApiError> {
    if input.is_empty()
        || input.iter().any(|(field, value)| {
            !(fields.contains(field) || users && field == "password") || !scalar(value)
        })
    {
        return Err(ApiError::validation(
            "record body contains fields outside the operation allowlist",
        ));
    }
    if users {
        for (field, value) in input.iter() {
            let valid = match field.as_str() {
                "email" => value
                    .as_str()
                    .is_some_and(|v| crate::validate::email(v).is_ok()),
                "password" => value
                    .as_str()
                    .is_some_and(|v| crate::validate::superuser_password(v).is_ok()),
                "name" if !custom => value.as_str().is_some_and(|v| v.len() <= 255),
                "verified" | "emailVisibility" => value.is_boolean(),
                // Schema-defined fields: PocketBase's own validation decides.
                _ => custom,
            };
            if !valid {
                return Err(ApiError::validation("invalid ordinary user field"));
            }
        }
        if create && !(input.contains_key("email") && input.contains_key("password")) {
            return Err(ApiError::validation(
                "user creation requires email and password",
            ));
        }
        if let Some(password) = input.get("password").cloned() {
            input.insert("passwordConfirm".into(), password);
        }
    }
    Ok(())
}

fn project_record(record: &Value, fields: &BTreeSet<String>) -> Value {
    Value::Object(
        record
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(key, value)| (key.as_str() == "id" || fields.contains(*key)) && scalar(value))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    )
}

const SMTP_FIELDS: &[&str] = &[
    "enabled",
    "host",
    "port",
    "username",
    "authMethod",
    "tls",
    "localName",
];

fn validate_settings(mut input: Map<String, Value>) -> Result<Value, ApiError> {
    let invalid = || ApiError::validation("invalid or unsupported PocketBase settings");
    let mut result = Map::new();
    if let Some(name) = input.remove("appName") {
        if name
            .as_str()
            .is_none_or(|name| name.trim().is_empty() || name.len() > 100)
        {
            return Err(invalid());
        }
        result.insert("meta".into(), json!({"appName":name}));
    }
    if let Some(smtp) = input.remove("smtp") {
        let smtp = smtp
            .as_object()
            .filter(|map| !map.is_empty())
            .ok_or_else(invalid)?;
        for (name, value) in smtp {
            let valid = match name.as_str() {
                "enabled" | "tls" => value.is_boolean(),
                "port" => value.as_u64().is_some_and(|p| (1..=65535).contains(&p)),
                "authMethod" => matches!(value.as_str(), Some("PLAIN" | "LOGIN")),
                "host" | "username" | "localName" | "password" => value
                    .as_str()
                    .is_some_and(|s| s.len() <= 256 && !s.contains(char::is_control)),
                _ => false,
            };
            if !valid {
                return Err(invalid());
            }
        }
        if ["host", "port", "username", "authMethod", "tls", "localName"]
            .iter()
            .any(|field| smtp.contains_key(*field))
            && !smtp.contains_key("password")
        {
            return Err(ApiError::validation(
                "changing SMTP connection settings requires an explicit password value",
            ));
        }
        result.insert("smtp".into(), Value::Object(smtp.clone()));
    }
    if !input.is_empty() || result.is_empty() {
        return Err(invalid());
    }
    Ok(Value::Object(result))
}

fn project_settings(settings: &Value) -> Value {
    let smtp: Map<_, _> = SMTP_FIELDS
        .iter()
        .filter_map(|field| {
            let value = settings["smtp"].get(field)?;
            scalar(value).then(|| ((*field).into(), value.clone()))
        })
        .collect();
    json!({"appName":settings["meta"]["appName"].as_str().unwrap_or(""),"smtp":smtp})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uncertain_write_guidance_is_write_only() {
        let connection = connection_failed;
        let read = record_native_error(&Method::GET, connection());
        assert_eq!(
            read.details.as_deref().unwrap()["reason"],
            "pocketbase_connection_failed"
        );
        assert!(read.message.contains("retry reads"));

        let write = record_native_error(&Method::PATCH, connection());
        assert_eq!(
            write.details.as_deref().unwrap()["reason"],
            "write_outcome_unknown"
        );
        assert!(
            write
                .message
                .contains("read the record to check its outcome")
        );

        let startup = record_native_error(&Method::POST, record_worker_unavailable());
        assert_eq!(
            startup.details.as_deref().unwrap()["reason"],
            "worker_unavailable"
        );
    }

    // D74: a generated identity is `<PROCESS_TITLE>-managed-<32 hex>@<domain>`, a 15
    // character native record ID, and never repeats another identity's values.
    #[test]
    fn generated_identity_has_the_managed_email_shape() {
        let identity = Identity::new();
        let local = identity
            .email
            .strip_suffix(&format!("@{}", crate::naming::MANAGED_IDENTITY_DOMAIN))
            .expect("managed domain");
        let suffix = local
            .strip_prefix(&format!("{}-managed-", crate::naming::PROCESS_TITLE))
            .expect("managed prefix");
        assert_eq!(suffix.len(), 32);
        assert!(
            suffix
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
        crate::validate::email(&identity.email).expect("a valid email address");
        assert_eq!(identity.id.len(), 15);
        assert!(identifier(&identity.id));

        let other = Identity::new();
        assert_ne!(other.email, identity.email);
        assert_ne!(other.id, identity.id);
        assert_ne!(other.password, identity.password);
        assert_ne!(other.settings_key, identity.settings_key);
    }
}
