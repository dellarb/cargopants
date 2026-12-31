//! Platform DB: one SQLite file, durable transactions, explicit forward-only
//! migrations (spec §1). All SQL lives here. Functions take a plain
//! `&mut Connection` so they are testable without the async wrapper.

use crate::keys::AppPermission;
use crate::validate;
use anyhow::{Result, bail};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};

/// Ordered, append-only. `PRAGMA user_version` is the number applied.
const MIGRATIONS: &[&str] = &[
    // 1: Initial schema.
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
    // 2: Releases and the activation intent / last outcome (D13, D20).
    "
    CREATE TABLE releases (
        app_id TEXT NOT NULL REFERENCES apps(id) ON DELETE CASCADE,
        version TEXT NOT NULL,
        content_hash TEXT NOT NULL CHECK (content_hash LIKE 'sha256:%'),
        size_bytes INTEGER NOT NULL CHECK (size_bytes >= 0),
        manifest TEXT NOT NULL,
        uploaded_at TEXT NOT NULL,
        notes TEXT CHECK (notes IS NULL OR length(notes) BETWEEN 1 AND 1000),
        PRIMARY KEY (app_id, version)
    ) STRICT;
    ALTER TABLE apps ADD COLUMN activation_intent TEXT;
    ALTER TABLE apps ADD COLUMN last_activation TEXT;
    ",
    // 3: Scheduled-job discovery per app (D36); removed with the app.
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
    // 4: Dashboard sessions (D10). Only the token hash is stored; a session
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
    // 5: Host notification settings (D41). The whole settings object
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
    // 8: D51 routed hostnames. One row per name an app answers to; the primary name stays
    // mirrored in `apps.hostname`. Every pre-existing app hostname is copied first, as
    // `custom`, so a name that already routed can never be taken by a derived one
    // (`reconcile_generated` adds the derived names afterwards, skipping any that are owned).
    // The single-name `PLATFORM_HOSTNAME` setting is superseded by this table.
    "
    CREATE TABLE app_hostnames (
        hostname TEXT PRIMARY KEY,
        app_id TEXT NOT NULL REFERENCES apps(id) ON DELETE CASCADE,
        kind TEXT NOT NULL CHECK (kind IN ('generated','custom','retained')),
        created_at TEXT NOT NULL
    ) STRICT;
    CREATE INDEX app_hostnames_app ON app_hostnames(app_id);
    INSERT INTO app_hostnames(hostname,app_id,kind,created_at)
        SELECT hostname, id, 'custom', created_at FROM apps;
    DELETE FROM app_variables WHERE name = 'PLATFORM_HOSTNAME';
    ",
    // 9: D59 local backups. Per-app opt-in settings (both triggers off by default), the
    // successful-backup history, and the last attempt outcome. Rows disappear with the
    // app; the archives themselves are rotated by the retention pass.
    "
    CREATE TABLE app_backup_settings (
        app_id TEXT PRIMARY KEY REFERENCES apps(id) ON DELETE CASCADE,
        scheduled INTEGER NOT NULL CHECK (scheduled IN (0,1)),
        interval_minutes INTEGER NOT NULL CHECK (interval_minutes BETWEEN 1 AND 10080),
        pre_activation INTEGER NOT NULL CHECK (pre_activation IN (0,1)),
        keep_scheduled INTEGER NOT NULL CHECK (keep_scheduled BETWEEN 1 AND 100),
        keep_pre_activation INTEGER NOT NULL CHECK (keep_pre_activation BETWEEN 1 AND 100),
        last_attempt_at TEXT,
        last_outcome TEXT CHECK (last_outcome IS NULL OR last_outcome IN ('snapshot','failed','skipped')),
        last_error TEXT,
        updated_at TEXT NOT NULL
    ) STRICT;
    CREATE TABLE app_backups (
        app_id TEXT NOT NULL REFERENCES apps(id) ON DELETE CASCADE,
        snapshot TEXT NOT NULL CHECK (length(snapshot) = 64),
        trigger TEXT NOT NULL CHECK (trigger IN ('scheduled','pre_activation')),
        release TEXT NOT NULL,
        created_at TEXT NOT NULL,
        size_bytes INTEGER NOT NULL CHECK (size_bytes >= 0),
        files INTEGER NOT NULL CHECK (files >= 0),
        PRIMARY KEY (app_id, snapshot)
    ) STRICT;
    CREATE INDEX app_backups_history ON app_backups(app_id, trigger, created_at DESC);
    ",
    // 10: D60 multi-app keys. `keys` is rebuilt only to widen its scope CHECK (SQLite has
    // no ALTER for that); every existing row is copied unchanged, so host and legacy app
    // keys keep their scope and permission bits. A multi-app key has `scope_type='apps'`,
    // no `app_id`, and one `key_app_scopes` row per addressed app: the explicit set is the
    // whole authority, so nothing is implied by an app's name, hostname or later creation.
    "
    CREATE TABLE keys_new (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        token_hash TEXT NOT NULL UNIQUE,
        scope_type TEXT NOT NULL CHECK (scope_type IN ('host','app','apps')),
        app_id TEXT REFERENCES apps(id) ON DELETE CASCADE,
        created_at TEXT NOT NULL,
        expires_at TEXT,
        revoked_at TEXT,
        last_used_at TEXT,
        app_permissions INTEGER NOT NULL DEFAULT 0 CHECK (app_permissions BETWEEN 0 AND 63),
        CHECK ((scope_type = 'host' AND app_id IS NULL)
            OR (scope_type = 'app' AND app_id IS NOT NULL)
            OR (scope_type = 'apps' AND app_id IS NULL))
    ) STRICT;
    INSERT INTO keys_new(id,name,token_hash,scope_type,app_id,created_at,expires_at,revoked_at,last_used_at,app_permissions)
        SELECT id,name,token_hash,scope_type,app_id,created_at,expires_at,revoked_at,last_used_at,app_permissions FROM keys;
    DROP TABLE keys;
    ALTER TABLE keys_new RENAME TO keys;
    CREATE INDEX keys_app ON keys(app_id);
    CREATE TABLE key_app_scopes (
        key_id TEXT NOT NULL REFERENCES keys(id) ON DELETE CASCADE,
        app_id TEXT NOT NULL REFERENCES apps(id) ON DELETE CASCADE,
        permissions INTEGER NOT NULL CHECK (permissions BETWEEN 0 AND 31),
        PRIMARY KEY (key_id, app_id)
    ) STRICT;
    CREATE INDEX key_app_scopes_app ON key_app_scopes(app_id);
    ",
    // 11: D64: what an app-set key may do to the app set itself. A separate table, so no
    // existing key row is rewritten; a key without a row can neither create nor delete.
    "
    CREATE TABLE key_app_management (
        key_id TEXT PRIMARY KEY REFERENCES keys(id) ON DELETE CASCADE,
        can_create INTEGER NOT NULL CHECK (can_create IN (0,1)),
        max_apps INTEGER CHECK (max_apps IS NULL OR max_apps >= 1),
        can_delete INTEGER NOT NULL CHECK (can_delete IN (0,1)),
        CHECK (can_create = 1 OR max_apps IS NULL)
    ) STRICT;
    ",
    // 12: D69. Administer this app now means the full app grant (every ordinary grant plus
    // native superuser management), so the old narrow bit must not be carried over: it would
    // silently become far more powerful. Clearing it keeps every other grant on the key and
    // upgrades nothing; a holder re-issues or edits the key to choose full Admin on purpose.
    "
    UPDATE keys SET app_permissions = app_permissions & ~16 WHERE app_permissions & 16 != 0;
    UPDATE key_app_scopes SET permissions = permissions & ~16 WHERE permissions & 16 != 0;
    ",
    // 13: D76 host grants for an app's native admin. One row per mint: the single-use
    // exchange code (hash only) and, once exchanged, the grant cookie (hash only). A grant
    // disappears with the dashboard session that issued it, or with its app.
    "
    CREATE TABLE admin_grants (
        id TEXT PRIMARY KEY,
        code_hash TEXT NOT NULL UNIQUE,
        app_id TEXT NOT NULL REFERENCES apps(id) ON DELETE CASCADE,
        session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
        created_at TEXT NOT NULL,
        code_expires_at TEXT NOT NULL,
        used_at TEXT,
        cookie_hash TEXT UNIQUE,
        expires_at TEXT
    ) STRICT;
    CREATE INDEX admin_grants_session ON admin_grants(session_id);
    CREATE INDEX admin_grants_app ON admin_grants(app_id);
    ",
    // 14: D77 a key can be switched off and on again without revoking it.
    "
    ALTER TABLE keys ADD COLUMN enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0,1));
    ",
    // 15: D80 one archive format. A manual trigger beside the scheduled and pre-activation
    // ones (the `trigger` CHECK is widened by rebuilding `app_backups`, which no other table
    // references), what each archive holds (`variables`, `data`) and per-trigger lens
    // settings. Archives taken before this carry data and no variables.
    "
    CREATE TABLE app_backups_new (
        app_id TEXT NOT NULL REFERENCES apps(id) ON DELETE CASCADE,
        snapshot TEXT NOT NULL CHECK (length(snapshot) = 64),
        trigger TEXT NOT NULL CHECK (trigger IN ('scheduled','pre_activation','manual')),
        release TEXT NOT NULL,
        created_at TEXT NOT NULL,
        size_bytes INTEGER NOT NULL CHECK (size_bytes >= 0),
        files INTEGER NOT NULL CHECK (files >= 0),
        variables INTEGER NOT NULL DEFAULT 0 CHECK (variables IN (0,1)),
        data INTEGER NOT NULL DEFAULT 1 CHECK (data IN (0,1)),
        PRIMARY KEY (app_id, snapshot)
    ) STRICT;
    INSERT INTO app_backups_new(app_id,snapshot,trigger,release,created_at,size_bytes,files)
        SELECT app_id,snapshot,trigger,release,created_at,size_bytes,files FROM app_backups;
    DROP TABLE app_backups;
    ALTER TABLE app_backups_new RENAME TO app_backups;
    CREATE INDEX app_backups_history ON app_backups(app_id, trigger, created_at DESC);
    ALTER TABLE app_backup_settings ADD COLUMN keep_manual INTEGER NOT NULL DEFAULT 3 CHECK (keep_manual BETWEEN 1 AND 100);
    ALTER TABLE app_backup_settings ADD COLUMN scheduled_variables INTEGER NOT NULL DEFAULT 1 CHECK (scheduled_variables IN (0,1));
    ALTER TABLE app_backup_settings ADD COLUMN scheduled_data INTEGER NOT NULL DEFAULT 1 CHECK (scheduled_data IN (0,1));
    ALTER TABLE app_backup_settings ADD COLUMN pre_variables INTEGER NOT NULL DEFAULT 1 CHECK (pre_variables IN (0,1));
    ALTER TABLE app_backup_settings ADD COLUMN pre_data INTEGER NOT NULL DEFAULT 1 CHECK (pre_data IN (0,1));
    ",
    // 16: Preserve previous app state until restore commits or rolls back.
    "
    CREATE TABLE app_restore_state (
        app_id TEXT PRIMARY KEY REFERENCES apps(id) ON DELETE CASCADE,
        state TEXT NOT NULL,
        created_at TEXT NOT NULL
    ) STRICT;
    ",
    // 17: D83 host-level backup policy. Per-app settings are gone: named schedules and one
    // deploy policy (seeded enabled, all apps, 3 kept) live on the host. Existing archives
    // stay as they are: scheduled ones keep no schedule (so no schedule's retention touches
    // them) and pre-activation ones are the Deploy type. Old interval schedules are dropped.
    "
    CREATE TABLE backup_schedules (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 80),
        selection TEXT NOT NULL CHECK (selection IN ('all','include','exclude')),
        apps TEXT NOT NULL,
        cron TEXT NOT NULL,
        variables INTEGER NOT NULL CHECK (variables IN (0,1)),
        data INTEGER NOT NULL CHECK (data IN (0,1)),
        keep INTEGER NOT NULL CHECK (keep BETWEEN 1 AND 100),
        enabled INTEGER NOT NULL CHECK (enabled IN (0,1)),
        created_at TEXT NOT NULL,
        cursor_at TEXT NOT NULL,
        last_run_at TEXT,
        last_result TEXT CHECK (last_result IS NULL OR last_result IN ('ok','failed','skipped')),
        last_detail TEXT
    ) STRICT;
    CREATE TABLE backup_policy (
        id INTEGER PRIMARY KEY CHECK (id = 1),
        enabled INTEGER NOT NULL CHECK (enabled IN (0,1)),
        selection TEXT NOT NULL CHECK (selection IN ('all','include','exclude')),
        apps TEXT NOT NULL,
        keep INTEGER NOT NULL CHECK (keep BETWEEN 1 AND 100)
    ) STRICT;
    INSERT INTO backup_policy(id,enabled,selection,apps,keep) VALUES (1,1,'all','[]',3);
    ALTER TABLE app_backups ADD COLUMN schedule_id TEXT;
    ALTER TABLE app_backups ADD COLUMN notes TEXT CHECK (notes IS NULL OR length(notes) <= 500);
    DROP TABLE app_backup_settings;
    ",
    // 18: D84 per-app PocketBase runtime pins. Every existing app keeps exactly the runtime it
    // ran before pins existed (`runtime::LEGACY`), never the newest. An archive records the
    // runtime it was captured with; rows from earlier builds leave it unknown.
    "
    ALTER TABLE apps ADD COLUMN pocketbase TEXT NOT NULL DEFAULT '0.43.1' CHECK (length(pocketbase) BETWEEN 1 AND 32);
    ALTER TABLE app_backups ADD COLUMN pocketbase TEXT;
    ",
    // 19: D85 Upload Releases is its own app permission (bit 64), so both permission columns
    // widen their CHECK by rebuilding (a CHECK cannot be altered). Every key that held Deploy
    // keeps its behaviour by also gaining Upload Releases. A release records when it was
    // first activated (`activated_at`); existing releases count as activated, so only
    // releases uploaded from now on can be Staged.
    "
    CREATE TABLE keys_new (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        token_hash TEXT NOT NULL UNIQUE,
        scope_type TEXT NOT NULL CHECK (scope_type IN ('host','app','apps')),
        app_id TEXT REFERENCES apps(id) ON DELETE CASCADE,
        created_at TEXT NOT NULL,
        expires_at TEXT,
        revoked_at TEXT,
        last_used_at TEXT,
        app_permissions INTEGER NOT NULL DEFAULT 0 CHECK (app_permissions BETWEEN 0 AND 127),
        enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0,1)),
        CHECK ((scope_type = 'host' AND app_id IS NULL)
            OR (scope_type = 'app' AND app_id IS NOT NULL)
            OR (scope_type = 'apps' AND app_id IS NULL))
    ) STRICT;
    INSERT INTO keys_new(id,name,token_hash,scope_type,app_id,created_at,expires_at,revoked_at,last_used_at,app_permissions,enabled)
        SELECT id,name,token_hash,scope_type,app_id,created_at,expires_at,revoked_at,last_used_at,
               CASE WHEN app_permissions & 1 != 0 THEN app_permissions | 64 ELSE app_permissions END,enabled FROM keys;
    DROP TABLE keys;
    ALTER TABLE keys_new RENAME TO keys;
    CREATE INDEX keys_app ON keys(app_id);
    CREATE TABLE key_app_scopes_new (
        key_id TEXT NOT NULL REFERENCES keys(id) ON DELETE CASCADE,
        app_id TEXT NOT NULL REFERENCES apps(id) ON DELETE CASCADE,
        permissions INTEGER NOT NULL CHECK (permissions BETWEEN 0 AND 127),
        PRIMARY KEY (key_id, app_id)
    ) STRICT;
    INSERT INTO key_app_scopes_new(key_id,app_id,permissions)
        SELECT key_id,app_id,CASE WHEN permissions & 1 != 0 THEN permissions | 64 ELSE permissions END FROM key_app_scopes;
    DROP TABLE key_app_scopes;
    ALTER TABLE key_app_scopes_new RENAME TO key_app_scopes;
    CREATE INDEX key_app_scopes_app ON key_app_scopes(app_id);
    ALTER TABLE releases ADD COLUMN activated_at TEXT;
    UPDATE releases SET activated_at = uploaded_at;
    ",
    // 20: D95 trusted extensions. Host enablement (no row is enabled), per-app grants that
    // persist independently of releases, and declarations migrated for releases that predate
    // the manifest `extensions` object. The D94 grant setting becomes a grant row, every
    // release of an app that held it declares PDFium as optional (so nothing it could do
    // before is lost and nothing new is granted), and the old setting is deleted.
    // D103: the runtime this schema describes is removed by step 21, which drops these tables
    // again on upgrade and on a fresh database; the step stays so schema numbers are stable.
    "
    CREATE TABLE extension_settings (
        extension_id TEXT PRIMARY KEY CHECK (length(extension_id) BETWEEN 1 AND 64),
        enabled INTEGER NOT NULL CHECK (enabled IN (0,1)),
        updated_at TEXT NOT NULL
    ) STRICT;
    CREATE TABLE extension_grants (
        app_id TEXT NOT NULL REFERENCES apps(id) ON DELETE CASCADE,
        extension_id TEXT NOT NULL CHECK (length(extension_id) BETWEEN 1 AND 64),
        granted_at TEXT NOT NULL,
        PRIMARY KEY (app_id, extension_id)
    ) STRICT;
    CREATE INDEX extension_grants_extension ON extension_grants(extension_id);
    CREATE TABLE legacy_release_extensions (
        app_id TEXT NOT NULL,
        version TEXT NOT NULL,
        extension_id TEXT NOT NULL,
        requirement TEXT NOT NULL CHECK (requirement IN ('required','optional')),
        PRIMARY KEY (app_id, version, extension_id),
        FOREIGN KEY (app_id, version) REFERENCES releases(app_id, version) ON DELETE CASCADE
    ) STRICT;
    INSERT OR IGNORE INTO extension_grants(app_id, extension_id, granted_at)
        SELECT app_id, 'pdfium', updated_at FROM app_variables
        WHERE name = 'PLATFORM_ADDON_PDF_READER' AND secret = 0 AND value = 'on';
    INSERT OR IGNORE INTO legacy_release_extensions(app_id, version, extension_id, requirement)
        SELECT r.app_id, r.version, 'pdfium', 'optional' FROM releases r
        JOIN extension_grants g ON g.app_id = r.app_id AND g.extension_id = 'pdfium';
    DELETE FROM app_variables WHERE name = 'PLATFORM_ADDON_PDF_READER';
    ",
    // 21: D98 optional-extension declines. A host can acknowledge an optional declaration it
    // does not want to grant; the acknowledgement is scoped to the release version that made
    // the declaration, so a new active release asks again. It changes no access.
    // D103: the runtime this schema describes is removed by step 22, which drops these tables
    // again on upgrade and on a fresh database; the step stays so schema numbers are stable.
    "
    CREATE TABLE extension_declines (
        app_id TEXT NOT NULL REFERENCES apps(id) ON DELETE CASCADE,
        extension_id TEXT NOT NULL CHECK (length(extension_id) BETWEEN 1 AND 64),
        release_version TEXT NOT NULL CHECK (length(release_version) BETWEEN 1 AND 64),
        declined_at TEXT NOT NULL,
        PRIMARY KEY (app_id, extension_id, release_version)
    ) STRICT;
    ",
    // 22: D103 removed the bundled extension runtime. The tables steps 20 and 21 created are
    // dropped with everything they held (no grant, host setting or decline survives), and the
    // pre-D95 PDF grant setting with them, so a database written by any earlier build upgrades
    // with every app, release, variable, key, backup and session intact. A fresh database
    // reaches the same schema: steps 20 and 21 create the tables and this one drops them.
    // Nothing else in the database, and nothing in app data (pb_data), is touched.
    "
    DROP TABLE IF EXISTS extension_declines;
    DROP TABLE IF EXISTS extension_grants;
    DROP TABLE IF EXISTS extension_settings;
    DROP TABLE IF EXISTS legacy_release_extensions;
    DELETE FROM app_variables WHERE name = 'PLATFORM_ADDON_PDF_READER';
    ",
    // 23: D106. Existing and imported ZIPs have no Restic repository ID.
    "ALTER TABLE app_backups ADD COLUMN repository TEXT;",
    // 24: D107. A pending row owns a durable staged directory until publication.
    "ALTER TABLE app_backups ADD COLUMN deploy_state TEXT CHECK
        (deploy_state IS NULL OR (trigger='pre_activation' AND deploy_state IN ('pending','failed','fallback')));",
    // 25: D108 managed mail relay. One sealed upstream account for the host, and one row per
    // opted-in app: the hash of its revocable relay credential and its sealed prior settings.
    "
    CREATE TABLE host_mail (
        singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
        sealed BLOB NOT NULL
    ) STRICT;
    CREATE TABLE app_mail (
        app_id TEXT PRIMARY KEY REFERENCES apps(id) ON DELETE CASCADE,
        credential_hash BLOB NOT NULL,
        sender_name TEXT NOT NULL
    ) STRICT;
    ",
    // 26: D112. Backfill once. The insert trigger covers provisioning and every
    // import path, including a copy under the original name.
    "
    ALTER TABLE app_backups DROP COLUMN deploy_state;
    ALTER TABLE app_backups ADD COLUMN app_uuid TEXT;
    ALTER TABLE apps ADD COLUMN app_uuid TEXT NOT NULL DEFAULT '';
    CREATE TRIGGER assign_app_uuid AFTER INSERT ON apps WHEN NEW.app_uuid = ''
    BEGIN
        UPDATE apps SET app_uuid = lower(hex(randomblob(4)) || '-' || hex(randomblob(2)) || '-4' ||
        substr(hex(randomblob(2)),2) || '-' || substr('89ab',1+(random() & 3),1) ||
        substr(hex(randomblob(2)),2) || '-' || hex(randomblob(6))) WHERE id = NEW.id;
    END;
    UPDATE apps SET app_uuid = lower(hex(randomblob(4)) || '-' || hex(randomblob(2)) || '-4' ||
        substr(hex(randomblob(2)),2) || '-' || substr('89ab',1+(random() & 3),1) ||
        substr(hex(randomblob(2)),2) || '-' || hex(randomblob(6)));
    CREATE UNIQUE INDEX apps_uuid ON apps(app_uuid);
    CREATE TRIGGER immutable_app_uuid BEFORE UPDATE OF app_uuid ON apps
    WHEN OLD.app_uuid <> '' AND OLD.app_uuid <> NEW.app_uuid
    BEGIN SELECT RAISE(ABORT, 'immutable application UUID'); END;
    ",
    // D127. Clear legacy data, user and admin bits before reusing bit 2.
    // Preserve explicit upload/deploy and the single-app explicit-object marker.
    "
    UPDATE keys SET app_permissions = (app_permissions & 65) | 32
      WHERE scope_type='app' AND (app_permissions & 30) != 0;
    UPDATE key_app_scopes SET permissions = permissions & 65 WHERE (permissions & 30) != 0;
    ",
    // D32: persist only the latest complete sample, tied to this app incarnation.
    "CREATE TABLE storage_samples (
        app_uuid TEXT PRIMARY KEY REFERENCES apps(app_uuid) ON DELETE CASCADE,
        measured_at TEXT NOT NULL, data INTEGER NOT NULL, releases INTEGER NOT NULL, logs INTEGER NOT NULL
    );",
    // D135: the per-app switch. A column, so backups and imports never carry the grant.
    "ALTER TABLE apps ADD COLUMN custom_runtime INTEGER NOT NULL DEFAULT 0;",
    // D159: an app key's second credential and the one-time claim that mints it. Hashes only.
    "ALTER TABLE keys ADD COLUMN secondary_hash TEXT;
     ALTER TABLE keys ADD COLUMN claim_hash TEXT;
     ALTER TABLE keys ADD COLUMN claim_expires_at TEXT;
     CREATE UNIQUE INDEX keys_secondary ON keys(secondary_hash);
     CREATE UNIQUE INDEX keys_claim ON keys(claim_hash);",
];

