//! Platform DB: one SQLite file, durable transactions, explicit forward-only
//! migrations (spec §1). All SQL lives here. Functions take a plain
//! `&mut Connection` so they are testable without the async wrapper.

use crate::validate::{self, HostnameError};
use anyhow::{Result, bail};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};

/// Ordered, append-only. `PRAGMA user_version` is the number applied.
const MIGRATIONS: &[&str] = &[
    // 1: Phase 1 schema.
    "
    CREATE TABLE meta (key TEXT PRIMARY KEY, value BLOB NOT NULL) STRICT;
    CREATE TABLE host_settings (
        name TEXT PRIMARY KEY, value TEXT NOT NULL, updated_at TEXT NOT NULL
    ) STRICT;
    CREATE TABLE apps (
        id TEXT PRIMARY KEY,
        hostname TEXT NOT NULL UNIQUE,
        port INTEGER NOT NULL UNIQUE CHECK (port BETWEEN 1024 AND 65535),
        lifecycle TEXT NOT NULL CHECK (lifecycle IN ('undeployed','deployed','maintenance','deleting')),
        health TEXT NOT NULL DEFAULT 'unknown' CHECK (health IN ('ok','start_failed','unknown')),
        active_version TEXT,
        created_at TEXT NOT NULL,
        CHECK (lifecycle <> 'undeployed' OR active_version IS NULL)
    ) STRICT;
    CREATE TABLE app_variables (
        app_id TEXT NOT NULL REFERENCES apps(id) ON DELETE CASCADE,
        name TEXT NOT NULL,
        value TEXT,
        sealed BLOB,
        secret INTEGER NOT NULL CHECK (secret IN (0,1)),
        updated_at TEXT NOT NULL,
        PRIMARY KEY (app_id, name),
        CHECK ((secret = 1 AND sealed IS NOT NULL AND value IS NULL)
            OR (secret = 0 AND sealed IS NULL AND value IS NOT NULL))
    ) STRICT;
    CREATE TABLE keys (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        token_hash TEXT NOT NULL UNIQUE,
        scope_type TEXT NOT NULL CHECK (scope_type IN ('host','app')),
        app_id TEXT REFERENCES apps(id) ON DELETE CASCADE,
        created_at TEXT NOT NULL,
        expires_at TEXT,
        revoked_at TEXT,
        last_used_at TEXT,
        CHECK ((scope_type = 'host' AND app_id IS NULL) OR (scope_type = 'app' AND app_id IS NOT NULL))
    ) STRICT;
    CREATE INDEX keys_app ON keys(app_id);
    ",
    // 2: Phase 2 releases and the activation intent / last outcome (D13, D20).
    "
    CREATE TABLE releases (
        app_id TEXT NOT NULL REFERENCES apps(id) ON DELETE CASCADE,
        version TEXT NOT NULL,
        content_hash TEXT NOT NULL CHECK (content_hash LIKE 'sha256:%'),
        size_bytes INTEGER NOT NULL CHECK (size_bytes >= 0),
        manifest TEXT NOT NULL,
        uploaded_at TEXT NOT NULL,
        PRIMARY KEY (app_id, version)
    ) STRICT;
    ALTER TABLE apps ADD COLUMN activation_intent TEXT;
    ALTER TABLE apps ADD COLUMN last_activation TEXT;
    ",
    // 3: Phase 4 scheduled-job discovery per app (D36); removed with the app.
    "
    CREATE TABLE cron_schedules (
        app_id TEXT PRIMARY KEY REFERENCES apps(id) ON DELETE CASCADE,
        version TEXT NOT NULL,
        jobs TEXT NOT NULL,
        status TEXT NOT NULL CHECK (status IN ('unknown','none','scheduled','fallback')),
        reason TEXT,
        updated_at TEXT NOT NULL
    ) STRICT;
    ",
    // 4: Phase 7 dashboard sessions (D10). Only the token hash is stored; a session
    // disappears with the key it was made from.
    "
    CREATE TABLE sessions (
        id TEXT PRIMARY KEY,
        token_hash TEXT NOT NULL UNIQUE,
        key_id TEXT NOT NULL REFERENCES keys(id) ON DELETE CASCADE,
        created_at TEXT NOT NULL,
        expires_at TEXT NOT NULL,
        last_seen_at TEXT NOT NULL
    ) STRICT;
    CREATE INDEX sessions_key ON sessions(key_id);
    ",
    // 5: Phase 6 host notification settings (D41). The whole settings object
    // (channels incl. credentials, event selection) is one sealed blob.
    "
    CREATE TABLE notification_settings (
        singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
        sealed BLOB NOT NULL,
        updated_at TEXT NOT NULL
    ) STRICT;
    ",
    // 6: D42, legacy app keys retain the deployment bundle.
    "
    ALTER TABLE keys ADD COLUMN app_permissions INTEGER NOT NULL DEFAULT 0 CHECK (app_permissions BETWEEN 0 AND 63);
    UPDATE keys SET app_permissions=1 WHERE app_id IS NOT NULL;
    CREATE TABLE delegated_admin (
        app_id TEXT PRIMARY KEY REFERENCES apps(id) ON DELETE CASCADE,
        identity BLOB NOT NULL,
        policy TEXT
    ) STRICT;
    ",
    // 7: D49 per-app Linux identity (uid = gid). Existing rows are assigned at startup
    // (`assign_missing_uids`) from the never-reused counter in `meta`.
    "
    ALTER TABLE apps ADD COLUMN uid INTEGER CHECK (uid IS NULL OR uid BETWEEN 30000 AND 59999);
    CREATE UNIQUE INDEX apps_uid ON apps(uid);
    ",
];

pub fn open(path: &Path) -> Result<Connection> {
    let mut c = Connection::open(path)?;
    c.pragma_update(None, "journal_mode", "WAL")?;
    c.pragma_update(None, "synchronous", "FULL")?;
    c.pragma_update(None, "foreign_keys", "ON")?;
    c.busy_timeout(std::time::Duration::from_secs(5))?;
    migrate(&mut c)?;
    Ok(c)
}

pub fn migrate(c: &mut Connection) -> Result<()> {
    let applied: usize = c.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if applied > MIGRATIONS.len() {
        bail!(
            "the platform DB is at schema version {applied} but this build only knows {}; \
             refusing to run an older build against newer data",
            MIGRATIONS.len()
        );
    }
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(applied) {
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", i + 1)?;
        tx.commit()?;
    }
    Ok(())
}

/// Async-friendly handle: one connection behind a mutex, used from `spawn_blocking`.
#[derive(Clone)]
pub struct Db(Arc<Mutex<Connection>>);

impl Db {
    pub fn new(c: Connection) -> Db {
        Db(Arc::new(Mutex::new(c)))
    }
    pub async fn run<R: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Connection) -> R + Send + 'static,
    ) -> R {
        let inner = self.0.clone();
        tokio::task::spawn_blocking(move || {
            let mut guard = inner.lock().unwrap_or_else(|p| p.into_inner());
            f(&mut guard)
        })
        .await
        .expect("database task panicked")
    }
    /// For startup code and tests, outside the runtime.
    pub fn with<R>(&self, f: impl FnOnce(&mut Connection) -> R) -> R {
        let mut guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        f(&mut guard)
    }
}

pub fn now() -> OffsetDateTime {
    OffsetDateTime::now_utc()
        .replace_nanosecond(0)
        .expect("valid nanosecond")
}
pub fn fmt(t: OffsetDateTime) -> String {
    t.format(&Rfc3339).expect("RFC 3339 formatting")
}
pub fn now_string() -> String {
    fmt(now())
}
pub fn parse_time(s: &str) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(s, &Rfc3339).ok()
}
pub fn ten_years() -> Duration {
    Duration::days(3653)
}

// ---------------------------------------------------------------- meta

pub fn meta_get(c: &Connection, key: &str) -> rusqlite::Result<Option<Vec<u8>>> {
    c.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
        .optional()
}
pub fn meta_set(c: &Connection, key: &str, value: &[u8]) -> rusqlite::Result<()> {
    c.execute("INSERT INTO meta(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value", params![key, value])?;
    Ok(())
}

/// True when the DB holds anything the encryption key protects.
pub fn secrets_exist(c: &Connection) -> rusqlite::Result<bool> {
    if meta_get(c, "key_check")?.is_some() {
        return Ok(true);
    }
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM app_variables WHERE secret = 1)
         OR EXISTS(SELECT 1 FROM notification_settings)",
        [],
        |r| r.get(0),
    )
}

// ---------------------------------------------------------------- keys

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyRow {
    pub id: String,
    pub name: String,
    pub token_hash: String,
    pub scope_type: String,
    pub app_id: Option<String>,
    pub created_at: String,
    pub expires_at: Option<String>,
    pub revoked_at: Option<String>,
    pub last_used_at: Option<String>,
    pub app_permissions: u8,
}

#[derive(Debug, PartialEq, Eq)]
pub enum KeyError {
    Invalid,
    Revoked,
    Expired,
}

impl KeyRow {
    pub fn check_active(&self) -> Result<(), KeyError> {
        if self.revoked_at.is_some() {
            return Err(KeyError::Revoked);
        }
        if let Some(exp) = &self.expires_at
            && parse_time(exp).is_none_or(|t| t <= now())
        {
            return Err(KeyError::Expired);
        }
        Ok(())
    }
}

const KEY_COLS: &str = "id,name,token_hash,scope_type,app_id,created_at,expires_at,revoked_at,last_used_at,app_permissions";

fn key_row(r: &rusqlite::Row) -> rusqlite::Result<KeyRow> {
    Ok(KeyRow {
        id: r.get(0)?,
        name: r.get(1)?,
        token_hash: r.get(2)?,
        scope_type: r.get(3)?,
        app_id: r.get(4)?,
        created_at: r.get(5)?,
        expires_at: r.get(6)?,
        revoked_at: r.get(7)?,
        last_used_at: r.get(8)?,
        app_permissions: r.get(9)?,
    })
}

pub fn bootstrap_done(c: &Connection) -> rusqlite::Result<bool> {
    Ok(meta_get(c, "bootstrap_done")?.is_some())
}