/// D60, D85: the migrations that rebuild the key tables. SQLite's documented rebuild procedure
/// runs with foreign keys off, and the copy is verified with `foreign_key_check` before they
/// come back on, so a bad copy refuses to start instead of shipping.
const REBUILD_MIGRATIONS: [usize; 2] = [10, 19];

fn is_rebuild(i: usize) -> bool {
    REBUILD_MIGRATIONS.contains(&(i + 1))
}

/// D58: the optional release note, present once the release table exists. Migration 2
/// creates the column for a fresh database and every later migration adds it when it is
/// missing, so a database from any earlier build (including one whose release test reset
/// `user_version` to 7) reaches the same release schema instead of failing.
const RELEASES_HAVE_NOTES: &str = "ALTER TABLE releases ADD COLUMN notes TEXT CHECK (notes IS NULL OR length(notes) BETWEEN 1 AND 1000);";

/// D12/D84: check runtime pins and read the key check value under the gateway lock, before open() migrates.
/// The meta table exists from schema 1. An interrupted first boot can leave
/// an empty database without that table.
pub fn startup_check(path: &Path) -> Result<Option<Vec<u8>>> {
    if !path.try_exists()? {
        return Ok(None);
    }
    let c = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    if !c.table_exists(None, c"meta")? {
        return Ok(None);
    }
    // Earlier schemas get the legacy runtime when migration 18 adds the pin.
    let sql = if has_column(&c, "apps", "pocketbase")? {
        "SELECT id, pocketbase FROM apps ORDER BY id"
    } else {
        "SELECT id, NULL FROM apps ORDER BY id"
    };
    let mut stmt = c.prepare(sql)?;
    let mut rows = stmt.query([])?;
    let mut missing = Vec::new();
    while let Some(row) = rows.next()? {
        let pin: Option<String> = row.get(1)?;
        let pin = pin.as_deref().unwrap_or(crate::runtime::LEGACY);
        if !crate::runtime::is_supported(pin) {
            let id: String = row.get(0)?;
            missing.push(format!("{id} (PocketBase {pin})"));
        }
    }
    if !missing.is_empty() {
        bail!(
            "this image does not bundle the PocketBase runtime these apps are pinned to: {}; \
             use a compatible image that bundles it (supported here: {}). No migrations ran.",
            missing.join(", "),
            crate::runtime::supported().join(", ")
        );
    }
    Ok(meta_get(&c, "key_check")?)
}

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
        // D60: a table rebuild cannot run with foreign keys enforced (the DROP would cascade
        // into `sessions`). The pragma is a no-op inside a transaction, so it is set around it.
        let rebuild = is_rebuild(i);
        if rebuild {
            c.pragma_update(None, "foreign_keys", "OFF")?;
        }
        let outcome = migrate_step(c, i, sql);
        if rebuild {
            let checked = outcome.and_then(|()| foreign_keys_sound(c));
            c.pragma_update(None, "foreign_keys", "ON")?;
            checked?;
        } else {
            outcome?;
        }
    }
    Ok(())
}

fn migrate_step(c: &mut Connection, i: usize, sql: &str) -> Result<()> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(sql)?;
    // D58: the release table carries the optional note once the release schema exists
    // (migration 2). Idempotent by inspection, so an intermediate build's database
    // migrates cleanly instead of failing on a duplicate column.
    if i >= 1 && !has_column(&tx, "releases", "notes")? {
        tx.execute_batch(RELEASES_HAVE_NOTES)?;
    }
    tx.pragma_update(None, "user_version", i + 1)?;
    tx.commit()?;
    Ok(())
}

/// D60: after a table rebuild, every remaining foreign key must still resolve.
fn foreign_keys_sound(c: &Connection) -> Result<()> {
    let broken: i64 = c.query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| {
        r.get(0)
    })?;
    if broken > 0 {
        bail!("the D60 key-scope migration left {broken} broken foreign key(s); refusing to start");
    }
    Ok(())
}

fn has_column(c: &Connection, table: &str, column: &str) -> Result<bool> {
    let mut stmt = c.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        if row.get::<_, String>(1)? == column {
            return Ok(true);
        }
    }
    Ok(false)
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

/// D105: the `meta` key of an app's sealed named-superuser handoff credential.
pub fn handoff_key(app: &str) -> String {
    format!("{HANDOFF_PREFIX}{app}")
}
const HANDOFF_PREFIX: &str = "admin_handoff:";

/// D111: the `meta` key of an app's pending managed-access change.
pub fn access_pending_key(app: &str) -> String {
    format!("{ACCESS_PENDING_PREFIX}{app}")
}
pub const ACCESS_PENDING_PREFIX: &str = "managed_access_pending:";

pub fn handoff_forget(c: &Connection, app: &str) -> rusqlite::Result<()> {
    c.execute("DELETE FROM meta WHERE key = ?1", [handoff_key(app)])?;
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
    /// D77: a disabled key keeps its row, scope and token but cannot authenticate.
    pub enabled: bool,
}

/// D60: one app's entry in a multi-app key's explicit scope list. `permissions` holds the
/// same five app bits as a single-app key (`0` is a deliberate "no duty on this app").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyAppScope {
    pub app: String,
    pub permissions: u8,
}

/// D64: the optional app-management duties of an app-set key. `max_apps` is the cap on the
/// number of distinct apps the key reaches (existing grants included) and is `None` only
/// for an explicit "unlimited"; it has no meaning while `create` is off.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeyAppManagement {
    pub create: bool,
    pub max_apps: Option<u32>,
    pub delete: bool,
}

impl KeyAppManagement {
    pub fn is_none(&self) -> bool {
        !self.create && !self.delete
    }
}

/// Why a key cannot take another app right now (D64).
#[derive(Debug, PartialEq, Eq)]
pub enum SlotError {
    Key(KeyError),
    NotAllowed,
    LimitReached(u32),
}

#[derive(Debug, PartialEq, Eq)]
pub enum KeyError {
    Invalid,
    Revoked,
    Expired,
    Disabled,
    /// The key still reaches the app but no longer holds the permission the operation needs.
    Forbidden,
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
        if !self.enabled {
            return Err(KeyError::Disabled);
        }
        Ok(())
    }
}

const KEY_COLS: &str = "id,name,token_hash,scope_type,app_id,created_at,expires_at,revoked_at,last_used_at,app_permissions,enabled";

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
        enabled: r.get(10)?,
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

/// D45: the name of the host key the management-key variable owns. It is visible in
/// `GET /keys` like any other key name; the value is never stored, only its hash.
pub const MANAGEMENT_KEY_NAME: &str = "management";
/// D122: the name D3 gave a key registered once under the retired first-start variable.
const RETIRED_KEY_NAME: &str = "bootstrap";
/// D139: the name of the host key generated on a first start without a management key.
pub const FIRST_RUN_KEY_NAME: &str = "first-run";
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
    /// D122: an unowned row that already carries the configured value is now this variable's.
    Adopted { id: String },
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
        // D122: the key registered under the retired first-start variable, or left behind when
        // this variable was unset, is the same operator-held credential: take it over.
        let adopt = owned.is_none()
            && [MANAGEMENT_KEY_NAME, RETIRED_KEY_NAME, FIRST_RUN_KEY_NAME]
                .contains(&other.name.as_str())
            && other.scope_type == "host"
            && other.revoked_at.is_none()
            && other.enabled;
        if adopt {
            meta_set(&tx, MANAGEMENT_KEY_META, other.id.as_bytes())?;
            tx.execute(
                "UPDATE keys SET expires_at=NULL, name=?2 WHERE id=?1",
                params![other.id, MANAGEMENT_KEY_NAME],
            )?;
            tx.commit()?;
            return Ok(ManagementKeyOutcome::Adopted { id: other.id });
        }
        if owned.as_deref() != Some(other.id.as_str()) {
            return Ok(ManagementKeyOutcome::Collision {
                id: other.id,
                name: other.name,
            });
        }
        if other.revoked_at.is_none()
            && other.enabled
            && other.expires_at.is_none()
            && other.scope_type == "host"
            && other.name == MANAGEMENT_KEY_NAME
        {
            return Ok(ManagementKeyOutcome::Unchanged { id: other.id });
        }
        tx.execute(
            "UPDATE keys SET revoked_at=NULL, enabled=1, expires_at=NULL, scope_type='host', app_id=NULL, name=?2 WHERE id=?1",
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
                    "UPDATE keys SET token_hash=?2, revoked_at=NULL, enabled=1, expires_at=NULL, scope_type='host', app_id=NULL, name=?3 WHERE id=?1",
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

/// D139: register a generated host key when no key was ever registered; false otherwise.
/// It is an ordinary host key: listed, revocable, and never registered again after that.
pub fn register_first_run_key(
    c: &mut Connection,
    token_hash: &str,
    id: &str,
) -> rusqlite::Result<bool> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if bootstrap_done(&tx)? || any_key(&tx)? {
        return Ok(false);
    }
    tx.execute(
        "INSERT INTO keys(id,name,token_hash,scope_type,created_at) VALUES(?1,?2,?3,'host',?4)",
        params![id, FIRST_RUN_KEY_NAME, token_hash, now_string()],
    )?;
    meta_set(&tx, "bootstrap_done", b"1")?;
    tx.commit()?;
    Ok(true)
}

fn insert_management_key(tx: &Transaction, id: &str, token_hash: &str) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO keys(id,name,token_hash,scope_type,created_at) VALUES(?1,?2,?3,'host',?4)",
        params![id, MANAGEMENT_KEY_NAME, token_hash, now_string()],
    )?;
    meta_set(tx, MANAGEMENT_KEY_META, id.as_bytes())?;
    Ok(())
}

fn insert_key_row(c: &Connection, k: &KeyRow) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO keys(id,name,token_hash,scope_type,app_id,created_at,expires_at,app_permissions) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
        params![k.id, k.name, k.token_hash, k.scope_type, k.app_id, k.created_at, k.expires_at, k.app_permissions],
    )?;
    Ok(())
}

pub fn insert_key(c: &mut Connection, k: &KeyRow) -> rusqlite::Result<()> {
    insert_key_row(c, k)
}

/// D60: the key row and its explicit per-app scopes commit together, so a multi-app key
/// can never exist with half a scope list.
pub fn insert_scoped_key(
    c: &mut Connection,
    k: &KeyRow,
    scopes: &[KeyAppScope],
    management: &KeyAppManagement,
) -> rusqlite::Result<()> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    insert_key_row(&tx, k)?;
    if !management.is_none() {
        tx.execute(
            "INSERT INTO key_app_management(key_id,can_create,max_apps,can_delete) VALUES(?1,?2,?3,?4)",
            params![k.id, management.create, management.max_apps, management.delete],
        )?;
    }
    for s in scopes {
        tx.execute(
            "INSERT INTO key_app_scopes(key_id,app_id,permissions) VALUES(?1,?2,?3)",
            params![k.id, s.app, s.permissions],
        )?;
    }
    tx.commit()
}

/// D64: the key's app-management duties; a key without a row has none.
pub fn key_app_management(c: &Connection, key_id: &str) -> rusqlite::Result<KeyAppManagement> {
    Ok(c.query_row(
        "SELECT can_create, max_apps, can_delete FROM key_app_management WHERE key_id = ?1",
        [key_id],
        |r| {
            Ok(KeyAppManagement {
                create: r.get::<_, i64>(0)? == 1,
                max_apps: r.get(1)?,
                delete: r.get::<_, i64>(2)? == 1,
            })
        },
    )
    .optional()?
    .unwrap_or_default())
}

/// D64: may this key take one more app right now? Checked against the stored row, never a
/// copy loaded earlier, so a revoked, expired, narrowed or full key is refused at the moment
/// of use. The count is every distinct app the key reaches, however it came to hold it.
pub fn check_app_slot(c: &Connection, key_id: &str) -> Result<(), SlotError> {
    let key = key_by_id(c, key_id)
        .map_err(|_| SlotError::NotAllowed)?
        .ok_or(SlotError::Key(KeyError::Invalid))?;
    key.check_active().map_err(SlotError::Key)?;
    let m = key_app_management(c, key_id).map_err(|_| SlotError::NotAllowed)?;
    if key.scope_type != "apps" || !m.create {
        return Err(SlotError::NotAllowed);
    }
    if let Some(max) = m.max_apps {
        let held: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM key_app_scopes WHERE key_id = ?1",
                [key_id],
                |r| r.get(0),
            )
            .map_err(|_| SlotError::NotAllowed)?;
        if held >= i64::from(max) {
            return Err(SlotError::LimitReached(max));
        }
    }
    Ok(())
}

/// D64: publish a newly created app to the creating key in the creation transaction: the
/// slot is re-checked, and the grant is the Deploy bundle (Deploy + Upload Releases; no PocketBase delegation).
pub fn grant_created_app(tx: &Transaction, key_id: &str, app_id: &str) -> Result<(), SlotError> {
    check_app_slot(tx, key_id)?;
    tx.execute(
        "INSERT INTO key_app_scopes(key_id,app_id,permissions) VALUES(?1,?2,?3)",
        params![key_id, app_id, crate::keys::AppPermissions::DEPLOY_BUNDLE],
    )
    .map_err(|_| SlotError::NotAllowed)?;
    Ok(())
}

/// D64: may this key delete this app right now? The key must be live, hold the delete duty,
/// and still reach the app.
pub fn check_app_delete(c: &Connection, key_id: &str, app_id: &str) -> Result<(), SlotError> {
    let key = key_by_id(c, key_id)
        .map_err(|_| SlotError::NotAllowed)?
        .ok_or(SlotError::Key(KeyError::Invalid))?;
    key.check_active().map_err(SlotError::Key)?;
    let m = key_app_management(c, key_id).map_err(|_| SlotError::NotAllowed)?;
    let reaches = matches!(key_app_permission(c, &key, app_id), Ok(Some(_)));
    if key.scope_type != "apps" || !m.delete || !reaches {
        return Err(SlotError::NotAllowed);
    }
    Ok(())
}

/// D60: the explicit scope list, ordered by app ID. Empty for a host or single-app key.
pub fn key_app_scopes(c: &Connection, key_id: &str) -> rusqlite::Result<Vec<KeyAppScope>> {
    let mut stmt = c.prepare(
        "SELECT app_id, permissions FROM key_app_scopes WHERE key_id = ?1 ORDER BY app_id",
    )?;
    stmt.query_map([key_id], |r| {
        Ok(KeyAppScope {
            app: r.get(0)?,
            permissions: r.get(1)?,
        })
    })?
    .collect()
}

/// D60: what this key may do on the addressed app, from that app's own entry only. `None`
/// means the key holds no scope for it (absent, or removed with a deleted app), so every
/// caller must fail closed. Host and single-app keys are unchanged: the latter answers for
/// its own app and nothing else, and no two entries are ever combined.
pub fn key_app_permission(
    c: &Connection,
    key: &KeyRow,
    app_id: &str,
) -> rusqlite::Result<Option<u8>> {
    match key.scope_type.as_str() {
        "app" if key.app_id.as_deref() == Some(app_id) => Ok(Some(key.app_permissions)),
        "apps" => c
            .query_row(
                "SELECT permissions FROM key_app_scopes WHERE key_id = ?1 AND app_id = ?2",
                params![key.id, app_id],
                |r| r.get(0),
            )
            .optional(),
        _ => Ok(None),
    }
}

/// D85/D69: does this key, right now, hold `required` on this app, expanded the way route
/// enforcement reads it and from the addressed
/// app's own entry only (D60)? A key with no entry for the app is `Invalid` (indistinguishable
/// from a missing app); an entry without the permission is `Forbidden`. Active-state is checked
/// too, so in-flight operations recheck everything in one place.
pub fn check_key_app_permission(
    c: &Connection,
    key_id: &str,
    app_id: &str,
    required: crate::keys::AppPermission,
) -> rusqlite::Result<Result<(), KeyError>> {
    let Some(key) = key_by_id(c, key_id)? else {
        return Ok(Err(KeyError::Invalid));
    };
    let Some(bits) = key_app_permission(c, &key, app_id)? else {
        return Ok(Err(KeyError::Invalid));
    };
    if let Err(e) = key.check_active() {
        return Ok(Err(e));
    }
    if bits & required as u8 == 0 {
        return Ok(Err(KeyError::Forbidden));
    }
    Ok(Ok(()))
}

pub fn key_by_hash(c: &Connection, hash: &str) -> rusqlite::Result<Option<KeyRow>> {
    c.query_row(
        // D159: either credential of one key. A claim code is deliberately not matched.
        &format!("SELECT {KEY_COLS} FROM keys WHERE token_hash = ?1 OR secondary_hash = ?1"),
        [hash],
        key_row,
    )
    .optional()
}

/// D159: how long a claim code can be redeemed.
pub const CLAIM_LIFETIME_SECONDS: i64 = 15 * 60;

/// D159: give a key a fresh claim, returning its expiry (never later than the key's own).
/// `None`, storing nothing, for a host key and for a revoked or expired one.
pub fn issue_claim(c: &Connection, id: &str, claim_hash: &str) -> rusqlite::Result<Option<String>> {
    let Some(key) = key_by_id(c, id)? else {
        return Ok(None);
    };
    if key.scope_type == "host"
        || matches!(
            key.check_active(),
            Err(KeyError::Revoked | KeyError::Expired)
        )
    {
        return Ok(None);
    }
    let mut until = now() + time::Duration::seconds(CLAIM_LIFETIME_SECONDS);
    if let Some(end) = key.expires_at.as_deref().and_then(parse_time) {
        until = until.min(end);
    }
    let until = fmt(until);
    c.execute(
        "UPDATE keys SET claim_hash = ?2, claim_expires_at = ?3 WHERE id = ?1",
        params![id, claim_hash, until],
    )?;
    Ok(Some(until))
}

/// D159: forget the secondary credential and any unredeemed claim.
fn drop_secondary(c: &Connection, id: &str) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE keys SET secondary_hash = NULL, claim_hash = NULL, claim_expires_at = NULL WHERE id = ?1",
        [id],
    )?;
    Ok(())
}

#[derive(Debug)]
pub enum ClaimOutcome {
    Claimed(Box<KeyRow>),
    /// Unknown, already used, replaced by a rotation, or expired.
    Invalid,
    /// The key behind the claim cannot authenticate; the claim is not consumed.
    Refused(KeyError),
}