/// True when any key row exists (live or an audit stub): the API is authenticatable, so
/// anonymous callers get `401 unauthorized` rather than `503 not_bootstrapped` (D3, D45).
pub fn any_key(c: &Connection) -> rusqlite::Result<bool> {
    c.query_row("SELECT EXISTS(SELECT 1 FROM keys)", [], |r| r.get(0))
}

/// D3: register the operator-supplied key exactly once, ever.
pub fn bootstrap(c: &mut Connection, token_hash: &str, key_id: &str) -> rusqlite::Result<bool> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if meta_get(&tx, "bootstrap_done")?.is_some() {
        return Ok(false);
    }
    tx.execute(
        "INSERT INTO keys(id,name,token_hash,scope_type,created_at) VALUES(?1,'bootstrap',?2,'host',?3)",
        params![key_id, token_hash, now_string()],
    )?;
    meta_set(&tx, "bootstrap_done", b"1")?;
    tx.commit()?;
    Ok(true)
}

/// D45: the name of the host key the management-key variable owns. It is visible in
/// `GET /keys` like any other key name; the value is never stored, only its hash.
pub const MANAGEMENT_KEY_NAME: &str = "management";
/// Meta row holding the id of that key, so a start knows which row it owns.
const MANAGEMENT_KEY_META: &str = "management_key";

/// D45: the id of the row the management-key variable owns, if it has been applied. A
/// supplied key is not revocable through the API: the next start would re-apply it anyway.
pub fn supplied_key_id(c: &Connection) -> rusqlite::Result<Option<String>> {
    Ok(meta_get(c, MANAGEMENT_KEY_META)?.and_then(|v| String::from_utf8(v).ok()))
}

/// True when `id` is the row the management-key variable owns (D45).
pub fn is_supplied_key(c: &Connection, id: &str) -> rusqlite::Result<bool> {
    Ok(supplied_key_id(c)?.as_deref() == Some(id))
}

/// D45: stop owning the row when the variable is unset. The row itself is left in place
/// as an ordinary host key (`GET /keys` stops marking it `supplied`, and it becomes
/// revocable again); only the pointer that made it environment-supplied goes away.
pub fn release_management_key(c: &Connection) -> rusqlite::Result<bool> {
    Ok(c.execute("DELETE FROM meta WHERE key = ?1", [MANAGEMENT_KEY_META])? > 0)
}

#[derive(Debug, PartialEq, Eq)]
pub enum ManagementKeyOutcome {
    /// A key row was created for the configured value.
    Created { id: String },
    /// The row this variable owns now carries the configured value (or was restored).
    Applied { id: String },
    /// The row already carries the configured value; nothing was written.
    Unchanged { id: String },
    /// The value is the token of a key this variable does not own: refuse, change nothing.
    Collision { id: String, name: String },
}

/// D45: apply the operator-configured management key on every start. Only the one row
/// this variable owns is touched: the value, its revocation/temporary-expiry state and
/// its own sessions (D10). Independently issued host and app keys are never modified and
/// no app permission, encryption state or other key material changes.
pub fn apply_management_key(
    c: &mut Connection,
    token_hash: &str,
    new_id: &str,
) -> rusqlite::Result<ManagementKeyOutcome> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let owned: Option<String> = match meta_get(&tx, MANAGEMENT_KEY_META)? {
        Some(v) => String::from_utf8(v).ok(),
        None => None,
    };
    // A token hash is unique: either it is our row already, or the value collides with a
    // key the operator manages through the API. Refuse rather than shadow or repurpose it.
    if let Some(other) = key_by_hash(&tx, token_hash)? {
        if owned.as_deref() != Some(other.id.as_str()) {
            return Ok(ManagementKeyOutcome::Collision {
                id: other.id,
                name: other.name,
            });
        }
        if other.revoked_at.is_none()
            && other.expires_at.is_none()
            && other.scope_type == "host"
            && other.name == MANAGEMENT_KEY_NAME
        {
            return Ok(ManagementKeyOutcome::Unchanged { id: other.id });
        }
        tx.execute(
            "UPDATE keys SET revoked_at=NULL, expires_at=NULL, scope_type='host', app_id=NULL, name=?2 WHERE id=?1",
            params![other.id, MANAGEMENT_KEY_NAME],
        )?;
        let id = other.id;
        tx.commit()?;
        return Ok(ManagementKeyOutcome::Applied { id });
    }
    match owned {
        Some(id) => {
            if key_by_id(&tx, &id)?.is_some() {
                // A different configured value replaces this row's only credential. Sessions
                // minted from the previous value do not survive the change (D10).
                tx.execute(
                    "UPDATE keys SET token_hash=?2, revoked_at=NULL, expires_at=NULL, scope_type='host', app_id=NULL, name=?3 WHERE id=?1",
                    params![id, token_hash, MANAGEMENT_KEY_NAME],
                )?;
                tx.execute("DELETE FROM sessions WHERE key_id=?1", [&id])?;
            } else {
                // The row is gone (deleted with its app, or removed out of band); recreate
                // it under the id this variable owns so the meta row stays valid.
                insert_management_key(&tx, &id, token_hash)?;
                tx.commit()?;
                return Ok(ManagementKeyOutcome::Created { id });
            }
            tx.commit()?;
            Ok(ManagementKeyOutcome::Applied { id })
        }
        None => {
            insert_management_key(&tx, new_id, token_hash)?;
            tx.commit()?;
            Ok(ManagementKeyOutcome::Created {
                id: new_id.to_string(),
            })
        }
    }
}

fn insert_management_key(tx: &Transaction, id: &str, token_hash: &str) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO keys(id,name,token_hash,scope_type,created_at) VALUES(?1,?2,?3,'host',?4)",
        params![id, MANAGEMENT_KEY_NAME, token_hash, now_string()],
    )?;
    meta_set(tx, MANAGEMENT_KEY_META, id.as_bytes())?;
    Ok(())
}

pub fn insert_key(c: &mut Connection, k: &KeyRow) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO keys(id,name,token_hash,scope_type,app_id,created_at,expires_at,app_permissions) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
        params![k.id, k.name, k.token_hash, k.scope_type, k.app_id, k.created_at, k.expires_at, k.app_permissions],
    )?;
    Ok(())
}

pub fn key_by_hash(c: &Connection, hash: &str) -> rusqlite::Result<Option<KeyRow>> {
    c.query_row(
        &format!("SELECT {KEY_COLS} FROM keys WHERE token_hash = ?1"),
        [hash],
        key_row,
    )
    .optional()
}

pub fn key_by_id(c: &Connection, id: &str) -> rusqlite::Result<Option<KeyRow>> {
    c.query_row(
        &format!("SELECT {KEY_COLS} FROM keys WHERE id = ?1"),
        [id],
        key_row,
    )
    .optional()
}

pub fn list_keys(c: &Connection, app: Option<&str>) -> rusqlite::Result<Vec<KeyRow>> {
    let mut stmt = c.prepare(&format!(
        "SELECT {KEY_COLS} FROM keys WHERE (?1 IS NULL OR app_id = ?1) ORDER BY created_at, id"
    ))?;
    stmt.query_map([app], key_row)?.collect()
}

pub fn touch_key(c: &Connection, id: &str, at: &str) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE keys SET last_used_at = ?2 WHERE id = ?1",
        params![id, at],
    )?;
    Ok(())
}

// ---------------------------------------------------------------- sessions (D10)

#[derive(Debug, Clone)]
pub struct SessionRow {
    pub id: String,
    pub key: KeyRow,
    pub created_at: String,
    pub expires_at: String,
    pub last_seen_at: String,
}

pub fn insert_session(
    c: &Connection,
    id: &str,
    token_hash: &str,
    key_id: &str,
    expires_at: &str,
) -> rusqlite::Result<()> {
    let stamp = now_string();
    // Expired rows are only garbage; clear them as new sessions arrive.
    let idle_cutoff = fmt(now() - Duration::seconds(crate::sessions::IDLE_TIMEOUT_SECONDS));
    c.execute(
        "DELETE FROM sessions WHERE expires_at <= ?1 OR last_seen_at <= ?2",
        params![stamp, idle_cutoff],
    )?;
    c.execute(
        "INSERT INTO sessions(id,token_hash,key_id,created_at,expires_at,last_seen_at) VALUES(?1,?2,?3,?4,?5,?4)",
        params![id, token_hash, key_id, stamp, expires_at],
    )?;
    Ok(())
}

pub fn session_by_hash(c: &Connection, hash: &str) -> rusqlite::Result<Option<SessionRow>> {
    let Some((id, key_id, created_at, expires_at, last_seen_at)) = c
        .query_row(
            "SELECT id,key_id,created_at,expires_at,last_seen_at FROM sessions WHERE token_hash = ?1",
            [hash],
            |r| Ok((r.get(0)?, r.get::<_, String>(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?
    else {
        return Ok(None);
    };
    Ok(key_by_id(c, &key_id)?.map(|key| SessionRow {
        id,
        key,
        created_at,
        expires_at,
        last_seen_at,
    }))
}

pub fn touch_session(c: &Connection, id: &str, at: &str) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE sessions SET last_seen_at = ?2 WHERE id = ?1",
        params![id, at],
    )?;
    Ok(())
}

pub fn delete_session(c: &Connection, id: &str) -> rusqlite::Result<()> {
    c.execute("DELETE FROM sessions WHERE id = ?1", [id])?;
    Ok(())
}

pub enum RevokeOutcome {
    Revoked(Box<KeyRow>),
    NotFound,
    LastHostKey,
    /// D45: the configured management key's row; the variable would re-apply it on the
    /// next start, so revoking it is refused rather than silently undone.
    Supplied,
}

/// D3/D4: immediate, idempotent, and never the last live non-expiring host key.
pub fn revoke_key(c: &mut Connection, id: &str) -> rusqlite::Result<RevokeOutcome> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let Some(key) = key_by_id(&tx, id)? else {
        return Ok(RevokeOutcome::NotFound);
    };
    if key.revoked_at.is_some() {
        return Ok(RevokeOutcome::Revoked(Box::new(key)));
    }
    if is_supplied_key(&tx, &key.id)? {
        return Ok(RevokeOutcome::Supplied);
    }
    if key.scope_type == "host" && key.expires_at.is_none() {
        let live: i64 = tx.query_row(
            "SELECT COUNT(*) FROM keys WHERE scope_type='host' AND revoked_at IS NULL AND expires_at IS NULL",
            [],
            |r| r.get(0),
        )?;
        if live <= 1 {
            return Ok(RevokeOutcome::LastHostKey);
        }
    }
    tx.execute(
        "UPDATE keys SET revoked_at = ?2 WHERE id = ?1",
        params![id, now_string()],
    )?;
    // D10: a session dies with its key.
    tx.execute("DELETE FROM sessions WHERE key_id = ?1", [id])?;
    let key = key_by_id(&tx, id)?.expect("row exists");
    tx.commit()?;
    Ok(RevokeOutcome::Revoked(Box::new(key)))
}

// ---------------------------------------------------------------- host settings

pub const DEFAULT_MAX_WORKERS: i64 = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostSettings {
    pub base_domain: Option<String>,
    pub max_active_workers: i64,
    /// D32: free bytes that uploads and activations must leave on the data filesystem.
    pub storage_floor_bytes: u64,
    /// D31: per-app log bounds.
    pub log_max_bytes: u64,
    pub log_max_age_days: u64,
}

pub fn host_settings(c: &Connection) -> rusqlite::Result<HostSettings> {
    let get = |name: &str| -> rusqlite::Result<Option<String>> {
        c.query_row(
            "SELECT value FROM host_settings WHERE name = ?1",
            [name],
            |r| r.get(0),
        )
        .optional()
    };
    Ok(HostSettings {
        base_domain: get("base_domain")?,
        max_active_workers: get("max_active_workers")?
            .and_then(|v| v.parse().ok())
            .unwrap_or(DEFAULT_MAX_WORKERS),
        storage_floor_bytes: get("storage_floor_bytes")?
            .and_then(|v| v.parse().ok())
            .unwrap_or(crate::platform::DEFAULT_STORAGE_FLOOR_BYTES),
        log_max_bytes: get("log_max_bytes")?
            .and_then(|v| v.parse().ok())
            .unwrap_or(crate::logs::DEFAULT_MAX_BYTES),
        log_max_age_days: get("log_max_age_days")?
            .and_then(|v| v.parse().ok())
            .unwrap_or(crate::logs::DEFAULT_MAX_AGE_DAYS),
    })
}

fn put_setting(tx: &Transaction, name: &str, value: Option<&str>) -> rusqlite::Result<()> {
    match value {
        Some(v) => tx.execute(
            "INSERT INTO host_settings(name,value,updated_at) VALUES(?1,?2,?3)
             ON CONFLICT(name) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
            params![name, v, now_string()],
        )?,
        None => tx.execute("DELETE FROM host_settings WHERE name = ?1", [name])?,
    };
    Ok(())
}

pub struct SettingsPatch {
    /// `Some(None)` unsets, `Some(Some(d))` sets (already normalised).
    pub base_domain: Option<Option<String>>,
    pub max_active_workers: Option<i64>,
    pub storage_floor_bytes: Option<u64>,
    pub log_max_bytes: Option<u64>,
    pub log_max_age_days: Option<u64>,
}

pub enum SettingsError {
    /// D2: apps whose hostname would be invalid, duplicated or equal to the management host,
    /// or apps that still use a `#` template when the base domain is unset.
    HostnameConflict {
        apps: Vec<String>,
        reason: &'static str,
    },
    Db(rusqlite::Error),
}
impl From<rusqlite::Error> for SettingsError {
    fn from(e: rusqlite::Error) -> Self {
        SettingsError::Db(e)
    }
}

/// D2: re-resolve every `#` template in one transaction; commit all or nothing.
pub fn update_host_settings(
    c: &mut Connection,
    patch: &SettingsPatch,
    management_host: &str,
) -> Result<HostSettings, SettingsError> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if let Some(new_base) = &patch.base_domain {
        let apps = apps_with_templates(&tx)?;
        let mut resolved: Vec<(String, String)> = Vec::new();
        let mut conflicts: Vec<String> = Vec::new();
        let mut reason = "hostname_invalid";
        for (id, template) in &apps {
            let want = match validate::resolve_hostname(template, new_base.as_deref()) {
                Ok((_, host)) => host,
                Err(HostnameError::BaseDomainUnset) => {
                    conflicts.push(id.clone());
                    reason = "base_domain_in_use";
                    continue;
                }
                Err(HostnameError::Invalid(_)) => {
                    conflicts.push(id.clone());
                    continue;
                }
            };
            if want == management_host {
                conflicts.push(id.clone());
                reason = "management_host";
                continue;
            }
            resolved.push((id.clone(), want));
        }
        if conflicts.is_empty() {
            let mut seen = std::collections::HashMap::new();
            for (id, host) in &resolved {
                if let Some(other) = seen.insert(host.clone(), id.clone()) {
                    conflicts.extend([other, id.clone()]);
                    reason = "hostname_taken";
                }
            }
            // Explicit-FQDN apps keep their name; a template must not land on one of them.
            let mut stmt = tx.prepare(
                "SELECT a.id, a.hostname FROM apps a JOIN app_variables v
                   ON v.app_id = a.id AND v.name = 'PLATFORM_HOSTNAME' AND v.value NOT LIKE '%.#'",
            )?;
            for row in
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            {
                let (id, host) = row?;
                if let Some(other) = seen.get(&host) {
                    conflicts.extend([other.clone(), id]);
                    reason = "hostname_taken";
                }
            }
        }
        if !conflicts.is_empty() {
            conflicts.sort();
            conflicts.dedup();
            return Err(SettingsError::HostnameConflict {
                apps: conflicts,
                reason,
            });
        }
        // Two passes avoid transient UNIQUE collisions while hostnames swap.
        for (id, _) in &resolved {
            tx.execute(
                "UPDATE apps SET hostname = 'pending.' || id || '.invalid' WHERE id = ?1",
                [id],
            )?;
        }
        for (id, host) in &resolved {
            tx.execute(
                "UPDATE apps SET hostname = ?2 WHERE id = ?1",
                params![id, host],
            )?;
        }
        put_setting(&tx, "base_domain", new_base.as_deref())?;
    }
    if let Some(n) = patch.max_active_workers {
        put_setting(&tx, "max_active_workers", Some(&n.to_string()))?;
    }
    for (name, v) in [
        ("storage_floor_bytes", patch.storage_floor_bytes),
        ("log_max_bytes", patch.log_max_bytes),
        ("log_max_age_days", patch.log_max_age_days),
    ] {
        if let Some(n) = v {
            put_setting(&tx, name, Some(&n.to_string()))?;
        }
    }
    let out = host_settings(&tx)?;
    tx.commit()?;
    Ok(out)
}

/// D41: the sealed host notification settings blob, if any has been stored.
pub fn notification_sealed(c: &Connection) -> rusqlite::Result<Option<Vec<u8>>> {
    c.query_row(
        "SELECT sealed FROM notification_settings WHERE singleton = 1",
        [],
        |r| r.get(0),
    )
    .optional()
}

/// D41: replace the sealed host notification settings (one row, upsert).
pub fn put_notification_sealed(c: &Connection, sealed: &[u8]) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO notification_settings(singleton,sealed,updated_at) VALUES(1,?1,?2)
         ON CONFLICT(singleton) DO UPDATE SET sealed=excluded.sealed, updated_at=excluded.updated_at",
        params![sealed, now_string()],
    )?;
    Ok(())
}

fn apps_with_templates(tx: &Transaction) -> rusqlite::Result<Vec<(String, String)>> {
    let mut stmt = tx.prepare(
        "SELECT app_id, value FROM app_variables WHERE name = 'PLATFORM_HOSTNAME' AND value LIKE '%.#'
           AND app_id IN (SELECT id FROM apps WHERE lifecycle <> 'deleting') ORDER BY app_id",
    )?;
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect()
}

// ---------------------------------------------------------------- apps

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppRow {
    pub id: String,
    pub hostname: String,
    pub port: u16,
    pub lifecycle: String,
    pub health: String,
    pub active_version: Option<String>,
    pub created_at: String,
    /// D13: JSON intent of the running operation (attempt, target, previous, prior lifecycle).
    pub activation_intent: Option<String>,
    /// D13: JSON record of the last finished activation attempt.
    pub last_activation: Option<String>,
    /// D49: the app's own uid = gid. `None` only until the next startup assigns it.
    pub uid: Option<u32>,
}

const APP_COLS: &str = "id,hostname,port,lifecycle,health,active_version,created_at,activation_intent,last_activation,uid";

fn app_row(r: &rusqlite::Row) -> rusqlite::Result<AppRow> {
    Ok(AppRow {
        id: r.get(0)?,
        hostname: r.get(1)?,
        port: r.get(2)?,
        lifecycle: r.get(3)?,
        health: r.get(4)?,
        active_version: r.get(5)?,
        created_at: r.get(6)?,
        activation_intent: r.get(7)?,
        last_activation: r.get(8)?,
        uid: r.get(9)?,
    })
}

pub fn get_app(c: &Connection, id: &str) -> rusqlite::Result<Option<AppRow>> {
    c.query_row(
        &format!("SELECT {APP_COLS} FROM apps WHERE id = ?1"),
        [id],
        app_row,
    )
    .optional()
}

pub fn list_apps(c: &Connection) -> rusqlite::Result<Vec<AppRow>> {
    let mut stmt = c.prepare(&format!("SELECT {APP_COLS} FROM apps ORDER BY id"))?;
    stmt.query_map([], app_row)?.collect()
}

pub fn set_health(c: &Connection, id: &str, health: &str) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE apps SET health = ?2 WHERE id = ?1",
        params![id, health],
    )?;
    Ok(())
}

pub const PORT_RANGE: std::ops::RangeInclusive<u16> = 20000..=29999;

const NEXT_UID: &str = "next_app_uid";