/// D159: check the key, consume the claim and store the secondary in one transaction.
pub fn redeem_claim(
    c: &mut Connection,
    claim_hash: &str,
    secondary_hash: &str,
) -> rusqlite::Result<ClaimOutcome> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let found: Option<(String, String)> = tx
        .query_row(
            "SELECT id, claim_expires_at FROM keys WHERE claim_hash = ?1",
            [claim_hash],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((id, until)) = found else {
        return Ok(ClaimOutcome::Invalid);
    };
    let Some(key) = key_by_id(&tx, &id)? else {
        return Ok(ClaimOutcome::Invalid);
    };
    if let Err(e) = key.check_active() {
        return Ok(ClaimOutcome::Refused(e));
    }
    if key.scope_type == "host" || parse_time(&until).is_none_or(|t| t <= now()) {
        return Ok(ClaimOutcome::Invalid);
    }
    tx.execute(
        "UPDATE keys SET secondary_hash = ?2, claim_hash = NULL, claim_expires_at = NULL WHERE id = ?1",
        params![id, secondary_hash],
    )?;
    tx.commit()?;
    Ok(ClaimOutcome::Claimed(Box::new(key)))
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
    // D60: a multi-app key is listed for an app only when that app is in its explicit set.
    let mut stmt = c.prepare(&format!(
        "SELECT {KEY_COLS} FROM keys WHERE ?1 IS NULL OR app_id = ?1
           OR EXISTS(SELECT 1 FROM key_app_scopes s WHERE s.key_id = keys.id AND s.app_id = ?1)
         ORDER BY created_at, id"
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

pub fn storage_samples(
    c: &Connection,
) -> rusqlite::Result<Vec<(String, crate::platform::Storage)>> {
    let mut stmt=c.prepare("SELECT a.id, s.data, s.releases, s.logs FROM storage_samples s JOIN apps a USING(app_uuid)")?;
    stmt.query_map([], |r| {
        Ok((
            r.get(0)?,
            crate::platform::Storage {
                data: r.get(1)?,
                releases: r.get(2)?,
                logs: r.get(3)?,
            },
        ))
    })?
    .collect()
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

// ---------------------------------------------------------------- admin grants (D76)

/// SQL: the issuing session is live (not expired, not idle) and its key still active and
/// still a host key (a key demoted after minting or redeeming no longer backs a grant).
const GRANT_SESSION_LIVE: &str = "s.expires_at > ?1 AND s.last_seen_at > ?2 \
    AND k.scope_type = 'host' AND k.revoked_at IS NULL AND k.enabled = 1 AND (k.expires_at IS NULL OR k.expires_at > ?1)";

fn idle_cutoff() -> String {
    fmt(now() - Duration::seconds(crate::sessions::IDLE_TIMEOUT_SECONDS))
}

/// Stores one unexchanged grant. Spent and expired rows are only garbage and go here.
pub fn insert_admin_grant(
    c: &Connection,
    id: &str,
    code_hash: &str,
    app_id: &str,
    session_id: &str,
    code_expires_at: &str,
) -> rusqlite::Result<()> {
    let stamp = now_string();
    c.execute(
        "DELETE FROM admin_grants WHERE (cookie_hash IS NULL AND code_expires_at <= ?1) \
         OR (expires_at IS NOT NULL AND expires_at <= ?1)",
        [&stamp],
    )?;
    c.execute(
        "INSERT INTO admin_grants(id,code_hash,app_id,session_id,created_at,code_expires_at) \
         VALUES(?1,?2,?3,?4,?5,?6)",
        params![id, code_hash, app_id, session_id, stamp, code_expires_at],
    )?;
    Ok(())
}

/// Exchanges a code for a grant: exactly one caller wins a given code. Valid only for the
/// app it was minted for, before its short expiry, while its session is live. The grant
/// lasts `ttl` and never outlives the issuing session. Returns the grant's expiry.
pub fn consume_admin_grant(
    c: &mut Connection,
    code_hash: &str,
    app_id: &str,
    cookie_hash: &str,
    ttl: Duration,
) -> rusqlite::Result<Option<String>> {
    let (stamp, idle) = (now_string(), idle_cutoff());
    let tx = c.transaction()?;
    let found: Option<(String, String)> = tx
        .query_row(
            &format!(
                "SELECT g.id, s.expires_at FROM admin_grants g \
                 JOIN sessions s ON s.id = g.session_id JOIN keys k ON k.id = s.key_id \
                 WHERE g.code_hash = ?3 AND g.app_id = ?4 AND g.used_at IS NULL \
                 AND g.code_expires_at > ?1 AND {GRANT_SESSION_LIVE}"
            ),
            params![stamp, idle, code_hash, app_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((id, session_expires)) = found else {
        return Ok(None);
    };
    let wanted = fmt(now() + ttl);
    let expires = if session_expires < wanted {
        session_expires
    } else {
        wanted
    };
    let won = tx.execute(
        "UPDATE admin_grants SET used_at = ?2, cookie_hash = ?3, expires_at = ?4 \
         WHERE id = ?1 AND used_at IS NULL",
        params![id, stamp, cookie_hash, expires],
    )?;
    tx.commit()?;
    Ok((won == 1).then_some(expires))
}

/// Whether this grant cookie is live for this app right now.
pub fn admin_grant_valid(
    c: &Connection,
    cookie_hash: &str,
    app_id: &str,
) -> rusqlite::Result<bool> {
    let (stamp, idle) = (now_string(), idle_cutoff());
    c.query_row(
        &format!(
            "SELECT 1 FROM admin_grants g \
             JOIN sessions s ON s.id = g.session_id JOIN keys k ON k.id = s.key_id \
             WHERE g.cookie_hash = ?3 AND g.app_id = ?4 AND g.expires_at > ?1 \
             AND {GRANT_SESSION_LIVE}"
        ),
        params![stamp, idle, cookie_hash, app_id],
        |_| Ok(()),
    )
    .optional()
    .map(|r| r.is_some())
}

/// D119: the dashboard session and key behind a live grant cookie, for the audit entry. Ids only.
pub fn admin_grant_actor(
    c: &Connection,
    cookie_hash: &str,
    app_id: &str,
) -> rusqlite::Result<Option<(String, String)>> {
    let (stamp, idle) = (now_string(), idle_cutoff());
    c.query_row(
        &format!(
            "SELECT s.id, s.key_id FROM admin_grants g \
             JOIN sessions s ON s.id = g.session_id JOIN keys k ON k.id = s.key_id \
             WHERE g.cookie_hash = ?3 AND g.app_id = ?4 AND g.expires_at > ?1 \
             AND {GRANT_SESSION_LIVE}"
        ),
        params![stamp, idle, cookie_hash, app_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
}

pub enum RevokeOutcome {
    Revoked(Box<KeyRow>),
    NotFound,
    LastHostKey,
    /// D45: the configured management key's row; the variable would re-apply it on the
    /// next start, so revoking it is refused rather than silently undone.
    Supplied,
}

/// D65: what happened to one key's credential hash during a rotation round (or a revoke
/// with `rotate`).
#[derive(Debug, PartialEq, Eq)]
pub enum RotationOutcome {
    /// A new token hash replaced the old one on this row, or the key is revoked and got
    /// a fresh one, so it cannot be replayed if it is ever restored.
    Rotated {
        claim_expires_at: Option<String>,
        id: String,
        name: String,
    },
    /// D45: the environment owns this credential; a rotation would be undone at the next
    /// start, so nothing was changed.
    Supplied {
        id: String,
        name: String,
    },
    NotFound {
        id: String,
    },
}

/// D65: re-hash one key's credential. Only `token_hash` changes: the row, its id, name,
/// scope, expiry, permissions and grant rows stay, and the previous token (and every
/// session minted from the session it could have created) stops working at once (D10).
/// An already-revoked row is not live, so it may take a new hash even when it carries no
/// expiry: the D3 lockout rule counts live non-expiring host keys only.
pub fn rotate_key(
    c: &mut Connection,
    id: &str,
    new_hash: &str,
    claim_hash: &str,
) -> rusqlite::Result<RotationOutcome> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let Some(key) = key_by_id(&tx, id)? else {
        return Ok(RotationOutcome::NotFound { id: id.to_string() });
    };
    if is_supplied_key(&tx, &key.id)? {
        return Ok(RotationOutcome::Supplied {
            id: key.id,
            name: key.name,
        });
    }
    tx.execute(
        "UPDATE keys SET token_hash = ?2 WHERE id = ?1",
        params![key.id, new_hash],
    )?;
    drop_secondary(&tx, &key.id)?;
    let claim_expires_at = issue_claim(&tx, &key.id, claim_hash)?;
    tx.execute("DELETE FROM sessions WHERE key_id = ?1", [&key.id])?;
    tx.commit()?;
    Ok(RotationOutcome::Rotated {
        claim_expires_at,
        id: key.id,
        name: key.name,
    })
}

/// D67: the outcome of rewriting one key's settings in place.
#[derive(Debug, PartialEq, Eq)]
pub enum UpdateOutcome {
    Updated,
    NotFound,
    /// D45: the environment re-applies this credential's row on every start, so an edit
    /// would silently revert; refused like a rotation.
    Supplied,
    /// D4/D63: a revoked or expired row cannot authenticate, so giving it a scope would
    /// create access nobody asked for through a dead credential.
    Dead,
    /// D3/D67: the edit would leave no live non-expiring host key, exactly the state
    /// revocation refuses, so the host could lock itself out.
    LastHostKey,
}

/// D67: rewrite one live key's name, expiry and scope in a single transaction, so the
/// key can never hold a scope that does not match its scope rows. The token, id and
/// creation time are untouched: editing settings never issues a credential.
///
/// `key` carries the new name, expiry, scope type and app id; `scopes` and `management`
/// are the new app-set rows (empty and default for a host or single-app key), replacing
/// whatever the key held before.
pub fn update_key_scope(
    c: &mut Connection,
    id: &str,
    key: &KeyRow,
    scopes: &[KeyAppScope],
    management: &KeyAppManagement,
) -> rusqlite::Result<UpdateOutcome> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let Some(current) = key_by_id(&tx, id)? else {
        return Ok(UpdateOutcome::NotFound);
    };
    if is_supplied_key(&tx, &current.id)? {
        return Ok(UpdateOutcome::Supplied);
    }
    let expired = current
        .expires_at
        .as_deref()
        .is_some_and(|at| at <= now_string().as_str());
    if current.revoked_at.is_some() || expired {
        return Ok(UpdateOutcome::Dead);
    }
    // D3/D67: an edit must not do what revocation refuses. Demoting or expiring the last
    // live non-expiring host key is the same lockout, so the same count applies, inside
    // this transaction. Only an edit that leaves the key a non-expiring host key keeps
    // satisfying the rule, so a permitted edit is never blocked by it.
    let keeps_rule = key.scope_type == "host" && key.expires_at.is_none() && key.enabled;
    if current.scope_type == "host"
        && current.expires_at.is_none()
        && current.enabled
        && !keeps_rule
    {
        let live: i64 = tx.query_row(
            "SELECT COUNT(*) FROM keys WHERE scope_type='host' AND revoked_at IS NULL AND enabled=1 AND expires_at IS NULL",
            [],
            |r| r.get(0),
        )?;
        if live <= 1 {
            return Ok(UpdateOutcome::LastHostKey);
        }
    }
    tx.execute(
        "UPDATE keys SET name = ?2, expires_at = ?3, scope_type = ?4, app_id = ?5, app_permissions = ?6, enabled = ?7 WHERE id = ?1",
        params![
            current.id,
            key.name,
            key.expires_at,
            key.scope_type,
            key.app_id,
            key.app_permissions,
            key.enabled
        ],
    )?;
    // D159: a host key has only its primary, and a claim never outlives its key.
    if key.scope_type == "host" {
        drop_secondary(&tx, &current.id)?;
    } else if let Some(end) = key.expires_at.as_deref().and_then(parse_time) {
        let until: Option<String> = tx.query_row(
            "SELECT claim_expires_at FROM keys WHERE id = ?1",
            [&current.id],
            |r| r.get(0),
        )?;
        if until
            .as_deref()
            .and_then(parse_time)
            .is_some_and(|t| t > end)
        {
            tx.execute(
                "UPDATE keys SET claim_expires_at = ?2 WHERE id = ?1",
                params![current.id, fmt(end)],
            )?;
        }
    }
    if current.enabled && !key.enabled {
        // D10/D77: a session dies with the key being usable.
        tx.execute("DELETE FROM sessions WHERE key_id = ?1", [&current.id])?;
    }
    if current.scope_type == "host" && key.scope_type != "host" {
        // D76: demotion ends this key's native-admin grants for good, so a later
        // re-promotion cannot revive a code or grant cookie minted while it was a host
        // key. Ordinary dashboard sessions stay.
        tx.execute(
            "DELETE FROM admin_grants WHERE session_id IN (SELECT id FROM sessions WHERE key_id = ?1)",
            [&current.id],
        )?;
    }
    tx.execute(
        "DELETE FROM key_app_scopes WHERE key_id = ?1",
        [&current.id],
    )?;
    tx.execute(
        "DELETE FROM key_app_management WHERE key_id = ?1",
        [&current.id],
    )?;
    if !management.is_none() {
        tx.execute(
            "INSERT INTO key_app_management(key_id,can_create,max_apps,can_delete) VALUES(?1,?2,?3,?4)",
            params![current.id, management.create, management.max_apps, management.delete],
        )?;
    }
    for s in scopes {
        tx.execute(
            "INSERT INTO key_app_scopes(key_id,app_id,permissions) VALUES(?1,?2,?3)",
            params![current.id, s.app, s.permissions],
        )?;
    }
    tx.commit()?;
    Ok(UpdateOutcome::Updated)
}

pub enum PurgeOutcome {
    /// The audit stub is gone; the returned row is what it held before removal.
    Purged(Box<KeyRow>),
    NotFound,
    /// D45: the configured management key's row comes back on the next start.
    Supplied,
    /// D63: only a revoked or expired row may be purged; a live key is refused so
    /// a delete can never double as an unlogged revocation.
    Live,
}

/// D63: permanently remove an already-dead key row (revoked or expired), together with
/// its app-set entries and sessions. The row is the audit stub, so this is the operator
/// explicitly giving up that record; a live key must be revoked first.
pub fn purge_key(c: &mut Connection, id: &str, now: &str) -> rusqlite::Result<PurgeOutcome> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let Some(key) = key_by_id(&tx, id)? else {
        return Ok(PurgeOutcome::NotFound);
    };
    if is_supplied_key(&tx, &key.id)? {
        return Ok(PurgeOutcome::Supplied);
    }
    let expired = key.expires_at.as_deref().is_some_and(|at| at <= now);
    if key.revoked_at.is_none() && !expired {
        return Ok(PurgeOutcome::Live);
    }
    tx.execute("DELETE FROM sessions WHERE key_id = ?1", [id])?;
    tx.execute("DELETE FROM key_app_scopes WHERE key_id = ?1", [id])?;
    tx.execute("DELETE FROM keys WHERE id = ?1", [id])?;
    tx.commit()?;
    Ok(PurgeOutcome::Purged(Box::new(key)))
}

/// D3/D4: immediate, idempotent, and never the last live non-expiring host key.
pub fn revoke_key(c: &mut Connection, id: &str) -> rusqlite::Result<RevokeOutcome> {
    revoke(c, id, None)
}

/// D65: revoke and rotate in one transaction, so a key that is going away cannot be
/// left live with a credential the operator asked to replace. `new_hash` is `None` when
/// the caller asked for a rotation of a key that cannot have one (the environment owns
/// it): then only the revocation happens and `Supplied` is reported.
pub fn revoke_and_rotate(
    c: &mut Connection,
    id: &str,
    new_hash: Option<&str>,
) -> rusqlite::Result<RevokeOutcome> {
    revoke(c, id, new_hash)
}

fn revoke(c: &mut Connection, id: &str, new_hash: Option<&str>) -> rusqlite::Result<RevokeOutcome> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let Some(key) = key_by_id(&tx, id)? else {
        return Ok(RevokeOutcome::NotFound);
    };
    if key.revoked_at.is_some() {
        // D65: an already-dead row still takes a fresh hash when one is asked for.
        if let Some(hash) = new_hash {
            drop_secondary(&tx, &key.id)?;
            tx.execute(
                "UPDATE keys SET token_hash = ?2 WHERE id = ?1",
                params![key.id, hash],
            )?;
            tx.execute("DELETE FROM sessions WHERE key_id = ?1", [&key.id])?;
        }
        return Ok(RevokeOutcome::Revoked(Box::new(key)));
    }
    if is_supplied_key(&tx, &key.id)? {
        return Ok(RevokeOutcome::Supplied);
    }
    if key.scope_type == "host" && key.expires_at.is_none() && key.enabled {
        let live: i64 = tx.query_row(
            "SELECT COUNT(*) FROM keys WHERE scope_type='host' AND revoked_at IS NULL AND enabled=1 AND expires_at IS NULL",
            [],
            |r| r.get(0),
        )?;
        if live <= 1 {
            return Ok(RevokeOutcome::LastHostKey);
        }
    }
    tx.execute(
        "UPDATE keys SET revoked_at = ?2, token_hash = COALESCE(?3, token_hash) WHERE id = ?1",
        params![id, now_string(), new_hash],
    )?;
    if new_hash.is_some() {
        drop_secondary(&tx, id)?;
    }
    // D10: a session dies with its key.
    tx.execute("DELETE FROM sessions WHERE key_id = ?1", [id])?;
    let key = key_by_id(&tx, id)?.expect("row exists");
    tx.commit()?;
    Ok(RevokeOutcome::Revoked(Box::new(key)))
}

// ---------------------------------------------------------------- host settings

/// D54: `None` means the operator has configured no worker cap (no
/// platform-imposed limit); `Some(n)` is an explicit cap (1-256) as
/// persisted. An absent setting is unset, never a default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostSettings {
    pub application_defaults: ApplicationDefaults,
    pub base_domain: Option<String>,
    pub max_active_workers: Option<i64>,
    /// D32: free bytes that uploads and activations must leave on the data filesystem.
    pub storage_floor_bytes: u64,
    /// D90: the largest app request body the proxy accepts (`request_body_max_bytes`).
    pub request_body_max_bytes: u64,
    /// D31: per-app log bounds.
    pub log_max_bytes: u64,
    pub log_max_age_days: u64,
    /// D36/D21: host-wide permission for on-demand apps with known scheduled
    /// jobs to sleep between runs and wake shortly before a due minute.
    /// Default false (kept awake); only the stored literal `true` enables it.
    pub scheduled_jobs_may_sleep: bool,
    /// D135: the host switch, on unless an admin turned it off. The server gate
    /// (`APPS_CUSTOM_RUNTIME`) applies on top.
    pub allow_custom_runtimes: bool,
    /// D144: the IANA zone host schedules are read in (`None`: the server's own).
    pub timezone: Option<String>,
    /// D88: where an unrouted host under the app base redirects (`None`: 404).
    pub unknown_app_redirect_url: Option<String>,
    /// D88: where any other unrouted host redirects (`None`: 404).
    pub unknown_host_redirect_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplicationDefaults {
    pub egress: bool,
    pub lan_egress: bool,
    pub admin_ui: bool,
    /// D110: whether a newly created app gets the platform-managed PocketBase account.
    pub managed_access: bool,
    pub mode: String,
    pub idle_timeout: u64,
    pub exec_timeout: u64,
    pub storage_allowance: String,
    pub memory_limit: String,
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
        application_defaults: ApplicationDefaults {
            egress: get("app_default_egress")?.as_deref().unwrap_or("on") == "on",
            lan_egress: get("app_default_lan_egress")?.as_deref().unwrap_or("off") == "on",
            admin_ui: get("app_default_admin_ui")?.as_deref().unwrap_or("off") == "on",
            managed_access: get("app_default_managed_access")?.as_deref() != Some("off"),
            mode: get("app_default_mode")?.unwrap_or_else(|| "on-demand".into()),
            idle_timeout: get("app_default_idle_timeout")?
                .and_then(|v| v.parse().ok())
                .unwrap_or(300),
            exec_timeout: get("app_default_exec_timeout")?
                .and_then(|v| v.parse().ok())
                .unwrap_or(30),
            storage_allowance: get("app_default_storage_allowance")?
                .unwrap_or_else(|| "unlimited".into()),
            memory_limit: get("app_default_memory_limit")?.unwrap_or_else(|| "unlimited".into()),
        },
        base_domain: get("base_domain")?,
        max_active_workers: get("max_active_workers")?.and_then(|v| v.parse().ok()),
        storage_floor_bytes: get("storage_floor_bytes")?
            .and_then(|v| v.parse().ok())
            .unwrap_or(crate::platform::DEFAULT_STORAGE_FLOOR_BYTES),
        request_body_max_bytes: get("request_body_max_bytes")?
            .and_then(|v| v.parse().ok())
            .unwrap_or(crate::platform::DEFAULT_REQUEST_BODY_BYTES),
        log_max_bytes: get("log_max_bytes")?
            .and_then(|v| v.parse().ok())
            .unwrap_or(crate::logs::DEFAULT_MAX_BYTES),
        log_max_age_days: get("log_max_age_days")?
            .and_then(|v| v.parse().ok())
            .unwrap_or(crate::logs::DEFAULT_MAX_AGE_DAYS),
        scheduled_jobs_may_sleep: get("scheduled_jobs_may_sleep")?.is_some_and(|v| v == "true"),
        allow_custom_runtimes: host_allows_custom_runtimes(c)?,
        timezone: get("timezone")?,
        unknown_app_redirect_url: get("unknown_app_redirect_url")?,
        unknown_host_redirect_url: get("unknown_host_redirect_url")?,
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
    pub application_defaults: Option<ApplicationDefaults>,
    /// `Some(None)` unsets, `Some(Some(d))` sets (already normalised).
    pub base_domain: Option<Option<String>>,
    /// D54: `Some(None)` unsets the cap, `Some(Some(n))` sets it, `None` leaves it.
    pub max_active_workers: Option<Option<i64>>,
    pub storage_floor_bytes: Option<u64>,
    pub request_body_max_bytes: Option<u64>,
    pub log_max_bytes: Option<u64>,
    pub log_max_age_days: Option<u64>,
    pub scheduled_jobs_may_sleep: Option<bool>,
    pub allow_custom_runtimes: Option<bool>,
    /// D144: `Some(None)` returns to the server's zone; a name is already canonical.
    pub timezone: Option<Option<String>>,
    /// D88: `Some(None)` unsets (404), `Some(Some(url))` sets (already validated).
    pub unknown_app_redirect_url: Option<Option<String>>,
    pub unknown_host_redirect_url: Option<Option<String>>,
}

pub enum SettingsError {
    /// D51: the new app base would derive a hostname that is invalid, reserved for
    /// management or already routed to another app. Nothing was changed.
    HostnameConflict(Vec<NameConflict>),
    Db(rusqlite::Error),
}
impl From<rusqlite::Error> for SettingsError {
    fn from(e: rusqlite::Error) -> Self {
        SettingsError::Db(e)
    }
}

/// D152: the LAN base last seen by a signed-in dashboard visit. Not `base_domain`: it names
/// no stored hostname and is ignored as soon as an address is configured.
pub fn lan_base(c: &Connection) -> rusqlite::Result<Option<String>> {
    c.query_row(
        "SELECT value FROM host_settings WHERE name = 'lan_base'",
        [],
        |r| r.get(0),
    )
    .optional()
}

pub fn set_lan_base(c: &mut Connection, base: &str) -> rusqlite::Result<()> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    put_setting(&tx, "lan_base", Some(base))?;
    tx.commit()
}

/// D51: re-derive every app's generated hostname in one transaction; commit all or nothing.
pub fn update_host_settings(
    c: &mut Connection,
    patch: &SettingsPatch,
    management_host: &str,
) -> Result<HostSettings, SettingsError> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if let Some(d) = &patch.application_defaults {
        for (name, value) in [
            (
                "app_default_egress",
                if d.egress { "on" } else { "off" }.to_string(),
            ),
            (
                "app_default_lan_egress",
                if d.lan_egress { "on" } else { "off" }.to_string(),
            ),
            (
                "app_default_admin_ui",
                if d.admin_ui { "on" } else { "off" }.to_string(),
            ),
            (
                "app_default_managed_access",
                if d.managed_access { "on" } else { "off" }.to_string(),
            ),
            ("app_default_mode", d.mode.clone()),
            ("app_default_idle_timeout", d.idle_timeout.to_string()),
            ("app_default_exec_timeout", d.exec_timeout.to_string()),
            ("app_default_storage_allowance", d.storage_allowance.clone()),
            ("app_default_memory_limit", d.memory_limit.clone()),
        ] {
            put_setting(&tx, name, Some(&value))?;
        }
    }
    if let Some(new_base) = &patch.base_domain {
        let plan = plan_generated(&tx, new_base.as_deref(), management_host)?;
        if !plan.conflicts.is_empty() {
            return Err(SettingsError::HostnameConflict(plan.conflicts));
        }
        apply_generated(&tx, &plan.steps)?;
        put_setting(&tx, "base_domain", new_base.as_deref())?;
    }
    if let Some(n) = &patch.max_active_workers {
        put_setting(
            &tx,
            "max_active_workers",
            n.map(|n| n.to_string()).as_deref(),
        )?;
    }
    for (name, v) in [
        ("storage_floor_bytes", patch.storage_floor_bytes),
        ("request_body_max_bytes", patch.request_body_max_bytes),
        ("log_max_bytes", patch.log_max_bytes),
        ("log_max_age_days", patch.log_max_age_days),
    ] {
        if let Some(n) = v {
            put_setting(&tx, name, Some(&n.to_string()))?;
        }
    }
    if let Some(may_sleep) = patch.scheduled_jobs_may_sleep {
        put_setting(
            &tx,
            "scheduled_jobs_may_sleep",
            Some(if may_sleep { "true" } else { "false" }),
        )?;
    }
    if let Some(allow) = patch.allow_custom_runtimes {
        put_setting(
            &tx,
            "allow_custom_runtimes",
            Some(if allow { "true" } else { "false" }),
        )?;
    }
    if let Some(zone) = &patch.timezone
        && *zone != host_settings(&tx)?.timezone
    {
        put_setting(&tx, "timezone", zone.as_deref())?;
        // D144: a cron match the new zone places in the past must not start a backup now.
        tx.execute("UPDATE backup_schedules SET cursor_at = ?1", [now_string()])?;
    }
    for (name, v) in [
        ("unknown_app_redirect_url", &patch.unknown_app_redirect_url),
        (
            "unknown_host_redirect_url",
            &patch.unknown_host_redirect_url,
        ),
    ] {
        if let Some(url) = v {
            put_setting(&tx, name, url.as_deref())?;
        }
    }
    let out = host_settings(&tx)?;
    tx.commit()?;
    Ok(out)
}

// ---------------------------------------------------------------- routed hostnames (D51)

/// At most this many names (generated, custom and retained together) route to one app.
pub const MAX_APP_HOSTNAMES: usize = 16;

/// One name an app answers to. `kind` is `generated`, `custom` or `retained`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostnameRow {
    pub hostname: String,
    pub kind: String,
    pub primary: bool,
}

/// Why one prospective name cannot be claimed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConflictReason {
    /// The management hostname is never an app name.
    Management,
    /// Already routed to this other app (first saved wins).
    Owned(String),
    LimitReached,
    /// Not a valid FQDN.
    Invalid(String),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameConflict {
    /// The app that would have received the name.
    pub app: String,
    pub hostname: String,
    pub reason: ConflictReason,
}

/// The base the generated names hang off: the configured app base, else the management host.
/// On the local default host (D139, D151) apps sit beside the dashboard, not under it.
pub fn effective_base<'a>(base: Option<&'a str>, management_host: &'a str) -> &'a str {
    base.unwrap_or(
        if management_host == crate::naming::DEFAULT_MANAGEMENT_HOST {
            crate::naming::DEFAULT_APP_BASE
        } else {
            management_host
        },
    )
}

/// All names of every app, primary flag included.
fn hostnames_by_app(
    c: &Connection,
) -> rusqlite::Result<std::collections::HashMap<String, Vec<HostnameRow>>> {
    let mut stmt = c.prepare(
        "SELECT h.app_id, h.hostname, h.kind, h.hostname = a.hostname
           FROM app_hostnames h JOIN apps a ON a.id = h.app_id",
    )?;
    let mut out: std::collections::HashMap<String, Vec<HostnameRow>> = Default::default();
    for row in stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            HostnameRow {
                hostname: r.get(1)?,
                kind: r.get(2)?,
                primary: r.get(3)?,
            },
        ))
    })? {
        let (app, h) = row?;
        out.entry(app).or_default().push(h);
    }
    for list in out.values_mut() {
        sort_hostnames(list);
    }
    Ok(out)
}

fn sort_hostnames(list: &mut [HostnameRow]) {
    let rank = |h: &HostnameRow| match (h.primary, h.kind.as_str()) {
        (true, _) => 0,
        (_, "generated") => 1,
        (_, "custom") => 2,
        _ => 3,
    };
    list.sort_by(|a, b| (rank(a), &a.hostname).cmp(&(rank(b), &b.hostname)));
}

fn hostnames_of(c: &Connection, app_id: &str) -> rusqlite::Result<Vec<HostnameRow>> {
    let mut list: Vec<HostnameRow> = c
        .prepare(
            "SELECT h.hostname, h.kind, h.hostname = a.hostname
               FROM app_hostnames h JOIN apps a ON a.id = h.app_id WHERE h.app_id = ?1",
        )?
        .query_map([app_id], |r| {
            Ok(HostnameRow {
                hostname: r.get(0)?,
                kind: r.get(1)?,
                primary: r.get(2)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    sort_hostnames(&mut list);
    Ok(list)
}

fn owner_of(c: &Connection, hostname: &str) -> rusqlite::Result<Option<String>> {
    c.query_row(
        "SELECT app_id FROM app_hostnames WHERE hostname = ?1",
        [hostname],
        |r| r.get(0),
    )
    .optional()
}

/// Judge one prospective name for `app`: `Ok(true)` it is free, `Ok(false)` the app
/// already has it (the same route is not stored twice), `Err` why it cannot be claimed.
fn judge(
    c: &Connection,
    app: &str,
    hostname: &str,
    management_host: &str,
) -> rusqlite::Result<Result<bool, NameConflict>> {
    let conflict = |reason| NameConflict {
        app: app.to_string(),
        hostname: hostname.to_string(),
        reason,
    };
    if hostname == management_host {
        return Ok(Err(conflict(ConflictReason::Management)));
    }
    Ok(match owner_of(c, hostname)? {
        None => Ok(true),
        Some(o) if o == app => Ok(false),
        Some(o) => Err(conflict(ConflictReason::Owned(o))),
    })
}

fn hostname_limit_reached(c: &Connection, app: &str) -> rusqlite::Result<bool> {
    let count: usize = c.query_row(
        "SELECT COUNT(*) FROM app_hostnames WHERE app_id = ?1",
        [app],
        |r| r.get(0),
    )?;
    Ok(count >= MAX_APP_HOSTNAMES)
}

/// One app's change when the generated name moves.
struct GeneratedStep {
    app: String,
    name: String,
}
struct GeneratedPlan {
    steps: Vec<GeneratedStep>,
    conflicts: Vec<NameConflict>,
}

/// Derive every live app's generated name for `base` and check it against the current
/// table. Pure read: the caller decides whether a conflict aborts or is skipped.
fn plan_generated(
    c: &Connection,
    base: Option<&str>,
    management_host: &str,
) -> rusqlite::Result<GeneratedPlan> {
    let base = effective_base(base, management_host);
    let mut plan = GeneratedPlan {
        steps: Vec::new(),
        conflicts: Vec::new(),
    };
    let ids: Vec<String> = c
        .prepare("SELECT id FROM apps WHERE lifecycle <> 'deleting' ORDER BY id")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for id in ids {
        match validate::generated_hostname(&id, base) {
            Err(m) => plan.conflicts.push(NameConflict {
                app: id.clone(),
                hostname: format!("{id}.{base}"),
                reason: ConflictReason::Invalid(m),
            }),
            Ok(name) => match judge(c, &id, &name, management_host)? {
                Ok(true) if hostname_limit_reached(c, &id)? => plan.conflicts.push(NameConflict {
                    app: id,
                    hostname: name,
                    reason: ConflictReason::LimitReached,
                }),
                Ok(_) => plan.steps.push(GeneratedStep { app: id, name }),
                Err(conflict) => plan.conflicts.push(conflict),
            },
        }
    }
    Ok(plan)
}

/// Make each step's name the app's `generated` one. A previous generated name that is
/// not the new one becomes `retained`: it keeps routing (and stays primary if it was)
/// until the operator removes it.
fn apply_generated(tx: &Transaction, steps: &[GeneratedStep]) -> rusqlite::Result<()> {
    let at = now_string();
    for s in steps {
        tx.execute(
            "UPDATE app_hostnames SET kind = 'retained'
               WHERE app_id = ?1 AND kind = 'generated' AND hostname <> ?2",
            params![s.app, s.name],
        )?;
        tx.execute(
            "INSERT INTO app_hostnames(hostname,app_id,kind,created_at) VALUES(?1,?2,'generated',?3)
             ON CONFLICT(hostname) DO UPDATE SET kind = 'generated'",
            params![s.name, s.app, at],
        )?;
    }
    Ok(())
}

/// Startup and upgrade reconciliation (D51). Brings every app's generated name up to
/// date with the configured base and the management host, and makes sure every app's
/// primary is a stored route. A derived name already owned by another app is skipped
/// and returned, never taken; existing routes are never removed. A `supplied_base`
/// (`BASE_DOMAIN`, D151) is stored first, so everything else reads one value.
pub fn reconcile_generated(
    c: &mut Connection,
    management_host: &str,
    supplied_base: Option<&str>,
) -> rusqlite::Result<Vec<NameConflict>> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "INSERT OR IGNORE INTO app_hostnames(hostname,app_id,kind,created_at)
           SELECT hostname, id, 'custom', created_at FROM apps",
        [],
    )?;
    if supplied_base.is_some() {
        put_setting(&tx, "base_domain", supplied_base)?;
    }
    let base = host_settings(&tx)?.base_domain;
    let plan = plan_generated(&tx, base.as_deref(), management_host)?;
    apply_generated(&tx, &plan.steps)?;
    tx.commit()?;
    Ok(plan.conflicts)
}

pub enum HostnameOpError {
    AppNotFound,
    /// The name is not one of this app's names.
    NotFound,
    Conflict(NameConflict),
    /// The primary name cannot be removed; make another name primary first.
    IsPrimary,
    /// The generated name always routes.
    IsGenerated,
    /// D92: a scoped caller named a hostname in the host's own range (the effective app
    /// base and its subdomains).
    NotHostRange,
    TooMany,
    Db(rusqlite::Error),
}
impl From<rusqlite::Error> for HostnameOpError {
    fn from(e: rusqlite::Error) -> Self {
        HostnameOpError::Db(e)
    }
}

fn live_app(tx: &Transaction, app_id: &str) -> Result<AppRow, HostnameOpError> {
    get_app(tx, app_id)?
        .filter(|a| a.lifecycle != "deleting")
        .ok_or(HostnameOpError::AppNotFound)
}

/// Add one custom name (already normalised). Idempotent for a name the app
/// already has; the result reports whether a row was actually inserted
/// (D120: an idempotent re-add is a no-op and logs nothing).
pub fn add_hostname(
    c: &mut Connection,
    app_id: &str,
    hostname: &str,
    management_host: &str,
) -> Result<bool, HostnameOpError> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    live_app(&tx, app_id)?;
    let mut changed = false;
    match judge(&tx, app_id, hostname, management_host)? {
        Err(conflict) => return Err(HostnameOpError::Conflict(conflict)),
        Ok(false) => {}
        Ok(true) => {
            if hostname_limit_reached(&tx, app_id)? {
                return Err(HostnameOpError::TooMany);
            }
            tx.execute(
                "INSERT INTO app_hostnames(hostname,app_id,kind,created_at) VALUES(?1,?2,'custom',?3)",
                params![hostname, app_id, now_string()],
            )?;
            changed = true;
        }
    }
    tx.commit()?;
    Ok(changed)
}

/// Remove one name. For a host caller the primary and the generated name cannot be
/// removed. D92: a scoped caller (`scoped`) may remove the primary external name; the
/// removal and the reset of the primary to the generated name are one transaction, and
/// the generated name and any name in the host's range (`in_host_range`) stay off-limits.
/// Success always removed a row, so the result is always `true`.
pub fn remove_hostname(
    c: &mut Connection,
    app_id: &str,
    hostname: &str,
    scoped: bool,
    in_host_range: impl Fn(&str) -> bool,
) -> Result<bool, HostnameOpError> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let app = live_app(&tx, app_id)?;
    if scoped && in_host_range(hostname) {
        return Err(HostnameOpError::NotHostRange);
    }
    let kind: String = tx
        .query_row(
            "SELECT kind FROM app_hostnames WHERE hostname = ?1 AND app_id = ?2",
            params![hostname, app_id],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(HostnameOpError::NotFound)?;
    if app.hostname == hostname {
        if !scoped {
            return Err(HostnameOpError::IsPrimary);
        }
        // D92: a scoped caller removing the primary external name hands the primary back
        // to the app's generated name in the same transaction; it always routes.
        let generated: String = tx
            .query_row(
                "SELECT hostname FROM app_hostnames
                  WHERE app_id = ?1 AND kind = 'generated' ORDER BY hostname LIMIT 1",
                [app_id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(HostnameOpError::IsGenerated)?;
        tx.execute(
            "UPDATE apps SET hostname = ?2 WHERE id = ?1",
            params![app_id, generated],
        )?;
    }
    if kind == "generated" {
        return Err(HostnameOpError::IsGenerated);
    }
    tx.execute("DELETE FROM app_hostnames WHERE hostname = ?1", [hostname])?;
    tx.commit()?;
    Ok(true)
}

/// Make one of the app's own names primary: a single row update, nothing
/// else moves. The result reports whether the primary actually changed
/// (D120: re-making the current primary primary is a no-op).
pub fn set_primary_hostname(
    c: &mut Connection,
    app_id: &str,
    hostname: &str,
    scoped: bool,
    in_host_range: impl Fn(&str) -> bool,
) -> Result<bool, HostnameOpError> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let app = live_app(&tx, app_id)?;
    if scoped && in_host_range(hostname) {
        return Err(HostnameOpError::NotHostRange);
    }
    if owner_of(&tx, hostname)?.as_deref() != Some(app_id) {
        return Err(HostnameOpError::NotFound);
    }
    let changed = app.hostname != hostname;
    tx.execute(
        "UPDATE apps SET hostname = ?2 WHERE id = ?1",
        params![app_id, hostname],
    )?;
    tx.commit()?;
    Ok(changed)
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

// ---------------------------------------------------------------- apps

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppRow {
    pub app_uuid: String,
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
    /// D51: every name the app routes, primary first. Filled by `get_app` / `list_apps`.
    pub hostnames: Vec<HostnameRow>,
    /// D84: the exact PocketBase version this app runs.
    pub pocketbase: String,
    /// D135: the app's own custom-runtime switch.
    pub custom_runtime: bool,
}

const APP_COLS: &str = "id,hostname,port,lifecycle,health,active_version,created_at,activation_intent,last_activation,uid,pocketbase,app_uuid,custom_runtime";

fn app_row(r: &rusqlite::Row) -> rusqlite::Result<AppRow> {
    Ok(AppRow {
        app_uuid: r.get(11)?,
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
        hostnames: Vec::new(),
        pocketbase: r.get(10)?,
        custom_runtime: r.get(12)?,
    })
}

pub fn get_app(c: &Connection, id: &str) -> rusqlite::Result<Option<AppRow>> {
    let row = c
        .query_row(
            &format!("SELECT {APP_COLS} FROM apps WHERE id = ?1"),
            [id],
            app_row,
        )
        .optional()?;
    row.map(|mut r| {
        r.hostnames = hostnames_of(c, id)?;
        Ok(r)
    })
    .transpose()
}

pub fn list_apps(c: &Connection) -> rusqlite::Result<Vec<AppRow>> {
    let mut stmt = c.prepare(&format!("SELECT {APP_COLS} FROM apps ORDER BY id"))?;
    let mut rows: Vec<AppRow> = stmt.query_map([], app_row)?.collect::<Result<_, _>>()?;
    let mut names = hostnames_by_app(c)?;
    for r in &mut rows {
        r.hostnames = names.remove(&r.id).unwrap_or_default();
    }
    Ok(rows)
}

/// D135: the stored policy, host switch and app switch together.
/// D135: the host switch alone, on unless stored `false`.
pub fn host_allows_custom_runtimes(c: &Connection) -> rusqlite::Result<bool> {
    let stored: Option<String> = c
        .query_row(
            "SELECT value FROM host_settings WHERE name = 'allow_custom_runtimes'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    Ok(stored.as_deref() != Some("false"))
}

pub fn custom_runtime_enabled(c: &Connection, app_uuid: &str) -> rusqlite::Result<bool> {
    Ok(host_allows_custom_runtimes(c)?
        && c.query_row(
            "SELECT custom_runtime FROM apps WHERE app_uuid = ?1",
            [app_uuid],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(false))
}

pub fn set_custom_runtime(c: &Connection, id: &str, on: bool) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE apps SET custom_runtime = ?2 WHERE id = ?1",
        params![id, on],
    )?;
    Ok(())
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
/// D131: a new installation starts its app identities at a random one of the first this many. The
/// kernel counts an identity's threads across the whole machine, so two installations that both
/// started at the first identity would share each app's limit.
const UID_START_SPREAD: u32 = 10_000;

/// D49: reserve the next app identity. Monotonic and never reused (a deleted or failed
/// app's id is not handed out again, so leftover files or processes can never meet a new
/// app), collision-checked against every row, and bounded by the identity range. Call in a
/// write transaction or under the gateway database mutex.
pub fn reserve_app_uid(c: &Connection) -> rusqlite::Result<Option<u32>> {
    use crate::isolation::{APP_ID_MIN, SCRATCH_ID};
    let used: Option<u32> = c.query_row("SELECT MAX(uid) FROM apps", [], |r| r.get(0))?;
    let next = match meta_get(c, NEXT_UID)? {
        None if used.is_some() => APP_ID_MIN,
        None => APP_ID_MIN + u32::from_ne_bytes(crate::crypto::random()) % UID_START_SPREAD,
        Some(bytes) => std::str::from_utf8(&bytes)
            .ok()
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|&n| n >= APP_ID_MIN)
            .ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Blob,
                    "invalid app identity counter".into(),
                )
            })?,
    };
    let uid = next.max(used.map_or(APP_ID_MIN, |u| u + 1)).max(APP_ID_MIN);
    if uid >= SCRATCH_ID {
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
    /// D51: at least one prospective name is reserved, owned by another app or invalid.
    /// Nothing was created.
    Hostnames(Vec<NameConflict>),
    TooManyHostnames,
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

/// The complete set of names a new app would route: its generated name first, then the
/// requested custom names (already normalised), without repeats.
fn prospective_names(
    c: &Connection,
    id: &str,
    custom: &[String],
    management_host: &str,
) -> Result<Vec<(String, &'static str)>, CreateError> {
    let base = host_settings(c)?.base_domain;
    let base = effective_base(base.as_deref(), management_host);
    let generated = validate::generated_hostname(id, base).map_err(|m| {
        CreateError::Hostnames(vec![NameConflict {
            app: id.to_string(),
            hostname: format!("{id}.{base}"),
            reason: ConflictReason::Invalid(m),
        }])
    })?;
    let mut names = vec![(generated, "generated")];
    for h in custom {
        if !names.iter().any(|(n, _)| n == h) {
            names.push((h.clone(), "custom"));
        }
    }
    if names.len() > MAX_APP_HOSTNAMES {
        return Err(CreateError::TooManyHostnames);
    }
    Ok(names)
}

/// Check a whole prospective routing set without writing, so provisioning is not started
/// for a request that is certain to collide. Every conflict is reported, not just the first.
pub fn check_available(
    c: &Connection,
    id: &str,
    custom: &[String],
    management_host: &str,
) -> Result<(), CreateError> {
    if get_app(c, id)?.is_some() {
        return Err(CreateError::AppExists);
    }
    let mut conflicts = Vec::new();
    for (name, _) in prospective_names(c, id, custom, management_host)? {
        if let Err(conflict) = judge(c, id, &name, management_host)? {
            conflicts.push(conflict);
        }
    }
    if conflicts.is_empty() {
        Ok(())
    } else {
        Err(CreateError::Hostnames(conflicts))
    }
}

pub fn insert_app(
    c: &mut Connection,
    id: &str,
    custom: &[String],
    mode: &str,
    management_host: &str,
    uid: u32,
    pocketbase: &str,
) -> Result<AppRow, CreateError> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let row = insert_app_rows(
        &tx,
        id,
        custom,
        mode,
        management_host,
        AppInsertOptions {
            uid,
            pocketbase,
            apply_host_defaults: false,
        },
    )?;
    tx.commit()?;
    Ok(row)
}

/// Insert the app and its whole routing set, or nothing. The generated name is the
/// primary.
pub(crate) struct AppInsertOptions<'a> {
    pub(crate) uid: u32,
    pub(crate) pocketbase: &'a str,
    /// New apps copy current host defaults; imports restore their archived settings.
    pub(crate) apply_host_defaults: bool,
}

pub(crate) fn insert_app_rows(
    tx: &Transaction,
    id: &str,
    custom: &[String],
    mode: &str,
    management_host: &str,
    options: AppInsertOptions<'_>,
) -> Result<AppRow, CreateError> {
    let AppInsertOptions {
        uid,
        pocketbase,
        apply_host_defaults,
    } = options;
    check_available(tx, id, custom, management_host)?;
    let names = prospective_names(tx, id, custom, management_host)?;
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
        "INSERT INTO apps(id,hostname,port,lifecycle,health,created_at,uid,pocketbase) VALUES(?1,?2,?3,'undeployed','unknown',?4,?5,?6)",
        params![id, names[0].0, port, at, uid, pocketbase],
    )?;
    for (name, kind) in &names {
        tx.execute(
            "INSERT INTO app_hostnames(hostname,app_id,kind,created_at) VALUES(?1,?2,?3,?4)",
            params![name, id, kind, at],
        )?;
    }
    let defaults = host_settings(tx)?.application_defaults;
    let defaults_to_store = [
        ("PLATFORM_MODE", mode.to_string()),
        ("PLATFORM_IDLE_TIMEOUT", defaults.idle_timeout.to_string()),
        ("PLATFORM_EXEC_TIMEOUT", defaults.exec_timeout.to_string()),
        (
            "PLATFORM_ADMIN_UI",
            if defaults.admin_ui { "on" } else { "off" }.to_string(),
        ),
        ("PLATFORM_STORAGE_ALLOWANCE", defaults.storage_allowance),
        (
            "PLATFORM_EGRESS",
            if defaults.egress { "on" } else { "off" }.to_string(),
        ),
        (
            "PLATFORM_LAN_EGRESS",
            if defaults.lan_egress { "on" } else { "off" }.to_string(),
        ),
        ("PLATFORM_MEMORY_LIMIT", defaults.memory_limit),
    ];
    for (name, value) in defaults_to_store
        .into_iter()
        .filter(|(name, _)| apply_host_defaults || *name == "PLATFORM_MODE")
    {
        tx.execute(
            "INSERT INTO app_variables(app_id,name,value,secret,updated_at) VALUES(?1,?2,?3,0,?4)",
            params![id, name, value, at],
        )?;
    }
    Ok(get_app(tx, id)?.expect("just inserted"))
}

/// D110: the app's managed-access choice. Unset (every app that predates the setting) is on.
pub fn managed_access(c: &Connection, id: &str) -> rusqlite::Result<bool> {
    Ok(get_variable(c, id, MANAGED_ACCESS_VAR)?.as_deref() != Some("off"))
}

/// D110: record the choice (reserved variable, never writable through the variables API).
pub fn set_managed_access(tx: &Transaction, id: &str, on: bool) -> rusqlite::Result<()> {
    upsert_var(
        tx,
        id,
        MANAGED_ACCESS_VAR,
        Some(if on { "on" } else { "off" }),
        None,
        false,
        &now_string(),
    )
}

/// D110: end every one-click admin grant and the stored sign-in handoff for the app.
pub fn end_native_grants(tx: &Transaction, id: &str) -> rusqlite::Result<()> {
    tx.execute("DELETE FROM admin_grants WHERE app_id = ?1", [id])?;
    tx.execute("DELETE FROM meta WHERE key = ?1", [handoff_key(id)])?;
    tx.execute("DELETE FROM app_mail WHERE app_id = ?1", [id])?;
    Ok(())
}

/// D110: whether a captured app state records managed access as off.
pub fn state_managed_access_off(state: &AppState) -> bool {
    state
        .variables
        .iter()
        .any(|v| v.name == MANAGED_ACCESS_VAR && v.value.as_deref() == Some("off"))
}