/// D49: reserve the next app identity. Monotonic and never reused (a deleted or failed
/// app's id is not handed out again, so leftover files or processes can never meet a new
/// app), collision-checked against every row, and bounded by the identity range. Call in a
/// write transaction (or alone: it is one read-modify-write under SQLite's lock).
pub fn reserve_app_uid(c: &Connection) -> rusqlite::Result<Option<u32>> {
    use crate::isolation::{APP_ID_MAX, APP_ID_MIN};
    let next: u32 = meta_get(c, NEXT_UID)?
        .and_then(|v| String::from_utf8(v).ok())
        .and_then(|v| v.parse().ok())
        .unwrap_or(APP_ID_MIN);
    let used: Option<u32> = c.query_row("SELECT MAX(uid) FROM apps", [], |r| r.get(0))?;
    let uid = next.max(used.map_or(APP_ID_MIN, |u| u + 1)).max(APP_ID_MIN);
    if uid > APP_ID_MAX {
        return Ok(None);
    }
    meta_set(c, NEXT_UID, (uid + 1).to_string().as_bytes())?;
    Ok(Some(uid))
}

/// D49 upgrade: give every app without an identity one, in creation order (deterministic).
/// Returns the ids assigned.
pub fn assign_missing_uids(c: &mut Connection) -> rusqlite::Result<Vec<(String, u32)>> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let ids: Vec<String> = {
        let mut stmt =
            tx.prepare("SELECT id FROM apps WHERE uid IS NULL ORDER BY created_at, id")?;
        stmt.query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?
    };
    let mut out = Vec::new();
    for id in ids {
        let Some(uid) = reserve_app_uid(&tx)? else {
            return Err(rusqlite::Error::InvalidParameterName(
                "the app identity range is exhausted".into(),
            ));
        };
        tx.execute("UPDATE apps SET uid = ?2 WHERE id = ?1", params![id, uid])?;
        out.push((id, uid));
    }
    tx.commit()?;
    Ok(out)
}

pub enum CreateError {
    AppExists,
    HostnameTaken,
    ManagementHost,
    NoPort,
    /// D49: the per-app identity range is exhausted.
    NoIdentity,
    Db(rusqlite::Error),
}
impl From<rusqlite::Error> for CreateError {
    fn from(e: rusqlite::Error) -> Self {
        CreateError::Db(e)
    }
}

/// Uniqueness pre-check without writing, so provisioning is not started for a
/// request that is certain to collide.
pub fn check_available(
    c: &Connection,
    id: &str,
    hostname: &str,
    management_host: &str,
) -> Result<(), CreateError> {
    if hostname == management_host {
        return Err(CreateError::ManagementHost);
    }
    if get_app(c, id)?.is_some() {
        return Err(CreateError::AppExists);
    }
    let taken: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM apps WHERE hostname = ?1)",
        [hostname],
        |r| r.get(0),
    )?;
    if taken {
        return Err(CreateError::HostnameTaken);
    }
    Ok(())
}

pub fn insert_app(
    c: &mut Connection,
    id: &str,
    template: &str,
    hostname: &str,
    mode: &str,
    management_host: &str,
    uid: u32,
) -> Result<AppRow, CreateError> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let row = insert_app_rows(&tx, id, template, hostname, mode, management_host, uid)?;
    tx.commit()?;
    Ok(row)
}

pub(crate) fn insert_app_rows(
    tx: &Transaction,
    id: &str,
    template: &str,
    hostname: &str,
    mode: &str,
    management_host: &str,
    uid: u32,
) -> Result<AppRow, CreateError> {
    check_available(tx, id, hostname, management_host)?;
    let used: std::collections::HashSet<u16> = {
        let mut stmt = tx.prepare("SELECT port FROM apps")?;
        stmt.query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?
    };
    let port = PORT_RANGE
        .clone()
        .find(|p| !used.contains(p))
        .ok_or(CreateError::NoPort)?;
    // Release operations use this timestamp to detect app ID reuse.
    let at = fmt(OffsetDateTime::now_utc());
    tx.execute(
        "INSERT INTO apps(id,hostname,port,lifecycle,health,created_at,uid) VALUES(?1,?2,?3,'undeployed','unknown',?4,?5)",
        params![id, hostname, port, at, uid],
    )?;
    for (name, value) in [("PLATFORM_HOSTNAME", template), ("PLATFORM_MODE", mode)] {
        tx.execute(
            "INSERT INTO app_variables(app_id,name,value,secret,updated_at) VALUES(?1,?2,?3,0,?4)",
            params![id, name, value, at],
        )?;
    }
    Ok(get_app(tx, id)?.expect("just inserted"))
}

/// D16 step 1. Returns false if the app does not exist.
pub fn mark_deleting(c: &Connection, id: &str) -> rusqlite::Result<bool> {
    Ok(c.execute("UPDATE apps SET lifecycle = 'deleting' WHERE id = ?1", [id])? == 1)
}

/// D16 step 3: keys, variables and the app row in one transaction.
pub fn delete_app_rows(c: &mut Connection, id: &str) -> rusqlite::Result<usize> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let keys = tx.execute("DELETE FROM keys WHERE app_id = ?1", [id])?;
    tx.execute("DELETE FROM app_variables WHERE app_id = ?1", [id])?;
    tx.execute("DELETE FROM releases WHERE app_id = ?1", [id])?;
    tx.execute("DELETE FROM apps WHERE id = ?1", [id])?;
    tx.commit()?;
    Ok(keys)
}

pub fn deleting_apps(c: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut stmt = c.prepare("SELECT id FROM apps WHERE lifecycle = 'deleting' ORDER BY id")?;
    stmt.query_map([], |r| r.get(0))?.collect()
}

// ---------------------------------------------------------------- variables

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VarRow {
    pub name: String,
    pub value: Option<String>,
    pub sealed: Option<Vec<u8>>,
    pub secret: bool,
    pub updated_at: String,
}

pub fn list_variables(c: &Connection, app_id: &str) -> rusqlite::Result<Vec<VarRow>> {
    let mut stmt = c.prepare(
        "SELECT name,value,sealed,secret,updated_at FROM app_variables WHERE app_id = ?1 ORDER BY name",
    )?;
    stmt.query_map([app_id], |r| {
        Ok(VarRow {
            name: r.get(0)?,
            value: r.get(1)?,
            sealed: r.get(2)?,
            secret: r.get::<_, i64>(3)? == 1,
            updated_at: r.get(4)?,
        })
    })?
    .collect()
}

/// All `PLATFORM_*` rows of every app: app id -> (name -> value).
pub fn all_platform_settings(
    c: &Connection,
) -> rusqlite::Result<std::collections::HashMap<String, std::collections::HashMap<String, String>>>
{
    let mut stmt = c.prepare(
        "SELECT app_id, name, value FROM app_variables WHERE name LIKE 'PLATFORM\\_%' ESCAPE '\\'",
    )?;
    let mut out: std::collections::HashMap<String, std::collections::HashMap<String, String>> =
        Default::default();
    for row in stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })? {
        let (app, name, value) = row?;
        out.entry(app).or_default().insert(name, value);
    }
    Ok(out)
}

/// D36: persist one app's discovered schedule (replacing the previous one).
pub fn put_cron(c: &Connection, app_id: &str, d: &crate::cron::Discovery) -> rusqlite::Result<()> {
    let jobs = serde_json::to_string(&d.jobs).expect("jobs json");
    c.execute(
        "INSERT INTO cron_schedules (app_id, version, jobs, status, reason, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(app_id) DO UPDATE SET version = ?2, jobs = ?3, status = ?4, reason = ?5, updated_at = ?6",
        params![app_id, d.version, jobs, d.status.db_name(), d.status.reason(), fmt(now())],
    )?;
    Ok(())
}

/// D36: every stored schedule, for loading into the runtimes at startup.
pub fn all_cron(c: &Connection) -> rusqlite::Result<Vec<(String, crate::cron::Discovery)>> {
    let mut stmt = c.prepare("SELECT app_id, version, jobs, status, reason FROM cron_schedules")?;
    stmt.query_map([], |r| {
        let jobs: String = r.get(2)?;
        let status: String = r.get(3)?;
        Ok((
            r.get::<_, String>(0)?,
            crate::cron::Discovery {
                version: r.get(1)?,
                jobs: serde_json::from_str(&jobs).unwrap_or_default(),
                status: crate::cron::Status::from_db(&status, r.get(4)?),
            },
        ))
    })?
    .collect()
}

pub fn get_variable(c: &Connection, app_id: &str, name: &str) -> rusqlite::Result<Option<String>> {
    c.query_row(
        "SELECT value FROM app_variables WHERE app_id = ?1 AND name = ?2",
        params![app_id, name],
        |r| r.get(0),
    )
    .optional()
}

pub enum VarOp {
    /// Ordinary variable. Exactly one of `value` / `sealed` is `Some`.
    Set {
        value: Option<String>,
        sealed: Option<Vec<u8>>,
        secret: bool,
        plain_len: usize,
    },
    Delete,
}
pub struct VarChange {
    pub name: String,
    pub op: VarOp,
}

pub enum PatchError {
    Key(KeyError),
    AppNotFound,
    Busy(String),
    HostnameTaken,
    HostnameInvalid(String),
    BaseDomainUnset,
    ManagementHost,
    TooLarge(usize),
    Db(rusqlite::Error),
}
impl From<rusqlite::Error> for PatchError {
    fn from(e: rusqlite::Error) -> Self {
        PatchError::Db(e)
    }
}

pub struct PatchResult {
    pub hostname_changed: bool,
    pub mode_changed: bool,
}

/// Apply one validated bulk patch atomically (D11). `PLATFORM_*` entries arrive here
/// already type-checked; a `Delete` of a reserved name is turned into its default by
/// the caller. The caller holds the per-app operation lock. App-key writes
/// require the key to still be active when the transaction begins.
pub fn apply_variables(
    c: &mut Connection,
    app_id: &str,
    changes: &[VarChange],
    management_host: &str,
    app_key_id: Option<&str>,
) -> Result<PatchResult, PatchError> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if let Some(key_id) = app_key_id {
        let key = key_by_id(&tx, key_id)?
            .filter(|key| key.app_id.as_deref() == Some(app_id))
            .ok_or(PatchError::Key(KeyError::Invalid))?;
        key.check_active().map_err(PatchError::Key)?;
    }
    let result = apply_variables_in(&tx, app_id, changes, management_host)?;
    tx.commit()?;
    Ok(result)
}