pub const MANAGED_ACCESS_VAR: &str = "PLATFORM_MANAGED_ACCESS";

/// D16 step 1. Returns false if the app does not exist.
pub fn mark_deleting(c: &Connection, id: &str) -> rusqlite::Result<bool> {
    Ok(c.execute("UPDATE apps SET lifecycle = 'deleting' WHERE id = ?1", [id])? == 1)
}

/// D16 step 3: keys, variables and the app row in one transaction.
pub fn delete_app_rows(c: &mut Connection, id: &str) -> rusqlite::Result<usize> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // D149: also an app-set key that reaches only this app and cannot create apps. This
    // runs before the app row goes, whose cascade would remove the scope rows it reads.
    let keys = tx.execute(
        "DELETE FROM keys WHERE app_id = ?1 OR (
            id IN (SELECT key_id FROM key_app_scopes WHERE app_id = ?1)
            AND id NOT IN (SELECT key_id FROM key_app_scopes WHERE app_id <> ?1)
            AND id NOT IN (SELECT key_id FROM key_app_management WHERE can_create = 1))",
        [id],
    )?;
    tx.execute("DELETE FROM app_variables WHERE app_id = ?1", [id])?;
    tx.execute("DELETE FROM app_hostnames WHERE app_id = ?1", [id])?;
    tx.execute("DELETE FROM app_mail WHERE app_id = ?1", [id])?;
    tx.execute("DELETE FROM releases WHERE app_id = ?1", [id])?;
    tx.execute("DELETE FROM meta WHERE key = ?1", [handoff_key(id)])?;
    tx.execute("DELETE FROM meta WHERE key = ?1", [access_pending_key(id)])?;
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
    TooLarge(usize),
    Db(rusqlite::Error),
}
impl From<rusqlite::Error> for PatchError {
    fn from(e: rusqlite::Error) -> Self {
        PatchError::Db(e)
    }
}

pub struct PatchResult {
    pub mode_changed: bool,
}

/// Apply one validated bulk patch atomically (D11). `PLATFORM_*` entries arrive here
/// already type-checked; a `Delete` of a reserved name is turned into its default by
/// the caller. The caller holds the per-app operation lock. App-key writes
/// require the key to still be active and to still hold this app's scope (D60) when the
/// transaction begins.
pub fn apply_variables(
    c: &mut Connection,
    app_id: &str,
    changes: &[VarChange],
    app_key_id: Option<&str>,
) -> Result<PatchResult, PatchError> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if let Some(key_id) = app_key_id {
        let key = key_by_id(&tx, key_id)?.ok_or(PatchError::Key(KeyError::Invalid))?;
        if key_app_permission(&tx, &key, app_id)?.is_none() {
            return Err(PatchError::Key(KeyError::Invalid));
        }
        key.check_active().map_err(PatchError::Key)?;
    }
    let result = apply_variables_in(&tx, app_id, changes)?;
    tx.commit()?;
    Ok(result)
}

pub(crate) fn apply_variables_in(
    tx: &Transaction,
    app_id: &str,
    changes: &[VarChange],
) -> Result<PatchResult, PatchError> {
    let Some(app) = get_app(tx, app_id)?.filter(|app| app.lifecycle != "deleting") else {
        return Err(PatchError::AppNotFound);
    };
    let at = now_string();
    let mut result = PatchResult {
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
    /// D58: the optional plain-text note supplied once at upload; never edited afterwards.
    pub notes: Option<String>,
    /// D85: when the release first became active; `None` is Staged.
    pub activated_at: Option<String>,
}

const RELEASE_COLS: &str =
    "version,content_hash,size_bytes,manifest,uploaded_at,notes,activated_at";

fn release_row(r: &rusqlite::Row) -> rusqlite::Result<ReleaseRow> {
    Ok(ReleaseRow {
        version: r.get(0)?,
        content_hash: r.get(1)?,
        size_bytes: r.get(2)?,
        manifest: r.get(3)?,
        uploaded_at: r.get(4)?,
        notes: r.get(5)?,
        activated_at: r.get(6)?,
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
/// for app keys, that the key is active and still holds Upload Releases on this app (D60, D85), inside the
/// caller's transaction.
pub fn authorise_release_upload(
    tx: &Connection,
    app_id: &str,
    created_at: &str,
    app_key_id: Option<&str>,
) -> rusqlite::Result<Result<AppRow, InsertRelease>> {
    if let Some(key_id) = app_key_id
        && let Err(e) = check_key_app_permission(tx, key_id, app_id, AppPermission::UploadReleases)?
    {
        return Ok(Err(InsertRelease::Key(e)));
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
        "INSERT INTO releases(app_id,version,content_hash,size_bytes,manifest,uploaded_at,notes) VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![app_id, row.version, row.content_hash, row.size_bytes, row.manifest, row.uploaded_at, row.notes],
    )?;
    Ok(())
}

/// D81: a restore that rebuilt its release from the archive records the row it was missing.
/// Returns `true` when this created the row; an existing row is never rewritten, so `false`
/// means a concurrent publication won and the caller must check the content it stored.
pub(crate) fn insert_recovered_release(
    c: &Connection,
    app_id: &str,
    row: &ReleaseRow,
) -> rusqlite::Result<bool> {
    let inserted = c.execute(
        "INSERT INTO releases(app_id,version,content_hash,size_bytes,manifest,uploaded_at,notes) VALUES(?1,?2,?3,?4,?5,?6,?7) ON CONFLICT(app_id,version) DO NOTHING",
        params![app_id, row.version, row.content_hash, row.size_bytes, row.manifest, row.uploaded_at, row.notes],
    )?;
    Ok(inserted == 1)
}

/// D81: take back a release row a rolled-back restore created; the tree goes first, so no
/// moment leaves a row whose tree is gone.
pub(crate) fn drop_recovered_release(
    c: &Connection,
    app_id: &str,
    version: &str,
) -> rusqlite::Result<()> {
    c.execute(
        "DELETE FROM releases WHERE app_id = ?1 AND version = ?2",
        params![app_id, version],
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
    if let Some(key_id) = app_key_id
        && let Err(e) = check_key_app_permission(&tx, key_id, app_id, AppPermission::Deploy)?
    {
        return Ok(DeleteRelease::Key(e));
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

/// Pending staged releases per app for `App.staged_releases` (D86).
/// Never-activated uploads older than the selected active release remain rollback
/// candidates, but are no longer pending promotion. Rowid is the upload order used
/// by `list_releases`, so version tags need no ordering semantics.
pub fn staged_release_counts(
    c: &Connection,
) -> rusqlite::Result<std::collections::HashMap<String, i64>> {
    let mut stmt = c.prepare(
        "SELECT r.app_id, COUNT(*) FROM releases r
         LEFT JOIN apps a ON a.id = r.app_id
         LEFT JOIN releases active ON active.app_id = r.app_id AND active.version = a.active_version
         WHERE r.activated_at IS NULL AND (active.rowid IS NULL OR r.rowid > active.rowid)
         GROUP BY r.app_id",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    rows.collect()
}

// ---------------------------------------------------------------- local backups (D59, D83)

pub const MAX_BACKUP_KEEP: u32 = 100;
pub const MAX_BACKUP_NOTES: usize = 500;

/// Which apps a policy covers: all of them (new apps included), only the listed ones, or all
/// but the listed ones. One selector serves schedules and the deploy policy.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Selector {
    pub mode: String,
    pub apps: Vec<String>,
}
impl Selector {
    pub fn selects(&self, app_id: &str) -> bool {
        let listed = self.apps.iter().any(|a| a == app_id);
        match self.mode.as_str() {
            "include" => listed,
            "exclude" => !listed,
            _ => true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupSchedule {
    pub id: String,
    pub name: String,
    pub selector: Selector,
    pub cron: String,
    pub variables: bool,
    pub data: bool,
    pub keep: u32,
    pub enabled: bool,
    pub created_at: String,
    /// The last moment this schedule was evaluated as due; the next run is the first cron
    /// match after it, so a restart neither forgets nor repeats a run.
    pub cursor_at: String,
    pub last_run_at: Option<String>,
    /// `ok`, `failed` or `skipped`, with a short `last_detail`.
    pub last_result: Option<String>,
    pub last_detail: Option<String>,
}

const SCHEDULE_COLS: &str = "id,name,selection,apps,cron,variables,data,keep,enabled,created_at,cursor_at,last_run_at,last_result,last_detail";

fn schedule_row(r: &rusqlite::Row) -> rusqlite::Result<BackupSchedule> {
    Ok(BackupSchedule {
        id: r.get(0)?,
        name: r.get(1)?,
        selector: Selector {
            mode: r.get(2)?,
            apps: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default(),
        },
        cron: r.get(4)?,
        variables: r.get::<_, i64>(5)? == 1,
        data: r.get::<_, i64>(6)? == 1,
        keep: r.get(7)?,
        enabled: r.get::<_, i64>(8)? == 1,
        created_at: r.get(9)?,
        cursor_at: r.get(10)?,
        last_run_at: r.get(11)?,
        last_result: r.get(12)?,
        last_detail: r.get(13)?,
    })
}

pub fn list_schedules(c: &Connection) -> rusqlite::Result<Vec<BackupSchedule>> {
    let mut stmt = c.prepare(&format!(
        "SELECT {SCHEDULE_COLS} FROM backup_schedules ORDER BY created_at, id"
    ))?;
    stmt.query_map([], schedule_row)?.collect()
}

pub fn get_schedule(c: &Connection, id: &str) -> rusqlite::Result<Option<BackupSchedule>> {
    c.query_row(
        &format!("SELECT {SCHEDULE_COLS} FROM backup_schedules WHERE id = ?1"),
        [id],
        schedule_row,
    )
    .optional()
}

/// Insert or replace every operator-settable field (and the cursor); the last-run fields
/// are written only by `record_schedule_run`.
pub fn put_schedule(c: &Connection, s: &BackupSchedule) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO backup_schedules(id,name,selection,apps,cron,variables,data,keep,enabled,created_at,cursor_at)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
         ON CONFLICT(id) DO UPDATE SET name=excluded.name, selection=excluded.selection,
             apps=excluded.apps, cron=excluded.cron, variables=excluded.variables,
             data=excluded.data, keep=excluded.keep, enabled=excluded.enabled,
             cursor_at=excluded.cursor_at",
        params![
            s.id,
            s.name,
            s.selector.mode,
            serde_json::to_string(&s.selector.apps).unwrap_or_else(|_| "[]".into()),
            s.cron,
            i64::from(s.variables),
            i64::from(s.data),
            s.keep,
            i64::from(s.enabled),
            s.created_at,
            s.cursor_at
        ],
    )?;
    Ok(())
}

/// Deleting a schedule never touches the backups it made (they keep its id as history).
pub fn delete_schedule(c: &Connection, id: &str) -> rusqlite::Result<bool> {
    Ok(c.execute("DELETE FROM backup_schedules WHERE id = ?1", [id])? > 0)
}

/// Move the cursor to `at` and record what that run did.
pub fn record_schedule_run(
    c: &Connection,
    id: &str,
    at: &str,
    result: &str,
    detail: &str,
) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE backup_schedules SET cursor_at = ?2, last_run_at = ?2, last_result = ?3,
             last_detail = ?4 WHERE id = ?1",
        params![id, at, result, detail],
    )?;
    Ok(())
}

/// The host's deploy policy: whether a backup precedes each activation, for which apps, and
/// how many per app are kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeployPolicy {
    pub enabled: bool,
    pub selector: Selector,
    pub keep: u32,
}

pub fn deploy_policy(c: &Connection) -> rusqlite::Result<DeployPolicy> {
    c.query_row(
        "SELECT enabled,selection,apps,keep FROM backup_policy WHERE id = 1",
        [],
        |r| {
            Ok(DeployPolicy {
                enabled: r.get::<_, i64>(0)? == 1,
                selector: Selector {
                    mode: r.get(1)?,
                    apps: serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_default(),
                },
                keep: r.get(3)?,
            })
        },
    )
}

pub fn put_deploy_policy(c: &Connection, p: &DeployPolicy) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE backup_policy SET enabled=?1, selection=?2, apps=?3, keep=?4 WHERE id = 1",
        params![
            i64::from(p.enabled),
            p.selector.mode,
            serde_json::to_string(&p.selector.apps).unwrap_or_else(|_| "[]".into()),
            p.keep
        ],
    )?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupRow {
    pub app_uuid: Option<String>,
    pub repository: Option<String>,
    pub app_id: String,
    pub snapshot: String,
    /// `manual`, `scheduled` or `pre_activation` (the Deploy type; the stored name is part
    /// of the archive's path and metadata, so it never changes).
    pub trigger: String,
    pub release: String,
    pub created_at: String,
    pub size_bytes: i64,
    pub files: i64,
    /// D80: the archive's lenses. `variables.json` is present / `pb_data/` is present.
    pub variables: bool,
    pub data: bool,
    /// The schedule that made a scheduled backup; empty for older archives and other types.
    pub schedule_id: Option<String>,
    /// Free text kept in this table only; editing it never rewrites the archive.
    pub notes: Option<String>,
    /// D84: the PocketBase version the archive was captured with; unknown for older rows.
    pub pocketbase: Option<String>,
}

const BACKUP_COLS: &str = "app_id,snapshot,trigger,release,created_at,size_bytes,files,variables,data,schedule_id,notes,pocketbase,repository,app_uuid";

fn backup_row(r: &rusqlite::Row) -> rusqlite::Result<BackupRow> {
    Ok(BackupRow {
        app_id: r.get(0)?,
        snapshot: r.get(1)?,
        trigger: r.get(2)?,
        release: r.get(3)?,
        created_at: r.get(4)?,
        size_bytes: r.get(5)?,
        files: r.get(6)?,
        variables: r.get::<_, i64>(7)? == 1,
        data: r.get::<_, i64>(8)? == 1,
        schedule_id: r.get(9)?,
        notes: r.get(10)?,
        pocketbase: r.get(11)?,
        repository: r.get(12)?,
        app_uuid: r.get(13)?,
    })
}

pub fn insert_backup(c: &Connection, row: &BackupRow) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO app_backups(app_id,snapshot,trigger,release,created_at,size_bytes,files,variables,data,schedule_id,notes,pocketbase,repository,app_uuid)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14) ON CONFLICT(app_id,snapshot) DO NOTHING",
        params![
            row.app_id,
            row.snapshot,
            row.trigger,
            row.release,
            row.created_at,
            row.size_bytes,
            row.files,
            i64::from(row.variables),
            i64::from(row.data),
            row.schedule_id,
            row.notes,
            row.pocketbase,
            row.repository, row.app_uuid
        ],
    )?;
    Ok(())
}

/// Newest first, bounded; optionally one app and/or one stored trigger.
pub fn list_backups(
    c: &Connection,
    app_id: Option<&str>,
    trigger: Option<&str>,
    limit: u32,
) -> rusqlite::Result<Vec<BackupRow>> {
    let mut stmt = c.prepare(&format!(
        "SELECT {BACKUP_COLS} FROM app_backups
         WHERE (?1 IS NULL OR app_id = ?1) AND (?2 IS NULL OR trigger = ?2)
         ORDER BY created_at DESC, rowid DESC LIMIT ?3"
    ))?;
    stmt.query_map(params![app_id, trigger, limit], backup_row)?
        .collect()
}

/// Bytes of every recorded archive on the host.
pub fn backup_bytes(c: &Connection) -> rusqlite::Result<i64> {
    c.query_row(
        "SELECT COALESCE(SUM(size_bytes),0) FROM app_backups WHERE repository IS NULL",
        [],
        |r| r.get(0),
    )
}

/// One recorded snapshot, scoped to its app (the ownership binding for restore).
pub fn backup_by_snapshot(
    c: &Connection,
    app_id: &str,
    snapshot: &str,
) -> rusqlite::Result<Option<BackupRow>> {
    c.query_row(
        &format!("SELECT {BACKUP_COLS} FROM app_backups WHERE app_id = ?1 AND snapshot = ?2"),
        params![app_id, snapshot],
        backup_row,
    )
    .optional()
}

/// Notes are metadata only: `None` clears them.
pub fn set_backup_notes(
    c: &Connection,
    app_id: &str,
    snapshot: &str,
    notes: Option<&str>,
) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE app_backups SET notes = ?3 WHERE app_id = ?1 AND snapshot = ?2",
        params![app_id, snapshot, notes],
    )?;
    Ok(())
}

/// Rows beyond the newest `keep` for one app and trigger (count-based retention). With a
/// `schedule_id` only that schedule's backups count, so schedules never prune each other.
pub fn backups_beyond(
    c: &Connection,
    app_id: &str,
    trigger: &str,
    schedule_id: Option<&str>,
    keep: u32,
    repository: Option<&str>,
) -> rusqlite::Result<Vec<BackupRow>> {
    let mut stmt = c.prepare(&format!(
        "SELECT {BACKUP_COLS} FROM app_backups
         WHERE app_id = ?1 AND trigger = ?2 AND (?3 IS NULL OR schedule_id = ?3) AND repository IS ?5
         AND (app_uuid = (SELECT app_uuid FROM apps WHERE id=?1) OR (repository IS NULL AND app_uuid IS NULL))
         ORDER BY created_at DESC, rowid DESC LIMIT -1 OFFSET ?4"
    ))?;
    stmt.query_map(
        params![app_id, trigger, schedule_id, keep, repository],
        backup_row,
    )?
    .collect()
}

/// Forget history rows for snapshots a retention pass removed.
pub fn delete_backups(c: &Connection, app_id: &str, snapshots: &[String]) -> rusqlite::Result<()> {
    for s in snapshots {
        c.execute(
            "DELETE FROM app_backups WHERE app_id = ?1 AND snapshot = ?2",
            params![app_id, s],
        )?;
    }
    Ok(())
}

/// The apps with a restore operation recorded but not finished (startup recovery).
/// What a restore can change in the platform DB, as it was before: every variable row
/// (platform settings included) exactly as stored, and the managed
/// identity row (sealed by this host's key). Putting it back is the restore's rollback.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AppState {
    pub variables: Vec<StoredVar>,
    pub identity: Option<StoredIdentity>,
    /// D84: the runtime pin travels with the data it belongs to. Absent in a state saved by
    /// an earlier build, which then leaves the pin as it is.
    #[serde(default)]
    pub pocketbase: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct StoredVar {
    pub name: String,
    pub value: Option<String>,
    /// Base64 of the sealed value.
    pub sealed: Option<String>,
    pub secret: bool,
    pub updated_at: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct StoredIdentity {
    /// Base64 of the sealed identity.
    pub sealed: String,
    pub policy: Option<String>,
}

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

pub fn capture_app_state(c: &Connection, app_id: &str) -> rusqlite::Result<AppState> {
    use base64::Engine;
    let variables = list_variables(c, app_id)?
        .into_iter()
        .map(|r| StoredVar {
            name: r.name,
            value: r.value,
            sealed: r.sealed.map(|b| b64().encode(b)),
            secret: r.secret,
            updated_at: r.updated_at,
        })
        .collect();
    let identity = c
        .query_row(
            "SELECT identity,policy FROM delegated_admin WHERE app_id=?1",
            [app_id],
            |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Option<String>>(1)?)),
        )
        .optional()?
        .map(|(sealed, policy)| StoredIdentity {
            sealed: b64().encode(sealed),
            policy,
        });
    let pocketbase = c
        .query_row("SELECT pocketbase FROM apps WHERE id = ?1", [app_id], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(AppState {
        variables,
        identity,
        pocketbase,
    })
}

/// Replace the app's variables and managed identity with `state`, verbatim:
/// sealed values are written as they are, so nothing is unsealed on the way. The caller holds
/// the app's operation lock and runs this in one transaction.
pub fn write_app_state(tx: &Transaction, app_id: &str, state: &AppState) -> rusqlite::Result<()> {
    use base64::Engine;
    let bad = |e: base64::DecodeError| rusqlite::Error::ToSqlConversionFailure(Box::new(e));
    tx.execute("DELETE FROM app_variables WHERE app_id = ?1", [app_id])?;
    for v in &state.variables {
        let sealed = v
            .sealed
            .as_ref()
            .map(|s| b64().decode(s))
            .transpose()
            .map_err(bad)?;
        upsert_var(
            tx,
            app_id,
            &v.name,
            v.value.as_deref(),
            sealed.as_deref(),
            v.secret,
            &v.updated_at,
        )?;
    }
    match &state.identity {
        Some(i) => {
            let sealed = b64().decode(&i.sealed).map_err(bad)?;
            tx.execute(
                "INSERT INTO delegated_admin(app_id,identity,policy) VALUES(?1,?2,?3)
                 ON CONFLICT(app_id) DO UPDATE SET identity=excluded.identity,policy=excluded.policy",
                params![app_id, sealed, i.policy],
            )?;
        }
        None => {
            tx.execute("DELETE FROM delegated_admin WHERE app_id = ?1", [app_id])?;
        }
    }
    if let Some(pocketbase) = &state.pocketbase {
        tx.execute(
            "UPDATE apps SET pocketbase = ?2 WHERE id = ?1",
            params![app_id, pocketbase],
        )?;
    }
    Ok(())
}

/// Record `before` as the state a restore must put back, in the same transaction that applies
/// the restore's changes.
pub fn save_restore_state(
    tx: &Transaction,
    app_id: &str,
    before: &AppState,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT OR REPLACE INTO app_restore_state(app_id,state,created_at) VALUES(?1,?2,?3)",
        params![
            app_id,
            serde_json::to_string(before).expect("app state"),
            now_string()
        ],
    )?;
    Ok(())
}

pub fn clear_restore_state(c: &Connection, app_id: &str) -> rusqlite::Result<()> {
    c.execute("DELETE FROM app_restore_state WHERE app_id = ?1", [app_id])?;
    Ok(())
}

/// Roll back: write the recorded state and forget it, atomically. `false` when none was kept.
pub fn rollback_restore_state(c: &mut Connection, app_id: &str) -> rusqlite::Result<bool> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let Some(text) = tx
        .query_row(
            "SELECT state FROM app_restore_state WHERE app_id = ?1",
            [app_id],
            |r| r.get::<_, String>(0),
        )
        .optional()?
    else {
        return Ok(false);
    };
    let state: AppState = serde_json::from_str(&text)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    write_app_state(&tx, app_id, &state)?;
    tx.execute("DELETE FROM app_restore_state WHERE app_id = ?1", [app_id])?;
    tx.commit()?;
    Ok(true)
}

/// Drop saved restore states whose restore is not pending: those restores committed.
pub fn clear_stale_restore_states(c: &Connection, pending: &[String]) -> rusqlite::Result<()> {
    let mut stmt = c.prepare("SELECT app_id FROM app_restore_state")?;
    let ids = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    for id in ids.iter().filter(|id| !pending.contains(id)) {
        clear_restore_state(c, id)?;
    }
    Ok(())
}