pub(crate) fn apply_variables_in(
    tx: &Transaction,
    app_id: &str,
    changes: &[VarChange],
    management_host: &str,
) -> Result<PatchResult, PatchError> {
    let Some(app) = get_app(tx, app_id)?.filter(|app| app.lifecycle != "deleting") else {
        return Err(PatchError::AppNotFound);
    };
    let at = now_string();
    let mut result = PatchResult {
        hostname_changed: false,
        mode_changed: false,
    };
    for ch in changes {
        match &ch.op {
            VarOp::Delete => {
                tx.execute(
                    "DELETE FROM app_variables WHERE app_id = ?1 AND name = ?2",
                    params![app_id, ch.name],
                )?;
            }
            VarOp::Set {
                value,
                sealed,
                secret,
                ..
            } => {
                if ch.name == "PLATFORM_HOSTNAME" {
                    let template = value.as_deref().unwrap_or_default();
                    let base = host_settings(tx)?.base_domain;
                    let (template, host) = validate::resolve_hostname(template, base.as_deref())
                        .map_err(|e| match e {
                            HostnameError::Invalid(m) => PatchError::HostnameInvalid(m),
                            HostnameError::BaseDomainUnset => PatchError::BaseDomainUnset,
                        })?;
                    if host == management_host {
                        return Err(PatchError::ManagementHost);
                    }
                    let taken: bool = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM apps WHERE hostname = ?1 AND id <> ?2)",
                        params![host, app_id],
                        |r| r.get(0),
                    )?;
                    if taken {
                        return Err(PatchError::HostnameTaken);
                    }
                    if host != app.hostname {
                        tx.execute(
                            "UPDATE apps SET hostname = ?2 WHERE id = ?1",
                            params![app_id, host],
                        )?;
                        result.hostname_changed = true;
                    }
                    upsert_var(tx, app_id, &ch.name, Some(&template), None, false, &at)?;
                    continue;
                }
                if ch.name == "PLATFORM_MODE" {
                    if matches!(app.lifecycle.as_str(), "maintenance" | "deleting") {
                        return Err(PatchError::Busy(app.lifecycle.clone()));
                    }
                    let old = get_variable(tx, app_id, &ch.name)?;
                    if old.as_deref().unwrap_or("on-demand") != value.as_deref().unwrap_or_default()
                    {
                        result.mode_changed = true;
                    }
                }
                upsert_var(
                    tx,
                    app_id,
                    &ch.name,
                    value.as_deref(),
                    sealed.as_deref(),
                    *secret,
                    &at,
                )?;
            }
        }
    }
    // Total size of ordinary variables after the change (D11: <= 256 KiB).
    let total: i64 = tx.query_row(
        "SELECT COALESCE(SUM(CASE WHEN secret = 1 THEN length(sealed) - 40 ELSE length(CAST(value AS BLOB)) END), 0)
           FROM app_variables WHERE app_id = ?1 AND name NOT LIKE 'PLATFORM\\_%' ESCAPE '\\'",
        [app_id],
        |r| r.get(0),
    )?;
    if total as usize > validate::MAX_APP_VARIABLE_BYTES {
        return Err(PatchError::TooLarge(total as usize));
    }
    Ok(result)
}

fn upsert_var(
    tx: &Transaction,
    app_id: &str,
    name: &str,
    value: Option<&str>,
    sealed: Option<&[u8]>,
    secret: bool,
    at: &str,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO app_variables(app_id,name,value,sealed,secret,updated_at) VALUES(?1,?2,?3,?4,?5,?6)
         ON CONFLICT(app_id,name) DO UPDATE SET value=excluded.value, sealed=excluded.sealed,
           secret=excluded.secret, updated_at=excluded.updated_at",
        params![app_id, name, value, sealed, secret as i64, at],
    )?;
    Ok(())
}

// ---------------------------------------------------------------- releases (D7, D20)

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseRow {
    pub version: String,
    pub content_hash: String,
    pub size_bytes: i64,
    pub manifest: String,
    pub uploaded_at: String,
}

const RELEASE_COLS: &str = "version,content_hash,size_bytes,manifest,uploaded_at";

fn release_row(r: &rusqlite::Row) -> rusqlite::Result<ReleaseRow> {
    Ok(ReleaseRow {
        version: r.get(0)?,
        content_hash: r.get(1)?,
        size_bytes: r.get(2)?,
        manifest: r.get(3)?,
        uploaded_at: r.get(4)?,
    })
}

/// Newest upload first.
pub fn list_releases(c: &Connection, app_id: &str) -> rusqlite::Result<Vec<ReleaseRow>> {
    let mut stmt = c.prepare(&format!(
        "SELECT {RELEASE_COLS} FROM releases WHERE app_id = ?1 ORDER BY rowid DESC"
    ))?;
    stmt.query_map([app_id], release_row)?.collect()
}

pub fn get_release(
    c: &Connection,
    app_id: &str,
    version: &str,
) -> rusqlite::Result<Option<ReleaseRow>> {
    c.query_row(
        &format!("SELECT {RELEASE_COLS} FROM releases WHERE app_id = ?1 AND version = ?2"),
        params![app_id, version],
        release_row,
    )
    .optional()
}

pub enum InsertRelease {
    Created(ReleaseRow),
    /// D20: same version and the same content hash.
    Existing(ReleaseRow),
    /// D20: same version, different content.
    Conflict(ReleaseRow),
    AppNotFound,
    Key(KeyError),
}

/// Check that the app is still the instance the request started with (`created_at`) and,
/// for app keys, that the key is still active for it, inside the caller's transaction.
pub fn authorise_release_upload(
    tx: &Connection,
    app_id: &str,
    created_at: &str,
    app_key_id: Option<&str>,
) -> rusqlite::Result<Result<AppRow, InsertRelease>> {
    if let Some(key_id) = app_key_id {
        let Some(key) = key_by_id(tx, key_id)?.filter(|k| k.app_id.as_deref() == Some(app_id))
        else {
            return Ok(Err(InsertRelease::Key(KeyError::Invalid)));
        };
        if let Err(e) = key.check_active() {
            return Ok(Err(InsertRelease::Key(e)));
        }
    }
    Ok(match get_app(tx, app_id)? {
        Some(a) if a.lifecycle != "deleting" && a.created_at == created_at => Ok(a),
        _ => Err(InsertRelease::AppNotFound),
    })
}

/// D20 decision for an existing version, without writing.
pub fn check_release_upload(
    c: &Connection,
    app_id: &str,
    created_at: &str,
    app_key_id: Option<&str>,
    row: &ReleaseRow,
) -> rusqlite::Result<(Option<InsertRelease>, Option<String>)> {
    let app = match authorise_release_upload(c, app_id, created_at, app_key_id)? {
        Ok(app) => app,
        Err(outcome) => return Ok((Some(outcome), None)),
    };
    Ok((
        release_outcome(c, app_id, &row.version, &row.content_hash)?,
        app.active_version,
    ))
}

fn release_outcome(
    c: &Connection,
    app_id: &str,
    version: &str,
    content_hash: &str,
) -> rusqlite::Result<Option<InsertRelease>> {
    Ok(get_release(c, app_id, version)?.map(|r| {
        if r.content_hash == content_hash {
            InsertRelease::Existing(r)
        } else {
            InsertRelease::Conflict(r)
        }
    }))
}

pub fn insert_release(
    c: &mut Connection,
    app_id: &str,
    created_at: &str,
    app_key_id: Option<&str>,
    row: &ReleaseRow,
) -> rusqlite::Result<InsertRelease> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if let Err(e) = authorise_release_upload(&tx, app_id, created_at, app_key_id)? {
        return Ok(e);
    }
    if let Some(outcome) = release_outcome(&tx, app_id, &row.version, &row.content_hash)? {
        return Ok(outcome);
    }
    insert_release_row(&tx, app_id, row)?;
    let out = get_release(&tx, app_id, &row.version)?.expect("just inserted");
    tx.commit()?;
    Ok(InsertRelease::Created(out))
}

pub(crate) fn insert_release_row(
    tx: &Transaction,
    app_id: &str,
    row: &ReleaseRow,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO releases(app_id,version,content_hash,size_bytes,manifest,uploaded_at) VALUES(?1,?2,?3,?4,?5,?6)",
        params![app_id, row.version, row.content_hash, row.size_bytes, row.manifest, row.uploaded_at],
    )?;
    Ok(())
}

pub enum DeleteRelease {
    Deleted,
    NotFound,
    Active,
    AppNotFound,
    Key(KeyError),
}

/// I10: the active release (and the target or previous release of a running operation) is never deleted.
pub fn delete_release(
    c: &mut Connection,
    app_id: &str,
    version: &str,
    app_key_id: Option<&str>,
) -> rusqlite::Result<DeleteRelease> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if let Some(key_id) = app_key_id {
        let Some(key) = key_by_id(&tx, key_id)?.filter(|k| k.app_id.as_deref() == Some(app_id))
        else {
            return Ok(DeleteRelease::Key(KeyError::Invalid));
        };
        if let Err(e) = key.check_active() {
            return Ok(DeleteRelease::Key(e));
        }
    }
    let Some(app) = get_app(&tx, app_id)?.filter(|a| a.lifecycle != "deleting") else {
        return Ok(DeleteRelease::AppNotFound);
    };
    if app.active_version.as_deref() == Some(version) {
        return Ok(DeleteRelease::Active);
    }
    if let Some(intent) = &app.activation_intent
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(intent)
        && (v["attempted_version"] == version || v["previous_version"] == version)
    {
        return Ok(DeleteRelease::Active);
    }
    if tx.execute(
        "DELETE FROM releases WHERE app_id = ?1 AND version = ?2",
        params![app_id, version],
    )? == 0
    {
        return Ok(DeleteRelease::NotFound);
    }
    tx.commit()?;
    Ok(DeleteRelease::Deleted)
}