/// The stored form of the variables a validated change list sets (deletes carry no row).
pub fn stored_vars(changes: Vec<VarChange>) -> Vec<StoredVar> {
    use base64::Engine;
    let at = now_string();
    changes
        .into_iter()
        .filter_map(|c| match c.op {
            VarOp::Set {
                value,
                sealed,
                secret,
                ..
            } => Some(StoredVar {
                name: c.name,
                value,
                sealed: sealed.map(|b| b64().encode(b)),
                secret,
                updated_at: at.clone(),
            }),
            VarOp::Delete => None,
        })
        .collect()
}

pub fn pending_restores(c: &Connection) -> rusqlite::Result<Vec<(String, String)>> {
    let mut stmt =
        c.prepare("SELECT id, activation_intent FROM apps WHERE activation_intent IS NOT NULL")?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows
        .into_iter()
        .filter(|(_, intent)| {
            serde_json::from_str::<serde_json::Value>(intent)
                .ok()
                .and_then(|v| {
                    v["kind"]
                        .as_str()
                        .map(|k| k == "restore" || k == crate::backup::RUNTIME_UPGRADE)
                })
                .unwrap_or(false)
        })
        .collect())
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
    // D85: a release that is active has been activated; the first time is kept.
    if let Some(version) = f.active_version {
        tx.execute(
            "UPDATE releases SET activated_at = COALESCE(activated_at, ?3) WHERE app_id = ?1 AND version = ?2",
            params![app_id, version, now_string()],
        )?;
    }
    tx.commit()
}

/// Apps recorded as being inside an operation, whether or not anything still runs it.
pub fn apps_in_operation(c: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut stmt = c.prepare(
        "SELECT id FROM apps
           WHERE (activation_intent IS NOT NULL OR lifecycle = 'maintenance') AND lifecycle != 'deleting'",
    )?;
    stmt.query_map([], |r| r.get(0))?.collect()
}