/// Every (app, version) that has a row, for the startup sweep of orphan release directories.
pub fn all_release_versions(c: &Connection) -> rusqlite::Result<Vec<(String, String)>> {
    let mut stmt = c.prepare("SELECT app_id, version FROM releases")?;
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect()
}

// ---------------------------------------------------------------- operations (D13, D14)

/// Enter maintenance with a persisted intent. Refused unless the app is `undeployed` or `deployed`.
/// `None` means the deadline elapsed before the transaction could begin the operation.
pub fn begin_operation(
    c: &mut Connection,
    app_id: &str,
    intent: &str,
    deadline: Option<tokio::time::Instant>,
) -> rusqlite::Result<Option<bool>> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if deadline.is_some_and(|until| tokio::time::Instant::now() >= until) {
        return Ok(None);
    }
    let n = tx.execute(
        "UPDATE apps SET lifecycle = 'maintenance', activation_intent = ?2
           WHERE id = ?1 AND lifecycle IN ('undeployed','deployed') AND activation_intent IS NULL",
        params![app_id, intent],
    )?;
    tx.commit()?;
    Ok(Some(n == 1))
}

/// The persisted outcome of an operation, written in one transaction (state machine invariant 2).
pub struct Finish<'a> {
    pub active_version: Option<&'a str>,
    pub health: Option<&'a str>,
    /// `Some` replaces `last_activation`.
    pub last: Option<&'a str>,
    /// `Some("disabled")` after a failed revert.
    pub mode: Option<&'a str>,
}

pub fn finish_operation(c: &mut Connection, app_id: &str, f: &Finish) -> rusqlite::Result<()> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let lifecycle = if f.active_version.is_some() {
        "deployed"
    } else {
        "undeployed"
    };
    tx.execute(
        "UPDATE apps SET lifecycle = ?2, active_version = ?3, health = COALESCE(?4, health),
           last_activation = COALESCE(?5, last_activation), activation_intent = NULL WHERE id = ?1",
        params![app_id, lifecycle, f.active_version, f.health, f.last],
    )?;
    if let Some(mode) = f.mode {
        upsert_var(
            &tx,
            app_id,
            "PLATFORM_MODE",
            Some(mode),
            None,
            false,
            &now_string(),
        )?;
    }
    tx.commit()
}

/// Startup recovery (state machine): every persisted intent becomes `interrupted`.
/// Returns the affected app IDs.
pub fn interrupt_operations(c: &mut Connection) -> rusqlite::Result<Vec<String>> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let rows: Vec<(String, String)> = {
        let mut stmt = tx.prepare(
            "SELECT id, activation_intent FROM apps WHERE activation_intent IS NOT NULL OR lifecycle = 'maintenance'",
        )?;
        stmt.query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get::<_, Option<String>>(1)?.unwrap_or_default(),
            ))
        })?
        .collect::<Result<_, _>>()?
    };
    let at = now_string();
    for (id, intent) in &rows {
        let mut record = serde_json::from_str::<serde_json::Value>(intent)
            .unwrap_or_else(|_| serde_json::json!({}));
        let last = record.is_object().then(|| {
            if let Some(o) = record.as_object_mut() {
                o.remove("prior_lifecycle");
                o.insert("finished_at".into(), at.clone().into());
                o.insert("outcome".into(), "interrupted".into());
                o.insert("recovery".into(), serde_json::Value::Null);
                let data_may_have_changed =
                    o.get("kind").and_then(|kind| kind.as_str()) != Some("export");
                o.insert("data_may_have_changed".into(), data_may_have_changed.into());
            }
            record.to_string()
        });
        tx.execute(
            "UPDATE apps SET lifecycle = CASE WHEN active_version IS NULL THEN 'undeployed' ELSE 'deployed' END,
               health = 'unknown', activation_intent = NULL,
               last_activation = CASE WHEN ?2 IS NULL OR ?3 = '' THEN last_activation ELSE ?2 END
             WHERE id = ?1",
            params![id, last, intent],
        )?;
    }
    tx.commit()?;
    Ok(rows.into_iter().map(|(id, _)| id).collect())
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    pub fn mem() -> Connection {
        let mut c = Connection::open_in_memory().unwrap();
        c.pragma_update(None, "foreign_keys", "ON").unwrap();
        migrate(&mut c).unwrap();
        c
    }
    fn app(c: &mut Connection, id: &str, template: &str, host: &str) -> AppRow {
        let uid = reserve_app_uid(c).unwrap().unwrap();
        insert_app(
            c,
            id,
            template,
            host,
            "on-demand",
            "manage.example.test",
            uid,
        )
        .ok()
        .unwrap()
    }

    #[test]
    fn app_identities_are_unique_monotonic_and_never_reused() {
        use crate::isolation::{APP_ID_MAX, APP_ID_MIN};
        let mut c = mem();
        let a = app(&mut c, "alpha", "alpha.#", "alpha.example.test");
        let b = app(&mut c, "beta", "beta.#", "beta.example.test");
        assert_eq!(a.uid, Some(APP_ID_MIN));
        assert_eq!(b.uid, Some(APP_ID_MIN + 1));
        // Deleting the newest app does not make its identity available again.
        delete_app_rows(&mut c, "beta").unwrap();
        let g = app(&mut c, "gamma", "gamma.#", "gamma.example.test");
        assert_eq!(g.uid, Some(APP_ID_MIN + 2));
        // A failed creation burns its reservation; nothing collides.
        reserve_app_uid(&c).unwrap();
        let d = app(&mut c, "delta", "delta.#", "delta.example.test");
        assert_eq!(d.uid, Some(APP_ID_MIN + 4));
        // The UNIQUE index refuses a duplicate even if the counter were rewound.
        meta_set(&c, "next_app_uid", APP_ID_MIN.to_string().as_bytes()).unwrap();
        assert_eq!(reserve_app_uid(&c).unwrap(), Some(APP_ID_MIN + 5));
        assert!(
            c.execute("UPDATE apps SET uid = ?1 WHERE id = 'delta'", [APP_ID_MIN])
                .is_err()
        );
        // The range is bounded.
        meta_set(&c, "next_app_uid", (APP_ID_MAX + 1).to_string().as_bytes()).unwrap();
        assert_eq!(reserve_app_uid(&c).unwrap(), None);
    }

    #[test]
    fn upgrade_assigns_identities_in_creation_order_once() {
        let mut c = mem();
        for (id, at) in [
            ("zed", "2026-01-01T00:00:00Z"),
            ("amy", "2026-02-01T00:00:00Z"),
        ] {
            c.execute(
                "INSERT INTO apps(id,hostname,port,lifecycle,health,created_at) VALUES(?1,?1,?2,'undeployed','unknown',?3)",
                params![id, if id == "zed" { 20001 } else { 20002 }, at],
            )
            .unwrap();
        }
        let assigned = assign_missing_uids(&mut c).unwrap();
        assert_eq!(
            assigned,
            vec![("zed".to_string(), 30000), ("amy".to_string(), 30001)]
        );
        assert!(
            assign_missing_uids(&mut c).unwrap().is_empty(),
            "repeatable"
        );
        assert_eq!(get_app(&c, "amy").unwrap().unwrap().uid, Some(30001));
    }

    #[test]
    fn expired_activation_cannot_enter_maintenance() {
        let mut c = mem();
        app(&mut c, "notes", "notes.example.test", "notes.example.test");
        let deadline = tokio::time::Instant::now();
        assert_eq!(
            begin_operation(&mut c, "notes", "{}", Some(deadline)).unwrap(),
            None
        );
        let row = get_app(&c, "notes").unwrap().unwrap();
        assert_eq!(row.lifecycle, "undeployed");
        assert!(row.activation_intent.is_none());
    }

    #[test]
    fn migrations_are_idempotent_and_refuse_newer_schemas() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("platform.db");
        drop(open(&p).unwrap());
        let c = open(&p).unwrap();
        let v: usize = c
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, MIGRATIONS.len());
        c.pragma_update(None, "user_version", 99).unwrap();
        drop(c);
        let err = open(&p).unwrap_err().to_string();
        assert!(err.contains("newer data"), "{err}");
    }

    #[test]
    fn durable_pragmas() {
        let dir = tempfile::tempdir().unwrap();
        let c = open(&dir.path().join("platform.db")).unwrap();
        let sync: i64 = c.query_row("PRAGMA synchronous", [], |r| r.get(0)).unwrap();
        let fk: i64 = c
            .query_row("PRAGMA foreign_keys", [], |r| r.get(0))
            .unwrap();
        let mode: String = c
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!((sync, fk, mode.as_str()), (2, 1, "wal"));
    }

    #[test]
    fn bootstrap_registers_once_and_never_again_even_after_revocation() {
        let mut c = mem();
        assert!(!bootstrap_done(&c).unwrap());
        assert!(!any_key(&c).unwrap());
        assert!(bootstrap(&mut c, "hash1", "k_aaaaaaaaaaaaaaaa").unwrap());
        assert!(bootstrap_done(&c).unwrap());
        assert!(any_key(&c).unwrap());
        assert!(!bootstrap(&mut c, "hash2", "k_bbbbbbbbbbbbbbbb").unwrap());
        // Add a second host key so the bootstrap key can be revoked, then revoke it.
        insert_key(
            &mut c,
            &KeyRow {
                id: "k_cccccccccccccccc".into(),
                name: "n".into(),
                token_hash: "h3".into(),
                scope_type: "host".into(),
                app_id: None,
                created_at: now_string(),
                expires_at: None,
                revoked_at: None,
                last_used_at: None,
                app_permissions: 0,
            },
        )
        .unwrap();
        assert!(matches!(
            revoke_key(&mut c, "k_aaaaaaaaaaaaaaaa").unwrap(),
            RevokeOutcome::Revoked(_)
        ));
        assert!(
            !bootstrap(&mut c, "hash2", "k_bbbbbbbbbbbbbbbb").unwrap(),
            "no silent re-bootstrap"
        );
        assert_eq!(list_keys(&c, None).unwrap().len(), 2);
    }

    #[test]
    fn management_key_is_applied_to_its_own_row_only() {
        let mut c = mem();
        let operator = host_key("k_bbbbbbbbbbbbbbbb", "operator-hash", None);
        insert_key(&mut c, &operator).unwrap();
        // First start with the variable: one row, named "management".
        assert_eq!(
            apply_management_key(&mut c, "h1", "k_aaaaaaaaaaaaaaaa").unwrap(),
            ManagementKeyOutcome::Created {
                id: "k_aaaaaaaaaaaaaaaa".into()
            }
        );
        let row = key_by_hash(&c, "h1").unwrap().unwrap();
        assert_eq!(
            (row.name.as_str(), row.scope_type.as_str()),
            (MANAGEMENT_KEY_NAME, "host")
        );
        assert!(row.expires_at.is_none());
        // Re-applying the same value writes nothing and keeps the row id.
        assert_eq!(
            apply_management_key(&mut c, "h1", "k_cccccccccccccccc").unwrap(),
            ManagementKeyOutcome::Unchanged {
                id: "k_aaaaaaaaaaaaaaaa".into()
            }
        );
        // A different value replaces the same row; sessions from the old value die (D10),
        // sessions from independent keys do not.
        insert_session(
            &c,
            "s1",
            "session-mgmt",
            "k_aaaaaaaaaaaaaaaa",
            "2999-01-01T00:00:00Z",
        )
        .unwrap();
        insert_session(
            &c,
            "s2",
            "session-op",
            "k_bbbbbbbbbbbbbbbb",
            "2999-01-01T00:00:00Z",
        )
        .unwrap();
        assert_eq!(
            apply_management_key(&mut c, "h2", "k_dddddddddddddddd").unwrap(),
            ManagementKeyOutcome::Applied {
                id: "k_aaaaaaaaaaaaaaaa".into()
            }
        );
        assert!(
            key_by_hash(&c, "h1").unwrap().is_none(),
            "old value is gone"
        );
        assert_eq!(
            key_by_hash(&c, "h2").unwrap().unwrap().id,
            "k_aaaaaaaaaaaaaaaa"
        );
        assert!(session_by_hash(&c, "session-mgmt").unwrap().is_none());
        assert!(session_by_hash(&c, "session-op").unwrap().is_some());
        // The independently issued key is untouched.
        let op = key_by_hash(&c, "operator-hash").unwrap().unwrap();
        assert_eq!(
            (op.id.as_str(), op.name.as_str()),
            ("k_bbbbbbbbbbbbbbbb", "n")
        );
        assert!(op.revoked_at.is_none() && op.expires_at.is_none());
        assert_eq!(list_keys(&c, None).unwrap().len(), 2);
        // A value that belongs to an API key is refused, changing nothing.
        assert_eq!(
            apply_management_key(&mut c, "operator-hash", "k_eeeeeeeeeeeeeeee").unwrap(),
            ManagementKeyOutcome::Collision {
                id: "k_bbbbbbbbbbbbbbbb".into(),
                name: "n".into()
            }
        );
        assert_eq!(
            key_by_hash(&c, "h2").unwrap().unwrap().id,
            "k_aaaaaaaaaaaaaaaa"
        );
        assert_eq!(list_keys(&c, None).unwrap().len(), 2);
    }

    #[test]
    fn management_key_restores_a_revoked_row_and_recreates_a_deleted_one() {
        let mut c = mem();
        apply_management_key(&mut c, "h1", "k_aaaaaaaaaaaaaaaa").unwrap();
        insert_key(&mut c, &host_key("k_bbbbbbbbbbbbbbbb", "other", None)).unwrap();
        // D45: the API refuses to revoke the row the variable owns.
        assert!(matches!(
            revoke_key(&mut c, "k_aaaaaaaaaaaaaaaa").unwrap(),
            RevokeOutcome::Supplied
        ));
        assert!(key_by_hash(&c, "h1").unwrap().unwrap().revoked_at.is_none());
        // A row revoked out of band (direct SQL) is still restored by the next start,
        // because the variable names the value.
        c.execute(
            "UPDATE keys SET revoked_at='2020-01-01T00:00:00Z' WHERE id='k_aaaaaaaaaaaaaaaa'",
            [],
        )
        .unwrap();
        assert_eq!(
            apply_management_key(&mut c, "h1", "k_cccccccccccccccc").unwrap(),
            ManagementKeyOutcome::Applied {
                id: "k_aaaaaaaaaaaaaaaa".into()
            }
        );
        assert!(key_by_hash(&c, "h1").unwrap().unwrap().revoked_at.is_none());
        // Once the variable is gone the row is an ordinary key again.
        c.execute("DELETE FROM meta WHERE key='management_key'", [])
            .unwrap();
        assert!(matches!(
            revoke_key(&mut c, "k_aaaaaaaaaaaaaaaa").unwrap(),
            RevokeOutcome::Revoked(_)
        ));
        c.execute(
            "UPDATE keys SET revoked_at=NULL WHERE id='k_aaaaaaaaaaaaaaaa'",
            [],
        )
        .unwrap();
        // Restore the meta row so the recreate-reuses-the-id path is exercised.
        meta_set(&c, MANAGEMENT_KEY_META, b"k_aaaaaaaaaaaaaaaa").unwrap();
        c.execute("DELETE FROM keys WHERE id='k_aaaaaaaaaaaaaaaa'", [])
            .unwrap();
        assert_eq!(
            apply_management_key(&mut c, "h1", "k_dddddddddddddddd").unwrap(),
            ManagementKeyOutcome::Created {
                id: "k_aaaaaaaaaaaaaaaa".into()
            }
        );
        assert_eq!(
            key_by_hash(&c, "h1").unwrap().unwrap().name,
            MANAGEMENT_KEY_NAME
        );
    }

    fn host_key(id: &str, hash: &str, expires: Option<&str>) -> KeyRow {
        KeyRow {
            id: id.into(),
            name: "n".into(),
            token_hash: hash.into(),
            scope_type: "host".into(),
            app_id: None,
            created_at: now_string(),
            expires_at: expires.map(String::from),
            revoked_at: None,
            last_used_at: None,
            app_permissions: 0,
        }
    }

    #[test]
    fn lockout_rule_keeps_one_live_non_expiring_host_key() {
        let mut c = mem();
        insert_key(&mut c, &host_key("k_aaaaaaaaaaaaaaaa", "h1", None)).unwrap();
        assert!(matches!(
            revoke_key(&mut c, "k_aaaaaaaaaaaaaaaa").unwrap(),
            RevokeOutcome::LastHostKey
        ));
        // An expiring host key never satisfies the rule.
        insert_key(
            &mut c,
            &host_key("k_bbbbbbbbbbbbbbbb", "h2", Some("2999-01-01T00:00:00Z")),
        )
        .unwrap();
        assert!(matches!(
            revoke_key(&mut c, "k_aaaaaaaaaaaaaaaa").unwrap(),
            RevokeOutcome::LastHostKey
        ));
        // The expiring one can go.
        assert!(matches!(
            revoke_key(&mut c, "k_bbbbbbbbbbbbbbbb").unwrap(),
            RevokeOutcome::Revoked(_)
        ));
        insert_key(&mut c, &host_key("k_cccccccccccccccc", "h3", None)).unwrap();
        assert!(matches!(
            revoke_key(&mut c, "k_aaaaaaaaaaaaaaaa").unwrap(),
            RevokeOutcome::Revoked(_)
        ));
        assert!(matches!(
            revoke_key(&mut c, "k_cccccccccccccccc").unwrap(),
            RevokeOutcome::LastHostKey
        ));
        assert!(matches!(
            revoke_key(&mut c, "k_dddddddddddddddd").unwrap(),
            RevokeOutcome::NotFound
        ));
    }

    #[test]
    fn revoke_is_idempotent() {
        let mut c = mem();
        insert_key(&mut c, &host_key("k_aaaaaaaaaaaaaaaa", "h1", None)).unwrap();
        insert_key(&mut c, &host_key("k_bbbbbbbbbbbbbbbb", "h2", None)).unwrap();
        let RevokeOutcome::Revoked(first) = revoke_key(&mut c, "k_bbbbbbbbbbbbbbbb").unwrap()
        else {
            panic!()
        };
        let RevokeOutcome::Revoked(second) = revoke_key(&mut c, "k_bbbbbbbbbbbbbbbb").unwrap()
        else {
            panic!()
        };
        assert_eq!(first.revoked_at, second.revoked_at);
    }

    #[test]
    fn app_insert_enforces_unique_id_hostname_port_and_management_host() {
        let mut c = mem();
        let a = app(&mut c, "alpha", "alpha.#", "alpha.example.test");
        let b = app(&mut c, "beta", "beta.#", "beta.example.test");
        assert_ne!(a.port, b.port);
        assert_eq!(a.lifecycle, "undeployed");
        assert!(matches!(
            insert_app(
                &mut c,
                "alpha",
                "x.#",
                "x.example.test",
                "on-demand",
                "m.example.test",
                39999
            ),
            Err(CreateError::AppExists)
        ));
        assert!(matches!(
            insert_app(
                &mut c,
                "gamma",
                "alpha.#",
                "alpha.example.test",
                "on-demand",
                "m.example.test",
                39999
            ),
            Err(CreateError::HostnameTaken)
        ));
        assert!(matches!(
            insert_app(
                &mut c,
                "gamma",
                "m.example.test",
                "m.example.test",
                "on-demand",
                "m.example.test",
                39999
            ),
            Err(CreateError::ManagementHost)
        ));
        assert_eq!(list_apps(&c).unwrap().len(), 2);
        let vars = list_variables(&c, "alpha").unwrap();
        assert_eq!(
            vars.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(),
            ["PLATFORM_HOSTNAME", "PLATFORM_MODE"]
        );
    }

    #[test]
    fn schema_forbids_undeployed_apps_with_an_active_version_and_bad_secret_rows() {
        let mut c = mem();
        app(&mut c, "alpha", "alpha.#", "alpha.example.test");
        assert!(
            c.execute("UPDATE apps SET active_version='1' WHERE id='alpha'", [])
                .is_err()
        );
        assert!(c.execute("INSERT INTO app_variables(app_id,name,value,secret,updated_at) VALUES('alpha','X','v',1,'t')", []).is_err());
        assert!(c.execute("INSERT INTO app_variables(app_id,name,value,sealed,secret,updated_at) VALUES('alpha','X','v',x'00',0,'t')", []).is_err());
    }

    #[test]
    fn delete_removes_keys_variables_and_row_and_freed_port_is_reused() {
        let mut c = mem();
        let a = app(&mut c, "alpha", "alpha.#", "alpha.example.test");
        let mut k = host_key("k_aaaaaaaaaaaaaaaa", "h1", None);
        k.scope_type = "app".into();
        k.app_id = Some("alpha".into());
        insert_key(&mut c, &k).unwrap();
        assert!(mark_deleting(&c, "alpha").unwrap());
        assert_eq!(deleting_apps(&c).unwrap(), ["alpha"]);
        assert_eq!(delete_app_rows(&mut c, "alpha").unwrap(), 1);
        assert!(get_app(&c, "alpha").unwrap().is_none());
        assert!(list_keys(&c, None).unwrap().is_empty());
        assert!(list_variables(&c, "alpha").unwrap().is_empty());
        let again = app(&mut c, "alpha", "alpha.#", "alpha.example.test");
        assert_eq!(again.port, a.port);
    }

    #[test]
    fn base_domain_change_is_atomic_and_reports_offenders() {
        let mut c = mem();
        app(&mut c, "alpha", "alpha.#", "alpha.old.test");
        app(&mut c, "beta", "beta.#", "beta.old.test");
        app(&mut c, "fixed", "alpha.other.test", "alpha.other.test");
        let ok = update_host_settings(
            &mut c,
            &SettingsPatch {
                base_domain: Some(Some("new.test".into())),
                max_active_workers: Some(4),
                storage_floor_bytes: None,
                log_max_bytes: None,
                log_max_age_days: None,
            },
            "manage.new.test",
        )
        .ok()
        .unwrap();
        assert_eq!(
            (ok.base_domain.as_deref(), ok.max_active_workers),
            (Some("new.test"), 4)
        );
        assert_eq!(
            get_app(&c, "alpha").unwrap().unwrap().hostname,
            "alpha.new.test"
        );
        assert_eq!(
            get_app(&c, "fixed").unwrap().unwrap().hostname,
            "alpha.other.test"
        );
        // Management host collision: nothing changes.
        let err = update_host_settings(
            &mut c,
            &SettingsPatch {
                base_domain: Some(Some("x.test".into())),
                max_active_workers: Some(9),
                storage_floor_bytes: None,
                log_max_bytes: None,
                log_max_age_days: None,
            },
            "alpha.x.test",
        );
        let Err(SettingsError::HostnameConflict { apps, reason }) = err else {
            panic!("expected conflict")
        };
        assert_eq!(
            (apps, reason),
            (vec!["alpha".to_string()], "management_host")
        );
        assert_eq!(
            get_app(&c, "alpha").unwrap().unwrap().hostname,
            "alpha.new.test"
        );
        assert_eq!(
            host_settings(&c).unwrap().max_active_workers,
            4,
            "whole patch rolled back"
        );
        // Landing on an explicit FQDN app is a conflict.
        let err = update_host_settings(
            &mut c,
            &SettingsPatch {
                base_domain: Some(Some("other.test".into())),
                max_active_workers: None,
                storage_floor_bytes: None,
                log_max_bytes: None,
                log_max_age_days: None,
            },
            "m.test",
        );
        let Err(SettingsError::HostnameConflict { apps, reason }) = err else {
            panic!()
        };
        assert_eq!(
            (apps, reason),
            (
                vec!["alpha".to_string(), "fixed".to_string()],
                "hostname_taken"
            )
        );
        // Unsetting while templates are in use is refused.
        let err = update_host_settings(
            &mut c,
            &SettingsPatch {
                base_domain: Some(None),
                max_active_workers: None,
                storage_floor_bytes: None,
                log_max_bytes: None,
                log_max_age_days: None,
            },
            "m.test",
        );
        let Err(SettingsError::HostnameConflict { apps, reason }) = err else {
            panic!()
        };
        assert_eq!(
            (apps, reason),
            (
                vec!["alpha".to_string(), "beta".to_string()],
                "base_domain_in_use"
            )
        );
    }

    #[test]
    fn variables_patch_requires_an_active_key_for_the_target_app() {
        let mut c = mem();
        app(&mut c, "alpha", "alpha.#", "alpha.example.test");
        app(&mut c, "beta", "beta.#", "beta.example.test");
        let key = KeyRow {
            id: "app-key".into(),
            name: "test key".into(),
            token_hash: "test hash".into(),
            scope_type: "app".into(),
            app_id: Some("alpha".into()),
            created_at: now_string(),
            expires_at: Some("2000-01-01T00:00:00Z".into()),
            revoked_at: None,
            last_used_at: None,
            app_permissions: 0,
        };
        insert_key(&mut c, &key).unwrap();
        let patch = [VarChange {
            name: "TEST".into(),
            op: VarOp::Set {
                value: Some("new".into()),
                sealed: None,
                secret: false,
                plain_len: 3,
            },
        }];
        let apply = |c: &mut Connection, app_id| {
            apply_variables(c, app_id, &patch, "m.test", Some("app-key"))
        };
        assert!(matches!(
            apply(&mut c, "beta"),
            Err(PatchError::Key(KeyError::Invalid))
        ));
        assert!(matches!(
            apply(&mut c, "alpha"),
            Err(PatchError::Key(KeyError::Expired))
        ));
        revoke_key(&mut c, &key.id).unwrap();
        assert!(matches!(
            apply(&mut c, "alpha"),
            Err(PatchError::Key(KeyError::Revoked))
        ));
        delete_app_rows(&mut c, "alpha").unwrap();
        app(&mut c, "alpha", "alpha.#", "alpha.example.test");
        assert!(matches!(
            apply(&mut c, "alpha"),
            Err(PatchError::Key(KeyError::Invalid))
        ));
        assert_eq!(get_variable(&c, "alpha", "TEST").unwrap(), None);
        assert_eq!(get_variable(&c, "beta", "TEST").unwrap(), None);
    }

    #[test]
    fn variables_patch_is_atomic_and_enforces_size_and_hostname_rules() {
        let mut c = mem();
        app(&mut c, "alpha", "alpha.#", "alpha.example.test");
        app(&mut c, "beta", "beta.#", "beta.example.test");
        let set = |n: &str, v: &str| VarChange {
            name: n.into(),
            op: VarOp::Set {
                value: Some(v.into()),
                sealed: None,
                secret: false,
                plain_len: v.len(),
            },
        };
        assert!(
            apply_variables(
                &mut c,
                "alpha",
                &[set("A", "1"), set("B", "2")],
                "m.test",
                None
            )
            .is_ok()
        );
        // One bad entry rolls the whole patch back.
        let bad = apply_variables(
            &mut c,
            "alpha",
            &[set("C", "3"), set("PLATFORM_HOSTNAME", "beta.example.test")],
            "m.test",
            None,
        );
        assert!(matches!(bad, Err(PatchError::HostnameTaken)));
        assert!(
            list_variables(&c, "alpha")
                .unwrap()
                .iter()
                .all(|v| v.name != "C")
        );
        assert!(matches!(
            apply_variables(
                &mut c,
                "alpha",
                &[set("PLATFORM_HOSTNAME", "m.test")],
                "m.test",
                None,
            ),
            Err(PatchError::ManagementHost)
        ));
        assert!(matches!(
            apply_variables(&mut c, "nope", &[set("A", "1")], "m.test", None),
            Err(PatchError::AppNotFound)
        ));
        // Size cap across the app.
        let big = "x".repeat(32 * 1024);
        let many: Vec<_> = (0..9).map(|i| set(&format!("BIG{i}"), &big)).collect();
        assert!(matches!(
            apply_variables(&mut c, "alpha", &many, "m.test", None),
            Err(PatchError::TooLarge(_))
        ));
        // Hostname move updates the routing column and reports it.
        let r = apply_variables(
            &mut c,
            "alpha",
            &[set("PLATFORM_HOSTNAME", "notes.#")],
            "m.test",
            None,
        );
        assert!(matches!(r, Err(PatchError::BaseDomainUnset)));
        let r = apply_variables(
            &mut c,
            "alpha",
            &[set("PLATFORM_HOSTNAME", "Notes.Example.Test")],
            "m.test",
            None,
        )
        .ok()
        .unwrap();
        assert!(r.hostname_changed);
        assert_eq!(
            get_app(&c, "alpha").unwrap().unwrap().hostname,
            "notes.example.test"
        );
        assert_eq!(
            get_variable(&c, "alpha", "PLATFORM_HOSTNAME")
                .unwrap()
                .unwrap(),
            "notes.example.test"
        );
        // Mode change is refused while the app is in maintenance.
        c.execute(
            "UPDATE apps SET lifecycle='maintenance' WHERE id='alpha'",
            [],
        )
        .unwrap();
        assert!(matches!(
            apply_variables(
                &mut c,
                "alpha",
                &[set("PLATFORM_MODE", "disabled")],
                "m.test",
                None,
            ),
            Err(PatchError::Busy(_))
        ));
    }

    #[test]
    fn secrets_exist_reflects_key_check_and_sealed_rows() {
        let mut c = mem();
        assert!(!secrets_exist(&c).unwrap());
        app(&mut c, "alpha", "alpha.#", "alpha.example.test");
        c.execute("INSERT INTO app_variables(app_id,name,sealed,secret,updated_at) VALUES('alpha','S',x'00',1,'t')", []).unwrap();
        assert!(secrets_exist(&c).unwrap());
    }

    #[test]
    fn secrets_exist_reflects_notification_settings() {
        let c = mem();
        assert!(!secrets_exist(&c).unwrap());
        assert!(notification_sealed(&c).unwrap().is_none());
        put_notification_sealed(&c, b"sealed").unwrap();
        assert_eq!(notification_sealed(&c).unwrap().unwrap(), b"sealed");
        assert!(secrets_exist(&c).unwrap());
        put_notification_sealed(&c, b"resealed").unwrap();
        assert_eq!(notification_sealed(&c).unwrap().unwrap(), b"resealed");
    }
}