/// Recovery (state machine): the persisted intent of every app `select` accepts becomes
/// `interrupted`. Returns the affected app IDs.
pub fn interrupt_operations(
    c: &mut Connection,
    select: impl Fn(&str) -> bool,
) -> rusqlite::Result<Vec<String>> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let rows: Vec<(String, String)> = {
        let mut stmt = tx.prepare(
            "SELECT id, activation_intent FROM apps
               WHERE (activation_intent IS NOT NULL OR lifecycle = 'maintenance') AND lifecycle != 'deleting'",
        )?;
        stmt.query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get::<_, Option<String>>(1)?.unwrap_or_default(),
            ))
        })?
        .collect::<Result<Vec<(String, String)>, _>>()?
        .into_iter()
        .filter(|(id, _)| select(id))
        .collect()
    };
    let at = now_string();
    for (id, intent) in &rows {
        let mut record = serde_json::from_str::<serde_json::Value>(intent)
            .unwrap_or_else(|_| serde_json::json!({}));
        // D59: a snapshot or restore intent is not an activation attempt. It is cleared
        // (and a restore's filesystem rollback happens before this) without rewriting the
        // activation history that the record is meant to describe.
        let kind = record
            .get("kind")
            .and_then(|k| k.as_str())
            .unwrap_or_default()
            .to_string();
        let maintenance_only =
            kind == "backup" || kind == "restore" || kind == crate::backup::RUNTIME_UPGRADE;
        let last = record.is_object().then(|| {
            if let Some(o) = record.as_object_mut() {
                o.remove("prior_lifecycle");
                o.insert("finished_at".into(), at.clone().into());
                o.insert("outcome".into(), "interrupted".into());
                o.insert("recovery".into(), serde_json::Value::Null);
                o.insert("data_may_have_changed".into(), true.into());
            }
            record.to_string()
        });
        let last = (!maintenance_only).then_some(last).flatten();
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
    const MGMT: &str = "manage.example.test";

    #[test]
    fn custom_runtime_needs_the_app_switch_and_the_host_switch() {
        let mut c = mem();
        let row = app(&mut c, "alpha");
        let other = app(&mut c, "beta");
        let on = |c: &Connection, a: &AppRow| custom_runtime_enabled(c, &a.app_uuid).unwrap();
        assert!(!row.custom_runtime && !on(&c, &row), "apps start off");
        assert!(host_settings(&c).unwrap().allow_custom_runtimes);
        set_custom_runtime(&c, "alpha", true).unwrap();
        assert!(on(&c, &row) && !on(&c, &other));
        let tx = c.transaction().unwrap();
        put_setting(&tx, "allow_custom_runtimes", Some("false")).unwrap();
        tx.commit().unwrap();
        assert!(!on(&c, &row));
        assert!(get_app(&c, "alpha").unwrap().unwrap().custom_runtime);
    }
    /// An app with only its generated name, `<id>.example.test`.
    fn app(c: &mut Connection, id: &str) -> AppRow {
        app_with(c, id, &[])
    }
    fn app_with(c: &mut Connection, id: &str, custom: &[&str]) -> AppRow {
        let tx = c.transaction().unwrap();
        put_setting(&tx, "base_domain", Some("example.test")).unwrap();
        tx.commit().unwrap();
        let uid = reserve_app_uid(c).unwrap().unwrap();
        let custom: Vec<String> = custom.iter().map(|h| h.to_string()).collect();
        insert_app(
            c,
            id,
            &custom,
            "on-demand",
            MGMT,
            uid,
            crate::runtime::latest(),
        )
        .ok()
        .unwrap()
    }

    fn names(c: &Connection, id: &str) -> Vec<(String, String, bool)> {
        get_app(c, id)
            .unwrap()
            .unwrap()
            .hostnames
            .into_iter()
            .map(|h| (h.hostname, h.kind, h.primary))
            .collect()
    }
    fn patch_base(base: Option<&str>) -> SettingsPatch {
        SettingsPatch {
            application_defaults: None,
            base_domain: Some(base.map(String::from)),
            max_active_workers: None,
            storage_floor_bytes: None,
            request_body_max_bytes: None,
            log_max_bytes: None,
            log_max_age_days: None,
            scheduled_jobs_may_sleep: None,
            allow_custom_runtimes: None,
            timezone: None,
            unknown_app_redirect_url: None,
            unknown_host_redirect_url: None,
        }
    }

    #[test]
    fn app_identities_are_unique_monotonic_and_never_reused() {
        use crate::isolation::{APP_ID_MAX, APP_ID_MIN};
        let mut c = mem();
        meta_set(&c, NEXT_UID, APP_ID_MIN.to_string().as_bytes()).unwrap();
        let a = app(&mut c, "alpha");
        let b = app(&mut c, "beta");
        assert_eq!(a.uid, Some(APP_ID_MIN));
        assert_eq!(b.uid, Some(APP_ID_MIN + 1));
        // Deleting the newest app does not make its identity available again.
        delete_app_rows(&mut c, "beta").unwrap();
        let g = app(&mut c, "gamma");
        assert_eq!(g.uid, Some(APP_ID_MIN + 2));
        // A failed creation burns its reservation; nothing collides.
        reserve_app_uid(&c).unwrap();
        let d = app(&mut c, "delta");
        assert_eq!(d.uid, Some(APP_ID_MIN + 4));
        // The UNIQUE index refuses a duplicate even if the counter were rewound.
        meta_set(&c, "next_app_uid", APP_ID_MIN.to_string().as_bytes()).unwrap();
        assert_eq!(reserve_app_uid(&c).unwrap(), Some(APP_ID_MIN + 5));
        assert!(
            c.execute("UPDATE apps SET uid = ?1 WHERE id = 'delta'", [APP_ID_MIN])
                .is_err()
        );
        // An unreadable reservation must never silently reset to the first free UID.
        for bad in [b"broken".as_slice(), b"0", &[0xff]] {
            meta_set(&c, NEXT_UID, bad).unwrap();
            assert!(reserve_app_uid(&c).is_err());
            assert_eq!(meta_get(&c, NEXT_UID).unwrap().unwrap(), bad);
        }
        // The range is bounded.
        meta_set(&c, "next_app_uid", (APP_ID_MAX + 1).to_string().as_bytes()).unwrap();
        assert_eq!(reserve_app_uid(&c).unwrap(), None);
    }

    /// D131: two installations on one machine must not hand out the same identities.
    #[test]
    fn a_new_installation_starts_its_identities_at_a_random_point() {
        use crate::isolation::APP_ID_MIN;
        let starts: std::collections::HashSet<u32> = (0..20)
            .map(|_| {
                let c = mem();
                let first = reserve_app_uid(&c).unwrap().unwrap();
                assert!((APP_ID_MIN..APP_ID_MIN + UID_START_SPREAD).contains(&first));
                assert_eq!(reserve_app_uid(&c).unwrap(), Some(first + 1));
                first
            })
            .collect();
        assert!(starts.len() > 10, "{starts:?}");
    }

    #[test]
    fn upgrade_assigns_identities_in_creation_order_once() {
        let mut c = mem();
        meta_set(&c, NEXT_UID, b"30000").unwrap();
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
        app(&mut c, "notes");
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
    fn release_notes_column_arrives_with_either_migration_path() {
        // A fresh database: the release table has the D58 column from the start.
        let c = mem();
        assert!(has_column(&c, "releases", "notes").unwrap());
        // A database whose release table predates D58 (schema 8) gets it on migration 9 and
        // keeps its rows, with no note invented for them.
        let mut old = Connection::open_in_memory().unwrap();
        old.pragma_update(None, "foreign_keys", "ON").unwrap();
        for (i, sql) in MIGRATIONS[..8].iter().enumerate() {
            old.execute_batch(sql).unwrap();
            old.pragma_update(None, "user_version", i + 1).unwrap();
        }
        old.execute(
            "INSERT INTO apps(id,hostname,port,lifecycle,created_at) VALUES('notes','notes.example.test',20001,'undeployed','t')",
            [],
        )
        .unwrap();
        old.execute(
            "INSERT INTO releases(app_id,version,content_hash,size_bytes,manifest,uploaded_at) VALUES('notes','1','sha256:aa',1,'{}','t')",
            [],
        )
        .unwrap();
        migrate(&mut old).unwrap();
        assert!(has_column(&old, "releases", "notes").unwrap());
        let rows = list_releases(&old, "notes").unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].notes, None);
        drop(old);
    }

    #[test]
    fn existing_apps_keep_the_runtime_they_ran_and_new_ones_get_their_pin() {
        // D84: a database from the last single-runtime build (schema 17).
        let mut old = Connection::open_in_memory().unwrap();
        old.pragma_update(None, "foreign_keys", "ON").unwrap();
        for (i, sql) in MIGRATIONS[..17].iter().enumerate() {
            let rebuild = is_rebuild(i);
            if rebuild {
                old.pragma_update(None, "foreign_keys", "OFF").unwrap();
            }
            migrate_step(&mut old, i, sql).unwrap();
            if rebuild {
                old.pragma_update(None, "foreign_keys", "ON").unwrap();
            }
        }
        old.execute(
            "INSERT INTO apps(id,hostname,port,lifecycle,health,created_at,uid) VALUES('notes','notes.example.test',20001,'undeployed','unknown','t',30001)",
            [],
        )
        .unwrap();
        old.execute(
            "INSERT INTO app_backups(app_id,snapshot,trigger,release,created_at,size_bytes,files,variables,data) VALUES('notes','aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa','manual','1','t',1,1,0,1)",
            [],
        )
        .unwrap();
        migrate(&mut old).unwrap();
        let uuid = get_app(&old, "notes").unwrap().unwrap().app_uuid;
        assert_eq!(uuid::Uuid::parse_str(&uuid).unwrap().get_version_num(), 4);
        migrate(&mut old).unwrap();
        assert_eq!(get_app(&old, "notes").unwrap().unwrap().app_uuid, uuid);
        assert!(
            old.execute("UPDATE apps SET app_uuid='' WHERE id='notes'", [])
                .is_err()
        );
        assert!(old.execute("INSERT INTO apps(id,hostname,port,lifecycle,health,created_at,uid,app_uuid) VALUES('duplicate','duplicate.example.test',20002,'undeployed','unknown','t',30002,?1)",[&uuid]).is_err());
        // Exactly the version bundled before pins existed, never the newest.
        assert_eq!(
            get_app(&old, "notes").unwrap().unwrap().pocketbase,
            crate::runtime::LEGACY
        );
        assert_eq!(
            list_backups(&old, Some("notes"), None, 10).unwrap()[0].pocketbase,
            None
        );
        let oldest = crate::runtime::supported()[0].clone();
        let row = insert_app(
            &mut old,
            "pinned",
            &[],
            "on-demand",
            "m.test",
            30002,
            &oldest,
        )
        .unwrap_or_else(|_| panic!("insert"));
        assert_eq!(row.pocketbase, oldest);
        assert_ne!(row.app_uuid, uuid);
        // The pin is part of the state a restore saves and puts back.
        let saved = capture_app_state(&old, "notes").unwrap();
        assert_eq!(saved.pocketbase.as_deref(), Some(crate::runtime::LEGACY));
        let tx = old.transaction().unwrap();
        write_app_state(
            &tx,
            "notes",
            &AppState {
                pocketbase: Some(oldest.clone()),
                ..saved.clone()
            },
        )
        .unwrap();
        tx.commit().unwrap();
        assert_eq!(get_app(&old, "notes").unwrap().unwrap().pocketbase, oldest);
        // A state saved by an earlier build has no pin and leaves it alone.
        let legacy: AppState = serde_json::from_str(r#"{"variables":[],"identity":null}"#).unwrap();
        let tx = old.transaction().unwrap();
        write_app_state(&tx, "notes", &legacy).unwrap();
        tx.commit().unwrap();
        assert_eq!(get_app(&old, "notes").unwrap().unwrap().pocketbase, oldest);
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
    fn the_upgrade_guide_states_the_current_schema() {
        let guide = include_str!("../docs/upgrade.md");
        let current = format!("current database schema is {}.", MIGRATIONS.len());
        assert!(guide.contains(&current), "docs/upgrade.md: {current}");
    }

    /// D122: an install whose first key was registered under the retired variable.
    fn legacy_first_key(c: &mut Connection) -> KeyRow {
        let mut key = host_key("k_aaaaaaaaaaaaaaaa", "hash1", None);
        key.name = RETIRED_KEY_NAME.into();
        insert_key(c, &key).unwrap();
        meta_set(c, "bootstrap_done", b"1").unwrap();
        key
    }

    #[test]
    fn the_first_key_of_an_older_install_can_become_the_management_key() {
        let mut c = mem();
        let key = legacy_first_key(&mut c);
        // Same value under the new name: the same row, so its sessions and audit trail stay.
        assert_eq!(
            apply_management_key(&mut c, "hash1", "k_bbbbbbbbbbbbbbbb").unwrap(),
            ManagementKeyOutcome::Adopted { id: key.id.clone() }
        );
        assert!(is_supplied_key(&c, &key.id).unwrap());
        assert_eq!(list_keys(&c, None).unwrap().len(), 1);
        // Unsetting the variable and setting it again is not a collision either.
        assert!(release_management_key(&c).unwrap());
        assert_eq!(
            apply_management_key(&mut c, "hash1", "k_bbbbbbbbbbbbbbbb").unwrap(),
            ManagementKeyOutcome::Adopted { id: key.id }
        );
    }

    #[test]
    fn a_first_run_key_is_registered_once_and_can_become_the_management_key() {
        let mut c = mem();
        assert!(register_first_run_key(&mut c, "h1", "k_aaaaaaaaaaaaaaaa").unwrap());
        assert!(!register_first_run_key(&mut c, "h2", "k_bbbbbbbbbbbbbbbb").unwrap());
        let row = key_by_hash(&c, "h1").unwrap().unwrap();
        assert_eq!(
            (row.name.as_str(), row.scope_type.as_str()),
            (FIRST_RUN_KEY_NAME, "host")
        );
        assert!(!is_supplied_key(&c, &row.id).unwrap());
        // Copying the generated key into the variable adopts the row instead of colliding.
        assert_eq!(
            apply_management_key(&mut c, "h1", "k_cccccccccccccccc").unwrap(),
            ManagementKeyOutcome::Adopted { id: row.id }
        );
        // An install that already has a key never gets a generated one.
        let mut c = mem();
        insert_key(&mut c, &host_key("k_dddddddddddddddd", "h4", None)).unwrap();
        assert!(!register_first_run_key(&mut c, "h5", "k_eeeeeeeeeeeeeeee").unwrap());
    }

    #[test]
    fn a_revoked_first_key_is_never_brought_back() {
        let mut c = mem();
        let key = legacy_first_key(&mut c);
        insert_key(&mut c, &host_key("k_cccccccccccccccc", "h3", None)).unwrap();
        assert!(matches!(
            revoke_key(&mut c, &key.id).unwrap(),
            RevokeOutcome::Revoked(_)
        ));
        assert!(matches!(
            apply_management_key(&mut c, "hash1", "k_bbbbbbbbbbbbbbbb").unwrap(),
            ManagementKeyOutcome::Collision { .. }
        ));
        assert!(supplied_key_id(&c).unwrap().is_none());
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
            enabled: true,
        }
    }

    #[test]
    fn upgrade_from_extension_schemas_drops_only_their_tables_and_keeps_app_data() {
        // D103: a database written by a build that had the bundled extension runtime (schema 19,
        // 20 or 21) upgrades with every app, release, variable and key intact; the extension
        // tables and the pre-extension PDF grant setting are gone. Schema 19 predates the
        // runtime's tables (steps 20 and 21 create them and step 22 drops them again, all in
        // one upgrade); 20 and 21 had them.
        for (applied, runtime, declines) in
            [(19, false, false), (20, true, false), (21, true, true)]
        {
            let mut old = Connection::open_in_memory().unwrap();
            old.pragma_update(None, "foreign_keys", "ON").unwrap();
            for (i, sql) in MIGRATIONS[..19].iter().enumerate() {
                let rebuild = is_rebuild(i);
                if rebuild {
                    old.pragma_update(None, "foreign_keys", "OFF").unwrap();
                }
                migrate_step(&mut old, i, sql).unwrap();
                if rebuild {
                    old.pragma_update(None, "foreign_keys", "ON").unwrap();
                }
            }
            old.execute_batch(
                "INSERT INTO apps(id,hostname,port,lifecycle,health,created_at,uid,active_version)
                    VALUES('alpha','alpha.example.test',20001,'deployed','ok','t',30001,'1');
                 INSERT INTO releases(app_id,version,content_hash,size_bytes,manifest,uploaded_at,activated_at)
                    VALUES('alpha','1','sha256:aa',1,'{\"extensions\":{\"pdfium\":\"optional\"}}','u','u');
                 INSERT INTO app_variables(app_id,name,value,secret,updated_at) VALUES('alpha','ORDINARY','keep',0,'g');
                 INSERT INTO app_variables(app_id,name,value,secret,updated_at) VALUES('alpha','PLATFORM_ADDON_PDF_READER','on',0,'g');",
            )
            .unwrap();
            if runtime {
                old.execute_batch(
                    "CREATE TABLE extension_settings (
                        extension_id TEXT PRIMARY KEY, enabled INTEGER NOT NULL, updated_at TEXT NOT NULL);
                     CREATE TABLE extension_grants (
                        app_id TEXT NOT NULL REFERENCES apps(id) ON DELETE CASCADE,
                        extension_id TEXT NOT NULL, granted_at TEXT NOT NULL, PRIMARY KEY (app_id, extension_id));
                     CREATE TABLE legacy_release_extensions (
                        app_id TEXT NOT NULL, version TEXT NOT NULL, extension_id TEXT NOT NULL,
                        requirement TEXT NOT NULL, PRIMARY KEY (app_id, version, extension_id),
                        FOREIGN KEY (app_id, version) REFERENCES releases(app_id, version) ON DELETE CASCADE);
                     INSERT INTO extension_settings VALUES('pdfium',1,'g');
                     INSERT INTO extension_grants VALUES('alpha','pdfium','g');
                     INSERT INTO legacy_release_extensions VALUES('alpha','1','pdfium','optional');",
                )
                .unwrap();
            }
            if declines {
                old.execute_batch(
                    "CREATE TABLE extension_declines (
                        app_id TEXT NOT NULL REFERENCES apps(id) ON DELETE CASCADE,
                        extension_id TEXT NOT NULL, release_version TEXT NOT NULL, declined_at TEXT NOT NULL,
                        PRIMARY KEY (app_id, extension_id, release_version));
                     INSERT INTO extension_declines VALUES('alpha','pdfium','1','g');",
                )
                .unwrap();
            }
            old.pragma_update(None, "user_version", applied).unwrap();
            migrate(&mut old).unwrap();
            // Idempotent: a second pass changes nothing.
            migrate(&mut old).unwrap();
            assert_eq!(
                old.query_row("PRAGMA user_version", [], |r| r.get::<_, usize>(0))
                    .unwrap(),
                MIGRATIONS.len()
            );
            for table in [
                "extension_settings",
                "extension_grants",
                "legacy_release_extensions",
                "extension_declines",
            ] {
                assert!(
                    old.prepare(&format!("SELECT 1 FROM {table}")).is_err(),
                    "schema {applied}: {table} is gone"
                );
            }
            let names: Vec<String> = old
                .prepare("SELECT name FROM app_variables WHERE app_id = 'alpha' ORDER BY name")
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert_eq!(names, ["ORDINARY"], "schema {applied}");
            let (active, manifest): (String, String) = old
                .query_row(
                    "SELECT a.active_version, r.manifest FROM apps a JOIN releases r ON r.app_id = a.id AND r.version = a.active_version WHERE a.id = 'alpha'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(
                (active.as_str(), manifest.as_str()),
                ("1", "{\"extensions\":{\"pdfium\":\"optional\"}}")
            );
            foreign_keys_sound(&old).unwrap();
        }
        // A fresh database never keeps the runtime's tables either.
        let fresh = mem();
        for table in [
            "extension_settings",
            "extension_grants",
            "legacy_release_extensions",
            "extension_declines",
        ] {
            assert!(
                fresh.prepare(&format!("SELECT 1 FROM {table}")).is_err(),
                "{table}"
            );
        }
    }

    #[test]
    fn upload_releases_migration_keeps_every_deploy_grant_and_stages_only_new_releases() {
        // D85: a schema-18 database. Every key or scope entry holding Deploy gains Upload
        // Releases (64) and nothing else changes; existing releases count as activated.
        let mut old = Connection::open_in_memory().unwrap();
        old.pragma_update(None, "foreign_keys", "ON").unwrap();
        for (i, sql) in MIGRATIONS[..18].iter().enumerate() {
            let rebuild = is_rebuild(i);
            if rebuild {
                old.pragma_update(None, "foreign_keys", "OFF").unwrap();
            }
            migrate_step(&mut old, i, sql).unwrap();
            if rebuild {
                old.pragma_update(None, "foreign_keys", "ON").unwrap();
            }
        }
        for (n, id) in ["alpha", "bravo"].into_iter().enumerate() {
            old.execute(
                "INSERT INTO apps(id,hostname,port,lifecycle,health,created_at,uid) VALUES(?1,?1||'.example.test',?2,'undeployed','unknown','t',?3)",
                params![id, 20001 + n as i64, 30001 + n as i64],
            )
            .unwrap();
        }
        for (id, scope, app, bits) in [
            ("k_host000000000000", "host", None, 0),
            ("k_legacy0000000000", "app", Some("alpha"), 1),
            ("k_granular00000000", "app", Some("alpha"), 32 | 1 | 2),
            ("k_readonly00000000", "app", Some("alpha"), 32 | 2),
            ("k_admin00000000000", "app", Some("alpha"), 32 | 16),
            ("k_edit000000000000", "app", Some("alpha"), 32 | 4 | 8),
            ("k_apps000000000000", "apps", None, 0),
        ] {
            old.execute(
                "INSERT INTO keys(id,name,token_hash,scope_type,app_id,created_at,app_permissions) VALUES(?1,?1,?1,?2,?3,'t',?4)",
                params![id, scope, app, bits],
            )
            .unwrap();
        }
        for (app, bits) in [("alpha", 1), ("bravo", 2 | 4)] {
            old.execute(
                "INSERT INTO key_app_scopes(key_id,app_id,permissions) VALUES('k_apps000000000000',?1,?2)",
                params![app, bits],
            )
            .unwrap();
        }
        old.execute(
            "INSERT INTO releases(app_id,version,content_hash,size_bytes,manifest,uploaded_at) VALUES('alpha','1','sha256:aa',1,'{}','u1')",
            [],
        )
        .unwrap();
        migrate(&mut old).unwrap();
        let bits = |id: &str| key_by_id(&old, id).unwrap().unwrap().app_permissions;
        assert_eq!(bits("k_host000000000000"), 0);
        assert_eq!(bits("k_legacy0000000000"), 1 | 64);
        assert_eq!(bits("k_granular00000000"), 32 | 1 | 64);
        assert_eq!(bits("k_admin00000000000"), 32);
        assert_eq!(bits("k_edit000000000000"), 32);
        assert_eq!(
            bits("k_readonly00000000"),
            32,
            "a key without Deploy gains nothing"
        );
        let scopes = key_app_scopes(&old, "k_apps000000000000").unwrap();
        assert_eq!(
            scopes
                .iter()
                .map(|s| (s.app.as_str(), s.permissions))
                .collect::<Vec<_>>(),
            vec![("alpha", 1 | 64), ("bravo", 0)]
        );
        // The widened CHECKs accept the new bit and still refuse a bit that does not exist.
        old.execute(
            "UPDATE keys SET app_permissions = 127 WHERE id='k_legacy0000000000'",
            [],
        )
        .unwrap();
        assert!(
            old.execute(
                "UPDATE keys SET app_permissions = 128 WHERE id='k_legacy0000000000'",
                []
            )
            .is_err()
        );
        assert!(
            old.execute("UPDATE key_app_scopes SET permissions = 128", [])
                .is_err()
        );
        // An existing release is activated; a new upload is Staged until it first becomes active.
        assert_eq!(
            get_release(&old, "alpha", "1")
                .unwrap()
                .unwrap()
                .activated_at
                .as_deref(),
            Some("u1")
        );
        let tx = old.transaction().unwrap();
        insert_release_row(
            &tx,
            "alpha",
            &ReleaseRow {
                version: "2".into(),
                content_hash: "sha256:bb".into(),
                size_bytes: 1,
                manifest: "{}".into(),
                uploaded_at: "u2".into(),
                notes: None,
                activated_at: None,
            },
        )
        .unwrap();
        tx.commit().unwrap();
        assert_eq!(
            get_release(&old, "alpha", "2")
                .unwrap()
                .unwrap()
                .activated_at,
            None
        );
        let finish = |old: &mut Connection, version: &str| {
            finish_operation(
                old,
                "alpha",
                &Finish {
                    active_version: Some(version),
                    health: None,
                    last: None,
                },
            )
            .unwrap();
        };
        finish(&mut old, "1");
        assert_eq!(
            get_release(&old, "alpha", "2")
                .unwrap()
                .unwrap()
                .activated_at,
            None,
            "a revert to 1 stamps only 1"
        );
        finish(&mut old, "2");
        let first = get_release(&old, "alpha", "2")
            .unwrap()
            .unwrap()
            .activated_at;
        assert!(first.is_some());
        finish(&mut old, "1");
        finish(&mut old, "2");
        assert_eq!(
            get_release(&old, "alpha", "2")
                .unwrap()
                .unwrap()
                .activated_at,
            first,
            "the first activation is kept"
        );
    }

    #[test]
    fn app_management_upgrade_is_lossless_and_the_slot_follows_the_stored_row() {
        // A schema-10 database with a pre-D64 app-set key upgrades to 11 with that key
        // untouched and holding neither duty.
        let mut c = Connection::open_in_memory().unwrap();
        c.pragma_update(None, "foreign_keys", "ON").unwrap();
        for (i, sql) in MIGRATIONS[..10].iter().enumerate() {
            c.execute_batch(sql).unwrap();
            c.pragma_update(None, "user_version", i + 1).unwrap();
        }
        for (id, port) in [("alpha", 20001), ("bravo", 20002)] {
            c.execute(
                "INSERT INTO apps(id,hostname,port,lifecycle,created_at) VALUES(?1,?2,?3,'undeployed','t')",
                params![id, format!("{id}.example.test"), port],
            )
            .unwrap();
        }
        let set = |id: &str, hash: &str| {
            let mut k = host_key(id, hash, None);
            k.scope_type = "apps".into();
            k
        };
        let grant = |app: &str| KeyAppScope {
            app: app.into(),
            permissions: 1,
        };
        insert_scoped_key(
            &mut c,
            &set("k_old0000000000000", "h1"),
            &[grant("alpha")],
            &KeyAppManagement::default(),
        )
        .unwrap();
        migrate(&mut c).unwrap();
        let v: usize = c
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, MIGRATIONS.len());
        assert_eq!(
            key_app_management(&c, "k_old0000000000000").unwrap(),
            KeyAppManagement::default()
        );
        // D85: the migrated Deploy grant also holds Upload Releases (64).
        assert_eq!(
            key_app_scopes(&c, "k_old0000000000000").unwrap(),
            vec![KeyAppScope {
                app: "alpha".into(),
                permissions: 1 | 64
            }]
        );
        assert_eq!(
            check_app_slot(&c, "k_old0000000000000"),
            Err(SlotError::NotAllowed)
        );
        assert_eq!(
            check_app_delete(&c, "k_old0000000000000", "alpha"),
            Err(SlotError::NotAllowed)
        );

        // Capped key: the initial grant counts, the slot is checked against stored rows.
        let capped = KeyAppManagement {
            create: true,
            max_apps: Some(2),
            delete: true,
        };
        insert_scoped_key(
            &mut c,
            &set("k_cap0000000000000", "h2"),
            &[grant("alpha")],
            &capped,
        )
        .unwrap();
        assert_eq!(
            key_app_management(&c, "k_cap0000000000000").unwrap(),
            capped
        );
        assert_eq!(check_app_slot(&c, "k_cap0000000000000"), Ok(()));
        assert_eq!(check_app_delete(&c, "k_cap0000000000000", "alpha"), Ok(()));
        assert_eq!(
            check_app_delete(&c, "k_cap0000000000000", "bravo"),
            Err(SlotError::NotAllowed)
        );
        {
            let tx = c.transaction().unwrap();
            grant_created_app(&tx, "k_cap0000000000000", "bravo").unwrap();
            tx.commit().unwrap();
        }
        assert_eq!(
            check_app_slot(&c, "k_cap0000000000000"),
            Err(SlotError::LimitReached(2))
        );
        // Deleting an app drops its entry and frees the slot.
        delete_app_rows(&mut c, "bravo").unwrap();
        assert_eq!(check_app_slot(&c, "k_cap0000000000000"), Ok(()));
        // Unlimited never fills; a revoked key is refused at the moment of use.
        let unlimited = KeyAppManagement {
            create: true,
            max_apps: None,
            delete: false,
        };
        insert_scoped_key(&mut c, &set("k_unl0000000000000", "h3"), &[], &unlimited).unwrap();
        assert_eq!(check_app_slot(&c, "k_unl0000000000000"), Ok(()));
        c.execute(
            "UPDATE keys SET revoked_at='2020-01-01T00:00:00Z' WHERE id='k_unl0000000000000'",
            [],
        )
        .unwrap();
        assert_eq!(
            check_app_slot(&c, "k_unl0000000000000"),
            Err(SlotError::Key(KeyError::Revoked))
        );
        // Removing the key removes its duties with it.
        c.execute("DELETE FROM keys WHERE id='k_cap0000000000000'", [])
            .unwrap();
        let rows: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM key_app_management WHERE key_id='k_cap0000000000000'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rows, 0);
    }

    #[test]
    fn the_old_narrow_administer_grant_is_stripped_not_upgraded() {
        // D69: bit 4 changed meaning to the full app grant, so upgrading must clear it from
        // every stored key and scope entry and leave every other bit exactly as it was.
        let mut old = Connection::open_in_memory().unwrap();
        old.pragma_update(None, "foreign_keys", "ON").unwrap();
        for (i, sql) in MIGRATIONS[..11].iter().enumerate() {
            old.execute_batch(sql).unwrap();
            old.pragma_update(None, "user_version", i + 1).unwrap();
        }
        for (id, port) in [("alpha", 20001), ("bravo", 20002)] {
            old.execute(
                "INSERT INTO apps(id,hostname,port,lifecycle,created_at) VALUES(?1,?2,?3,'undeployed','t')",
                params![id, format!("{id}.example.test"), port],
            )
            .unwrap();
        }
        let key = |id: &str, scope: &str, app: Option<&str>, bits: u8| {
            old.execute(
                "INSERT INTO keys(id,name,token_hash,scope_type,app_id,created_at,app_permissions) VALUES(?1,?1,?1,?2,?3,'t',?4)",
                params![id, scope, app, bits],
            )
            .unwrap();
        };
        // granular(32) + deploy(1) + users(8) + old administer(16); a key without it; legacy.
        key("k_single00000000a", "app", Some("alpha"), 32 | 1 | 8 | 16);
        key("k_single00000000b", "app", Some("bravo"), 32 | 2 | 4);
        key("k_legacy00000000c", "app", Some("alpha"), 1);
        key("k_apps000000000dd", "apps", None, 0);
        for (app, bits) in [("alpha", 16u8 | 2), ("bravo", 16u8)] {
            old.execute(
                "INSERT INTO key_app_scopes(key_id,app_id,permissions) VALUES('k_apps000000000dd',?1,?2)",
                params![app, bits],
            )
            .unwrap();
        }
        migrate_step(&mut old, 11, MIGRATIONS[11]).unwrap();
        assert_eq!(
            old.query_row(
                "SELECT app_permissions FROM keys WHERE id='k_single00000000a'",
                [],
                |row| row.get::<_, u8>(0),
            )
            .unwrap(),
            32 | 1 | 8
        );
        assert_eq!(
            key_app_scopes(&old, "k_apps000000000dd").unwrap()[0].permissions,
            2
        );
        // D127 later removes every remaining data and user grant.
        migrate(&mut old).unwrap();
        let bits = |id: &str| key_by_id(&old, id).unwrap().unwrap().app_permissions;
        // D85: every Deploy grant gains Upload Releases (64); no other grant does.
        assert_eq!(bits("k_single00000000a"), 32 | 1 | 64);
        assert_eq!(bits("k_single00000000b"), 32);
        assert_eq!(bits("k_legacy00000000c"), 1 | 64);
        let scoped = |app: &str| -> u8 {
            old.query_row(
                "SELECT permissions FROM key_app_scopes WHERE key_id='k_apps000000000dd' AND app_id=?1",
                [app],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!((scoped("alpha"), scoped("bravo")), (0, 0));
    }

    #[test]
    fn multi_app_scopes_survive_upgrade_and_follow_their_apps() {
        // A schema-9 database with a host key and a legacy single-app key upgrades without
        // losing either; migration 10 only widens the scope CHECK.
        let mut old = Connection::open_in_memory().unwrap();
        old.pragma_update(None, "foreign_keys", "ON").unwrap();
        for (i, sql) in MIGRATIONS[..9].iter().enumerate() {
            old.execute_batch(sql).unwrap();
            old.pragma_update(None, "user_version", i + 1).unwrap();
        }
        for (id, port) in [("alpha", 20001), ("bravo", 20002)] {
            old.execute(
                "INSERT INTO apps(id,hostname,port,lifecycle,created_at) VALUES(?1,?2,?3,'undeployed','t')",
                params![id, format!("{id}.example.test"), port],
            )
            .unwrap();
        }
        insert_key(&mut old, &host_key("k_host000000000000", "h1", None)).unwrap();
        // A live dashboard session references the key row by foreign key: the rebuild must
        // not take it with the dropped table.
        old.execute(
            "INSERT INTO sessions(id,token_hash,key_id,created_at,expires_at,last_seen_at) VALUES('s1','sh1','k_host000000000000','t','t','t')",
            [],
        )
        .unwrap();
        let mut legacy = host_key("k_legacy0000000000", "h2", None);
        legacy.scope_type = "app".into();
        legacy.app_id = Some("alpha".into());
        legacy.app_permissions = 1;
        insert_key(&mut old, &legacy).unwrap();
        migrate(&mut old).unwrap();
        let host = key_by_id(&old, "k_host000000000000").unwrap().unwrap();
        assert_eq!(host.scope_type, "host");
        assert_eq!(key_app_permission(&old, &host, "alpha").unwrap(), None);
        let sessions: i64 = old
            .query_row(
                "SELECT COUNT(*) FROM sessions WHERE key_id=?1",
                ["k_host000000000000"],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(sessions, 1, "the rebuilt keys table keeps its sessions");
        let legacy = key_by_id(&old, "k_legacy0000000000").unwrap().unwrap();
        assert_eq!(legacy.scope_type, "app");
        assert_eq!(legacy.app_id.as_deref(), Some("alpha"));
        assert_eq!(
            legacy.app_permissions,
            1 | 64,
            "D85: a legacy Deploy key gains Upload"
        );
        assert_eq!(
            key_app_permission(&old, &legacy, "alpha").unwrap(),
            Some(1 | 64)
        );
        assert_eq!(key_app_permission(&old, &legacy, "bravo").unwrap(), None);

        // The explicit set: per-app bits, no union, ordered by app ID, listed per app.
        let mut key = host_key("k_set0000000000000", "h3", None);
        key.scope_type = "apps".into();
        key.app_id = None;
        insert_scoped_key(
            &mut old,
            &key,
            &[
                KeyAppScope {
                    app: "bravo".into(),
                    permissions: 2,
                },
                KeyAppScope {
                    app: "alpha".into(),
                    permissions: 1,
                },
            ],
            &KeyAppManagement::default(),
        )
        .unwrap();
        let key = key_by_id(&old, "k_set0000000000000").unwrap().unwrap();
        let scopes = key_app_scopes(&old, &key.id).unwrap();
        assert_eq!(
            scopes,
            vec![
                KeyAppScope {
                    app: "alpha".into(),
                    permissions: 1
                },
                KeyAppScope {
                    app: "bravo".into(),
                    permissions: 2
                },
            ]
        );
        assert_eq!(key_app_permission(&old, &key, "alpha").unwrap(), Some(1));
        assert_eq!(key_app_permission(&old, &key, "bravo").unwrap(), Some(2));
        assert_eq!(key_app_permission(&old, &key, "charlie").unwrap(), None);
        let listed: Vec<String> = list_keys(&old, Some("bravo"))
            .unwrap()
            .into_iter()
            .map(|k| k.id)
            .collect();
        assert!(listed.contains(&key.id));
        assert!(!listed.contains(&legacy.id) && !listed.contains(&host.id));

        // Deleting an app removes its entry in the same transaction; a later app that
        // reuses the ID is a new identity and inherits nothing.
        delete_app_rows(&mut old, "alpha").unwrap();
        let key = key_by_id(&old, "k_set0000000000000").unwrap().unwrap();
        assert_eq!(key_app_permission(&old, &key, "alpha").unwrap(), None);
        assert_eq!(key_app_permission(&old, &key, "bravo").unwrap(), Some(2));
        old.execute(
            "INSERT INTO apps(id,hostname,port,lifecycle,created_at) VALUES('alpha','alpha.example.test',20001,'undeployed','again')",
            [],
        )
        .unwrap();
        let key = key_by_id(&old, "k_set0000000000000").unwrap().unwrap();
        assert_eq!(key_app_permission(&old, &key, "alpha").unwrap(), None);
        assert!(
            !list_keys(&old, Some("alpha"))
                .unwrap()
                .iter()
                .any(|k| k.id == key.id)
        );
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
    fn revoking_a_disabled_host_key_is_not_a_lockout() {
        let mut c = mem();
        insert_key(&mut c, &host_key("k_aaaaaaaaaaaaaaaa", "h1", None)).unwrap();
        insert_key(&mut c, &host_key("k_bbbbbbbbbbbbbbbb", "h2", None)).unwrap();
        c.execute(
            "UPDATE keys SET enabled = 0 WHERE id = 'k_bbbbbbbbbbbbbbbb'",
            [],
        )
        .unwrap();
        assert!(matches!(
            revoke_key(&mut c, "k_bbbbbbbbbbbbbbbb").unwrap(),
            RevokeOutcome::Revoked(_)
        ));
        // The only enabled host key is still protected.
        assert!(matches!(
            revoke_key(&mut c, "k_aaaaaaaaaaaaaaaa").unwrap(),
            RevokeOutcome::LastHostKey
        ));
        // A disabled key alone does not make the last enabled one revocable either.
        let mut c = mem();
        insert_key(&mut c, &host_key("k_cccccccccccccccc", "h3", None)).unwrap();
        c.execute(
            "UPDATE keys SET enabled = 0 WHERE id = 'k_cccccccccccccccc'",
            [],
        )
        .unwrap();
        assert!(matches!(
            revoke_key(&mut c, "k_cccccccccccccccc").unwrap(),
            RevokeOutcome::Revoked(_)
        ));
    }

    #[test]
    fn demotion_permanently_ends_native_admin_grants_but_not_sessions() {
        let mut c = mem();
        app(&mut c, "alpha");
        insert_key(&mut c, &host_key("k_aaaaaaaaaaaaaaaa", "h1", None)).unwrap();
        insert_key(&mut c, &host_key("k_bbbbbbbbbbbbbbbb", "h2", None)).unwrap();
        let far = "2999-01-01T00:00:00Z";
        insert_session(&c, "s1", "sh1", "k_aaaaaaaaaaaaaaaa", far).unwrap();
        // One redeemed grant and one unredeemed code, both from the demoted key's session.
        insert_admin_grant(&c, "g1", "code1", "alpha", "s1", far).unwrap();
        insert_admin_grant(&c, "g2", "code2", "alpha", "s1", far).unwrap();
        assert!(
            consume_admin_grant(&mut c, "code1", "alpha", "cookie1", Duration::minutes(30))
                .unwrap()
                .is_some()
        );
        assert!(admin_grant_valid(&c, "cookie1", "alpha").unwrap());
        // D119: the audit lookup names the session and key (ids only) while the grant is live.
        assert_eq!(
            admin_grant_actor(&c, "cookie1", "alpha").unwrap(),
            Some(("s1".to_string(), "k_aaaaaaaaaaaaaaaa".to_string()))
        );
        assert_eq!(admin_grant_actor(&c, "cookie1", "beta").unwrap(), None);

        let none = KeyAppManagement::default();
        let mut demoted = host_key("k_aaaaaaaaaaaaaaaa", "h1", None);
        demoted.scope_type = "apps".into();
        assert!(matches!(
            update_key_scope(&mut c, &demoted.id, &demoted, &[], &none).unwrap(),
            UpdateOutcome::Updated
        ));
        assert!(!admin_grant_valid(&c, "cookie1", "alpha").unwrap());
        assert_eq!(admin_grant_actor(&c, "cookie1", "alpha").unwrap(), None);
        // The ordinary session survives; only the grants went.
        assert!(session_by_hash(&c, "sh1").unwrap().is_some());

        // Re-promotion revives neither the code nor the cookie.
        let host = host_key("k_aaaaaaaaaaaaaaaa", "h1", None);
        assert!(matches!(
            update_key_scope(&mut c, &host.id, &host, &[], &none).unwrap(),
            UpdateOutcome::Updated
        ));
        assert!(!admin_grant_valid(&c, "cookie1", "alpha").unwrap());
        assert!(
            consume_admin_grant(&mut c, "code2", "alpha", "cookie2", Duration::minutes(30))
                .unwrap()
                .is_none()
        );
        let rows: i64 = c
            .query_row("SELECT COUNT(*) FROM admin_grants", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 0);
        // A grant minted after re-promotion works, and an edit that keeps host scope
        // leaves it alone.
        insert_admin_grant(&c, "g3", "code3", "alpha", "s1", far).unwrap();
        assert!(
            consume_admin_grant(&mut c, "code3", "alpha", "cookie3", Duration::minutes(30))
                .unwrap()
                .is_some()
        );
        let mut renamed = host.clone();
        renamed.name = "renamed".into();
        update_key_scope(&mut c, &renamed.id, &renamed, &[], &none).unwrap();
        assert!(admin_grant_valid(&c, "cookie3", "alpha").unwrap());
    }

    #[test]
    fn edit_rule_keeps_one_live_non_expiring_host_key() {
        let mut c = mem();
        insert_key(&mut c, &host_key("k_aaaaaaaaaaaaaaaa", "h1", None)).unwrap();
        let none = KeyAppManagement::default();
        // D67 cannot do what D3 refuses: demote the only live non-expiring host key.
        let mut demoted = host_key("k_aaaaaaaaaaaaaaaa", "h1", None);
        demoted.scope_type = "apps".into();
        assert!(matches!(
            update_key_scope(&mut c, &demoted.id, &demoted, &[], &none).unwrap(),
            UpdateOutcome::LastHostKey
        ));
        // Expiring it is the same lockout, whatever the date.
        let expiring = host_key("k_aaaaaaaaaaaaaaaa", "h1", Some("2999-01-01T00:00:00Z"));
        assert!(matches!(
            update_key_scope(&mut c, &expiring.id, &expiring, &[], &none).unwrap(),
            UpdateOutcome::LastHostKey
        ));
        // A refused edit changes nothing at all.
        let row = key_by_id(&c, "k_aaaaaaaaaaaaaaaa").unwrap().unwrap();
        assert_eq!(
            (
                row.scope_type.as_str(),
                row.expires_at.as_deref(),
                row.name.as_str()
            ),
            ("host", None, "n")
        );
        // A permitted edit is not blocked: renaming and re-asserting host/no-expiry.
        let mut renamed = host_key("k_aaaaaaaaaaaaaaaa", "h1", None);
        renamed.name = "renamed".into();
        assert!(matches!(
            update_key_scope(&mut c, &renamed.id, &renamed, &[], &none).unwrap(),
            UpdateOutcome::Updated
        ));
        assert_eq!(
            key_by_id(&c, "k_aaaaaaaaaaaaaaaa").unwrap().unwrap().name,
            "renamed"
        );
        // A second non-expiring host key lifts the block, exactly as for revocation.
        insert_key(&mut c, &host_key("k_bbbbbbbbbbbbbbbb", "h2", None)).unwrap();
        assert!(matches!(
            update_key_scope(&mut c, &demoted.id, &demoted, &[], &none).unwrap(),
            UpdateOutcome::Updated
        ));
        // Now the survivor is the last one, so its own demotion and expiry are refused.
        let survivor = host_key("k_bbbbbbbbbbbbbbbb", "h2", None);
        let mut survivor_demoted = survivor.clone();
        survivor_demoted.scope_type = "apps".into();
        assert!(matches!(
            update_key_scope(&mut c, &survivor_demoted.id, &survivor_demoted, &[], &none).unwrap(),
            UpdateOutcome::LastHostKey
        ));
        assert!(matches!(
            update_key_scope(
                &mut c,
                &survivor.id,
                &host_key("k_bbbbbbbbbbbbbbbb", "h2", Some("2999-01-01T00:00:00Z")),
                &[],
                &none
            )
            .unwrap(),
            UpdateOutcome::LastHostKey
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
    fn app_insert_claims_the_whole_routing_set_or_nothing() {
        let mut c = mem();
        let a = app_with(
            &mut c,
            "alpha",
            &["alpha.custom.test", "alpha.example.test"],
        );
        let b = app(&mut c, "beta");
        assert_ne!(a.port, b.port);
        assert_eq!(a.lifecycle, "undeployed");
        // The generated name is primary; an identical custom name is one route.
        assert_eq!(
            names(&c, "alpha"),
            [
                ("alpha.example.test".into(), "generated".into(), true),
                ("alpha.custom.test".into(), "custom".into(), false)
            ]
        );
        let new = |c: &mut Connection, id: &str, custom: &[&str]| {
            let custom: Vec<String> = custom.iter().map(|h| h.to_string()).collect();
            insert_app(
                c,
                id,
                &custom,
                "on-demand",
                MGMT,
                39999,
                crate::runtime::latest(),
            )
        };
        assert!(matches!(
            new(&mut c, "alpha", &[]),
            Err(CreateError::AppExists)
        ));
        // A custom name owned by another app rejects the whole app, naming the owner.
        let Err(CreateError::Hostnames(conflicts)) =
            new(&mut c, "gamma", &["beta.example.test", "free.example.test"])
        else {
            panic!("expected conflict")
        };
        assert_eq!(
            conflicts,
            [NameConflict {
                app: "gamma".into(),
                hostname: "beta.example.test".into(),
                reason: ConflictReason::Owned("beta".into())
            }]
        );
        // The reserved management host is refused, as a custom name and as a derived one.
        assert!(matches!(
            new(&mut c, "gamma", &[MGMT]),
            Err(CreateError::Hostnames(v)) if v[0].reason == ConflictReason::Management
        ));
        assert_eq!(list_apps(&c).unwrap().len(), 2, "nothing partial was kept");
        assert!(owner_of(&c, "free.example.test").unwrap().is_none());
        let vars = list_variables(&c, "alpha").unwrap();
        assert_eq!(
            vars.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(),
            ["PLATFORM_MODE"]
        );
    }

    #[test]
    fn a_derived_name_never_takes_a_name_an_app_already_owns() {
        let mut c = mem();
        // `scouts.example.test` is claimed first, by another app as a custom name.
        app_with(&mut c, "other", &["scouts.example.test"]);
        let Err(CreateError::Hostnames(v)) = insert_app(
            &mut c,
            "scouts",
            &[],
            "on-demand",
            MGMT,
            39999,
            crate::runtime::latest(),
        ) else {
            panic!("expected conflict")
        };
        assert_eq!(v[0].reason, ConflictReason::Owned("other".into()));
        // Reverse order: the derived name exists first, the custom claim loses.
        app(&mut c, "late");
        let err = add_hostname(&mut c, "other", "late.example.test", MGMT);
        assert!(matches!(
            err,
            Err(HostnameOpError::Conflict(NameConflict { reason: ConflictReason::Owned(o), .. })) if o == "late"
        ));
        // An app adding its own generated name changes nothing.
        add_hostname(&mut c, "late", "late.example.test", MGMT)
            .ok()
            .unwrap();
        assert_eq!(names(&c, "late").len(), 1);
        // The management host cannot be added.
        assert!(matches!(
            add_hostname(&mut c, "late", MGMT, MGMT),
            Err(HostnameOpError::Conflict(NameConflict {
                reason: ConflictReason::Management,
                ..
            }))
        ));
        // An app id whose derived name is the management host is refused.
        let tx = c.transaction().unwrap();
        put_setting(&tx, "base_domain", Some("test")).unwrap();
        tx.commit().unwrap();
        assert!(matches!(
            insert_app(&mut c, "example", &[], "on-demand", "example.test", 39999, crate::runtime::latest()),
            Err(CreateError::Hostnames(v)) if v[0].reason == ConflictReason::Management
        ));
    }

    #[test]
    fn add_remove_and_primary_follow_the_rules() {
        let mut c = mem();
        app(&mut c, "alpha");
        app(&mut c, "beta");
        add_hostname(&mut c, "alpha", "a.custom.test", MGMT)
            .ok()
            .unwrap();
        add_hostname(&mut c, "alpha", "a.custom.test", MGMT)
            .ok()
            .unwrap();
        assert_eq!(names(&c, "alpha").len(), 2);
        // Switching primary changes the one row and nothing else.
        set_primary_hostname(&mut c, "alpha", "a.custom.test", false, |_| false)
            .ok()
            .unwrap();
        let row = get_app(&c, "alpha").unwrap().unwrap();
        assert_eq!(row.hostname, "a.custom.test");
        assert_eq!(
            names(&c, "alpha")[0],
            ("a.custom.test".into(), "custom".into(), true)
        );
        // Not another app's name, and not an unknown name.
        for h in ["beta.example.test", "nope.custom.test"] {
            assert!(matches!(
                set_primary_hostname(&mut c, "alpha", h, false, |_| false),
                Err(HostnameOpError::NotFound)
            ));
        }
        // The primary and the generated name stay.
        assert!(matches!(
            remove_hostname(&mut c, "alpha", "a.custom.test", false, |_| false),
            Err(HostnameOpError::IsPrimary)
        ));
        assert!(matches!(
            remove_hostname(&mut c, "alpha", "alpha.example.test", false, |_| false),
            Err(HostnameOpError::IsGenerated)
        ));
        set_primary_hostname(&mut c, "alpha", "alpha.example.test", false, |_| false)
            .ok()
            .unwrap();
        remove_hostname(&mut c, "alpha", "a.custom.test", false, |_| false)
            .ok()
            .unwrap();
        assert!(owner_of(&c, "a.custom.test").unwrap().is_none());
        // Another app may now claim the released name.
        add_hostname(&mut c, "beta", "a.custom.test", MGMT)
            .ok()
            .unwrap();
        // A cap bounds the table per app.
        for i in 0..MAX_APP_HOSTNAMES {
            let h = format!("n{i}.many.test");
            match add_hostname(&mut c, "beta", &h, MGMT) {
                Ok(_) => {}
                Err(HostnameOpError::TooMany) => {
                    assert_eq!(names(&c, "beta").len(), MAX_APP_HOSTNAMES);
                    return;
                }
                Err(_) => panic!("unexpected error"),
            }
        }
        panic!("the cap never applied");
    }

    #[test]
    fn concurrent_claims_have_exactly_one_winner() {
        let dir = std::env::temp_dir().join(format!("hn-{}-{}", std::process::id(), now_string()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("platform.db");
        {
            let mut c = open(&path).unwrap();
            for id in ["alpha", "beta", "gamma", "delta"] {
                app(&mut c, id);
            }
        }
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(4));
        let threads: Vec<_> = ["alpha", "beta", "gamma", "delta"]
            .into_iter()
            .map(|id| {
                let (path, barrier) = (path.clone(), barrier.clone());
                std::thread::spawn(move || {
                    let mut c = open(&path).unwrap();
                    barrier.wait();
                    add_hostname(&mut c, id, "shared.custom.test", MGMT).is_ok()
                })
            })
            .collect();
        let wins = threads
            .into_iter()
            .map(|t| t.join().unwrap())
            .filter(|w| *w)
            .count();
        assert_eq!(wins, 1);
        let c = open(&path).unwrap();
        let n: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM app_hostnames WHERE hostname='shared.custom.test'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn schema_forbids_undeployed_apps_with_an_active_version_and_bad_secret_rows() {
        let mut c = mem();
        app(&mut c, "alpha");
        assert!(
            c.execute("UPDATE apps SET active_version='1' WHERE id='alpha'", [])
                .is_err()
        );
        assert!(c.execute("INSERT INTO app_variables(app_id,name,value,secret,updated_at) VALUES('alpha','X','v',1,'t')", []).is_err());
        assert!(c.execute("INSERT INTO app_variables(app_id,name,value,sealed,secret,updated_at) VALUES('alpha','X','v',x'00',0,'t')", []).is_err());
    }

    #[test]
    fn delete_removes_only_app_set_keys_that_have_nothing_left() {
        let mut c = mem();
        app(&mut c, "alpha");
        app(&mut c, "bravo");
        let keys: [(&str, &[&str], bool); 4] = [
            ("k_only000000000000", &["alpha"], false),
            ("k_both000000000000", &["alpha", "bravo"], false),
            ("k_maker00000000000", &["alpha"], true),
            ("k_empty00000000000", &[], false),
        ];
        for (id, apps, create) in keys {
            let mut k = host_key(id, id, None);
            k.scope_type = "apps".into();
            insert_key(&mut c, &k).unwrap();
            for app in apps {
                c.execute(
                    "INSERT INTO key_app_scopes(key_id,app_id,permissions) VALUES(?1,?2,1)",
                    [id, app],
                )
                .unwrap();
            }
            c.execute(
                "INSERT INTO key_app_management(key_id,can_create,can_delete) VALUES(?1,?2,1)",
                params![id, create],
            )
            .unwrap();
        }
        assert_eq!(delete_app_rows(&mut c, "alpha").unwrap(), 1);
        let mut left: Vec<_> = list_keys(&c, None)
            .unwrap()
            .into_iter()
            .map(|k| k.id)
            .collect();
        left.sort();
        assert_eq!(
            left,
            [
                "k_both000000000000",
                "k_empty00000000000",
                "k_maker00000000000"
            ]
        );
    }

    #[test]
    fn delete_removes_keys_variables_and_row_and_freed_port_is_reused() {
        let mut c = mem();
        let a = app(&mut c, "alpha");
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
        let again = app(&mut c, "alpha");
        assert_eq!(again.port, a.port);
    }

    #[test]
    fn base_domain_change_is_atomic_preserves_routes_and_reports_offenders() {
        let mut c = mem();
        // D54: nothing configured yet means no worker cap, not a default.
        assert_eq!(host_settings(&c).unwrap().max_active_workers, None);
        app_with(&mut c, "alpha", &["alpha.custom.test"]);
        app(&mut c, "beta");
        app_with(&mut c, "fixed", &["alpha.other.test"]);
        set_primary_hostname(&mut c, "alpha", "alpha.custom.test", false, |_| false)
            .ok()
            .unwrap();
        let mut patch = patch_base(Some("new.test"));
        patch.max_active_workers = Some(Some(4));
        let ok = update_host_settings(&mut c, &patch, "manage.new.test")
            .ok()
            .unwrap();
        assert_eq!(
            (ok.base_domain.as_deref(), ok.max_active_workers),
            (Some("new.test"), Some(4))
        );
        // The new generated name routes; the old one is kept as `retained`; the primary
        // (a custom name here) did not move.
        assert_eq!(
            names(&c, "alpha"),
            [
                ("alpha.custom.test".into(), "custom".into(), true),
                ("alpha.new.test".into(), "generated".into(), false),
                ("alpha.example.test".into(), "retained".into(), false),
            ]
        );
        // A retained name is the operator's to remove, and only then does it stop routing.
        // A primary that was generated stays primary under its retained kind.
        assert_eq!(
            get_app(&c, "beta").unwrap().unwrap().hostname,
            "beta.example.test"
        );
        assert_eq!(names(&c, "beta")[0].1, "retained");
        // Another app's custom name is never taken by a derived one: nothing changes.
        let before: Vec<_> = list_apps(&c)
            .unwrap()
            .into_iter()
            .map(|a| a.hostnames)
            .collect();
        let err = update_host_settings(&mut c, &patch_base(Some("other.test")), MGMT);
        let Err(SettingsError::HostnameConflict(v)) = err else {
            panic!("expected conflict")
        };
        assert_eq!(
            v,
            [NameConflict {
                app: "alpha".into(),
                hostname: "alpha.other.test".into(),
                reason: ConflictReason::Owned("fixed".into())
            }]
        );
        let after: Vec<_> = list_apps(&c)
            .unwrap()
            .into_iter()
            .map(|a| a.hostnames)
            .collect();
        assert_eq!(before, after);
        assert_eq!(
            host_settings(&c).unwrap().base_domain.as_deref(),
            Some("new.test")
        );
        // Management host collision: the whole patch rolls back.
        let mut bad = patch_base(Some("x.test"));
        bad.max_active_workers = Some(Some(9));
        let err = update_host_settings(&mut c, &bad, "alpha.x.test");
        let Err(SettingsError::HostnameConflict(v)) = err else {
            panic!("expected conflict")
        };
        assert_eq!(v.len(), 1);
        assert_eq!(
            (v[0].app.as_str(), &v[0].reason),
            ("alpha", &ConflictReason::Management)
        );
        assert_eq!(host_settings(&c).unwrap().max_active_workers, Some(4));
        // D54: unsetting removes the stored row; an explicit value was preserved above.
        let mut unset = patch_base(None);
        unset.max_active_workers = Some(None);
        let ok = update_host_settings(&mut c, &unset, MGMT).ok().unwrap();
        assert_eq!(ok.max_active_workers, None);
        // Unsetting falls back to the management host as the base.
        update_host_settings(&mut c, &patch_base(None), "manage.test")
            .ok()
            .unwrap();
        assert!(owner_of(&c, "alpha.manage.test").unwrap().as_deref() == Some("alpha"));
        // Moving back re-promotes the retained name instead of duplicating it.
        update_host_settings(&mut c, &patch_base(Some("example.test")), "manage.test")
            .ok()
            .unwrap();
        assert!(names(&c, "alpha").contains(&(
            "alpha.example.test".into(),
            "generated".into(),
            false
        )));
    }

    #[test]
    fn a_supplied_base_is_stored_and_keeps_old_names_routing() {
        let mut c = mem();
        app(&mut c, "alpha");
        let skipped = reconcile_generated(&mut c, "cargopants.new.test", Some("new.test")).unwrap();
        assert!(skipped.is_empty());
        assert_eq!(
            names(&c, "alpha"),
            [
                ("alpha.example.test".into(), "retained".into(), true),
                ("alpha.new.test".into(), "generated".into(), false),
            ]
        );
        // Unsetting the variable leaves the stored base in place.
        reconcile_generated(&mut c, "cargopants.new.test", None).unwrap();
        assert_eq!(
            host_settings(&c).unwrap().base_domain.as_deref(),
            Some("new.test")
        );
        // With no address at all, apps sit beside the dashboard on this machine.
        assert_eq!(
            effective_base(None, crate::naming::DEFAULT_MANAGEMENT_HOST),
            "localhost"
        );
        assert_eq!(effective_base(None, "manage.x.test"), "manage.x.test");
    }

    #[test]
    fn migration_from_the_single_hostname_schema_keeps_every_route() {
        // A database exactly as the previous version left it: schema 7, one hostname per
        // app in `apps.hostname`, the `PLATFORM_HOSTNAME` setting, a base domain.
        let mut c = Connection::open_in_memory().unwrap();
        c.pragma_update(None, "foreign_keys", "ON").unwrap();
        for (i, sql) in MIGRATIONS[..7].iter().enumerate() {
            c.execute_batch(sql).unwrap();
            c.pragma_update(None, "user_version", i + 1).unwrap();
        }
        c.execute("INSERT INTO host_settings(name,value,updated_at) VALUES('base_domain','example.test','t')", []).unwrap();
        for (id, host, template, port) in [
            ("alpha", "alpha.example.test", "alpha.#", 20001),
            ("beta", "notes.example.org", "notes.example.org", 20002),
            ("gamma", "scouts.example.test", "scouts.#", 20003),
            ("scouts", "scouts.example.net", "scouts.example.net", 20004),
        ] {
            c.execute(
                "INSERT INTO apps(id,hostname,port,lifecycle,health,created_at) VALUES(?1,?2,?3,'undeployed','unknown','t')",
                params![id, host, port],
            )
            .unwrap();
            c.execute(
                "INSERT INTO app_variables(app_id,name,value,secret,updated_at) VALUES(?1,'PLATFORM_HOSTNAME',?2,0,'t')",
                params![id, template],
            )
            .unwrap();
        }
        migrate(&mut c).unwrap();
        let skipped = reconcile_generated(&mut c, MGMT, None).ok().unwrap();
        // Every route that worked before still does, under the same primary.
        for (id, host) in [
            ("alpha", "alpha.example.test"),
            ("beta", "notes.example.org"),
            ("gamma", "scouts.example.test"),
            ("scouts", "scouts.example.net"),
        ] {
            let app = get_app(&c, id).unwrap().unwrap();
            assert_eq!(
                app.hostname, host,
                "{id}: the preferred hostname is preserved"
            );
            assert!(app.hostnames[0].primary && app.hostnames[0].hostname == host);
        }
        // Derived names are added where free: alpha's own name is recognised, beta gains one,
        // and gamma's old name keeps `scouts`'s derived name out (first saved wins).
        assert_eq!(
            names(&c, "alpha"),
            [("alpha.example.test".into(), "generated".into(), true)]
        );
        assert_eq!(
            names(&c, "beta"),
            [
                ("notes.example.org".into(), "custom".into(), true),
                ("beta.example.test".into(), "generated".into(), false)
            ]
        );
        assert_eq!(names(&c, "scouts").len(), 1);
        assert_eq!(
            skipped
                .iter()
                .map(|s| (s.app.as_str(), s.hostname.as_str()))
                .collect::<Vec<_>>(),
            [("scouts", "scouts.example.test")]
        );
        // The superseded setting is gone and the schema is current.
        assert!(list_variables(&c, "alpha").unwrap().is_empty());
        let v: usize = c
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, MIGRATIONS.len());
    }

    #[test]
    fn reconcile_derives_names_for_migrated_apps_without_taking_any() {
        let mut c = mem();
        // Rows as a pre-D51 database holds them: only `apps.hostname`.
        let tx = c.transaction().unwrap();
        for (id, host, port) in [
            ("alpha", "alpha.example.test", 20001),
            ("beta", "scouts.example.test", 20002),
            ("scouts", "scouts.other.test", 20003),
        ] {
            tx.execute(
                "INSERT INTO apps(id,hostname,port,lifecycle,health,created_at) VALUES(?1,?2,?3,'undeployed','unknown','t')",
                params![id, host, port],
            )
            .unwrap();
        }
        put_setting(&tx, "base_domain", Some("example.test")).unwrap();
        tx.commit().unwrap();
        let skipped = reconcile_generated(&mut c, MGMT, None).ok().unwrap();
        // Existing routes are kept; `alpha`'s name is recognised as generated; `scouts`
        // cannot take the name `beta` already held.
        assert_eq!(
            names(&c, "alpha")[0],
            ("alpha.example.test".into(), "generated".into(), true)
        );
        assert_eq!(
            names(&c, "beta")[0],
            ("scouts.example.test".into(), "custom".into(), true)
        );
        assert_eq!(names(&c, "scouts").len(), 1);
        assert_eq!(
            skipped,
            [NameConflict {
                app: "scouts".into(),
                hostname: "scouts.example.test".into(),
                reason: ConflictReason::Owned("beta".into())
            }]
        );
        // Idempotent.
        assert_eq!(
            reconcile_generated(&mut c, MGMT, None).ok().unwrap().len(),
            1
        );
        assert_eq!(names(&c, "beta").len(), 2);
    }

    #[test]
    fn variables_patch_requires_an_active_key_for_the_target_app() {
        let mut c = mem();
        app(&mut c, "alpha");
        app(&mut c, "beta");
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
            enabled: true,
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
        let apply =
            |c: &mut Connection, app_id| apply_variables(c, app_id, &patch, Some("app-key"));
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
        app(&mut c, "alpha");
        assert!(matches!(
            apply(&mut c, "alpha"),
            Err(PatchError::Key(KeyError::Invalid))
        ));
        assert_eq!(get_variable(&c, "alpha", "TEST").unwrap(), None);
        assert_eq!(get_variable(&c, "beta", "TEST").unwrap(), None);
    }

    #[test]
    fn variables_patch_is_atomic_and_enforces_size_rules() {
        let mut c = mem();
        app(&mut c, "alpha");
        app(&mut c, "beta");
        let set = |n: &str, v: &str| VarChange {
            name: n.into(),
            op: VarOp::Set {
                value: Some(v.into()),
                sealed: None,
                secret: false,
                plain_len: v.len(),
            },
        };
        assert!(apply_variables(&mut c, "alpha", &[set("A", "1"), set("B", "2")], None).is_ok());
        // A change that fails (unknown app) leaves nothing behind.
        assert!(matches!(
            apply_variables(&mut c, "nope", &[set("A", "1")], None),
            Err(PatchError::AppNotFound)
        ));
        // Size cap across the app.
        let big = "x".repeat(32 * 1024);
        let many: Vec<_> = (0..9).map(|i| set(&format!("BIG{i}"), &big)).collect();
        assert!(matches!(
            apply_variables(&mut c, "alpha", &many, None),
            Err(PatchError::TooLarge(_))
        ));
        // Mode change is refused while the app is in maintenance.
        c.execute(
            "UPDATE apps SET lifecycle='maintenance' WHERE id='alpha'",
            [],
        )
        .unwrap();
        assert!(matches!(
            apply_variables(&mut c, "alpha", &[set("PLATFORM_MODE", "disabled")], None,),
            Err(PatchError::Busy(_))
        ));
    }

    #[test]
    fn secrets_exist_reflects_key_check_and_sealed_rows() {
        let mut c = mem();
        assert!(!secrets_exist(&c).unwrap());
        app(&mut c, "alpha");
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
