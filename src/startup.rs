//! Boot sequence: lock, DB, encryption key, bootstrap, recovery, routing table.

use crate::{
    api,
    config::Config,
    crypto::{self, Crypto},
    db::{self, Db},
    docs, keys,
    lifecycle::Sandboxed,
    naming,
    platform::*,
};
use anyhow::{Context, Result, bail, ensure};
use axum::Router;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, AtomicUsize},
    },
    time::Duration,
};
use tokio::sync::{Mutex, Semaphore};

/// Locate the sibling executables and the image-owned provisioning files.
pub fn default_paths(data: &Path) -> Result<Paths> {
    let exe = std::env::current_exe()?.canonicalize()?;
    let bin = exe
        .parent()
        .context("executable has no parent")?
        .to_path_buf();
    let libexec = bin
        .join("../libexec")
        .canonicalize()
        .unwrap_or_else(|_| bin.join("../libexec"));
    let paths = Paths {
        data: data.to_path_buf(),
        apps: data.join("apps"),
        runtimes: libexec.join("pocketbase"),
        launcher: bin.join(naming::LAUNCHER_NAME),
        provision_hooks: libexec.join("provision/pb_hooks"),
        provision_migrations: libexec.join("provision/empty_migrations"),
        cron_hooks: libexec.join("cron"),
        extensions: libexec.join(crate::extensions::BUNDLE_DIR),
    };
    ensure!(
        paths.launcher.is_file(),
        "launcher not found at {}",
        paths.launcher.display()
    );
    // D84: every catalogue runtime is bundled, intact and not writable by an app.
    crate::runtime::verify_all(&paths.runtimes)?;
    for (what, p) in [
        ("provisioning hooks", &paths.provision_hooks),
        ("provisioning migrations dir", &paths.provision_migrations),
        ("scheduled-job hooks", &paths.cron_hooks),
    ] {
        ensure!(p.is_dir(), "{what} not found at {}", p.display());
    }
    Ok(paths)
}

pub async fn build(
    cfg: Config,
    mut paths: Paths,
    provisioner: Arc<dyn Provision>,
) -> Result<Arc<Platform>> {
    std::fs::create_dir_all(&cfg.data_dir)
        .with_context(|| format!("data dir {}", cfg.data_dir.display()))?;
    let data = cfg.data_dir.canonicalize()?;
    paths.data = data.clone();
    paths.apps = data.join("apps");
    let lock = take_lock(&data)?;
    ensure!(
        !data.join("gateway.json").exists(),
        "gateway.json found in the data dir: the JSON fixture configuration is gone; the platform DB is the only configuration"
    );
    std::fs::create_dir_all(&paths.apps)?;
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&paths.apps, std::fs::Permissions::from_mode(0o700))?;
    }
    checked_dir(&paths.apps)?;
    // D49: the isolation decision. The serving binary already refused to start without the
    // supervisor capabilities (bootstrap); strict refuses here without Landlock.
    let isolation = crate::isolation::Isolation::decide(
        cfg.isolation,
        crate::isolation::Landlock::probe(),
        crate::isolation::supervisor_ready(),
    )
    .map_err(anyhow::Error::msg)?;
    eprintln!("{}", isolation.describe());
    if isolation.identities {
        crate::isolation::check_ancestors(&data)?;
        crate::isolation::check_port_range(&db::PORT_RANGE)?;
    }
    let mut conn =
        db::open(&data.join(naming::PLATFORM_DB_FILE)).context("opening the platform DB")?;
    // D49 upgrade: every app gets its persistent identity (idempotent; creation order).
    for (id, uid) in db::assign_missing_uids(&mut conn).context("assigning app identities")? {
        eprintln!("isolation: app {id} assigned identity {uid}");
    }
    let db = Db::new(conn);

    // Encryption key (D12): a wrong or missing key must fail before anything is written.
    let key_file = data.join(naming::ENCRYPTION_KEY_FILE);
    let exist = db.with(|c| db::secrets_exist(c))?;
    let (key, source) = crypto::load_or_create_key(cfg.encryption_key, &key_file, exist)?;
    let crypto = Arc::new(Crypto::new(&key));
    let stored = db.with(|c| db::meta_get(c, "key_check"))?;
    match stored {
        Some(check) => ensure!(
            crypto.verify_check_value(&check),
            "{} does not match this platform DB (wrong key), which holds encrypted values; \
             refusing to start. Restore the key that encrypted this data or start the image \
             that produced it. Setting a different key is not a rotation and nothing was \
             changed; see docs/credentials.md.",
            source.describe(&key_file)
        ),
        None => {
            ensure!(
                !exist,
                "the platform DB holds encrypted values but no key check value"
            );
            let check = crypto.check_value();
            db.with(|c| db::meta_set(c, "key_check", &check))?;
        }
    }

    // Configured management key (D45): applied on every start, never a one-time seed.
    // It owns exactly one key row; unrelated host and app keys are left alone.
    if let Some(value) = &cfg.management_key {
        let outcome =
            db.with(|c| db::apply_management_key(c, &keys::hash(value), &keys::new_key_id()))?;
        match outcome {
            db::ManagementKeyOutcome::Created { id } => {
                eprintln!("management key registered as host key {id}")
            }
            db::ManagementKeyOutcome::Applied { id } => eprintln!(
                "management key applied to host key {id}: the previously configured value \
                 (and its sessions) no longer authenticates"
            ),
            db::ManagementKeyOutcome::Unchanged { id } => {
                eprintln!("management key matches host key {id}")
            }
            db::ManagementKeyOutcome::Collision { id, name } => bail!(
                "{} is already the token of existing key {id} ({name:?}); set a different \
                 value or revoke that key first. Nothing was changed.",
                naming::env_name("MANAGEMENT_KEY")
            ),
        }
    }

    // Unset: stop owning the row. It stays a normal host key (revocable, not marked
    // supplied) so removing the variable never silently revokes access (D45).
    if cfg.management_key.is_none() && db.with(|c| db::release_management_key(c))? {
        eprintln!(
            "{} is not set: the previously configured management key row is now an \
             ordinary host key",
            naming::env_name("MANAGEMENT_KEY")
        )
    }

    // Bootstrap (D3): once, ever. The management key does not consume this seed, so both
    // apply on a first start and the bootstrap variable is ignored from then on.
    let bootstrap_done = db.with(|c| db::bootstrap_done(c))?;
    match (&cfg.bootstrap_key, bootstrap_done) {
        (Some(k), false) => {
            let (hash, id) = (keys::hash(k), keys::new_key_id());
            db.with(|c| db::bootstrap(c, &hash, &id))?;
            eprintln!("bootstrap host key registered as {id}");
        }
        (Some(_), true) => eprintln!(
            "warning: {} is still set but is ignored: bootstrap already happened. Remove it from the environment.",
            naming::env_name("BOOTSTRAP_KEY")
        ),
        (None, false) => {
            if cfg.management_key.is_none() {
                eprintln!(
                    "warning: no key exists and neither {} nor {} is set: the management API answers 503 not_bootstrapped",
                    naming::env_name("BOOTSTRAP_KEY"),
                    naming::env_name("MANAGEMENT_KEY")
                )
            }
        }
        (None, true) => {}
    }
    // Any key row (live or an audit stub) makes the API authenticatable; without one the
    // management API answers 503 not_bootstrapped to anonymous callers (D3).
    let bootstrapped = bootstrap_done || db.with(|c| db::any_key(c))?;

    // D51: bring every app's generated hostname up to date with the app base and the
    // management host, and copy any primary that is missing from the routing table. A
    // derived name another app already owns is skipped (first saved wins), never taken.
    for skipped in db
        .with(|c| db::reconcile_generated(c, &cfg.management_host))
        .context("reconciling generated hostnames")?
    {
        eprintln!(
            "warning: app {:?} gets no generated hostname {:?}: {}",
            skipped.app,
            skipped.hostname,
            match &skipped.reason {
                db::ConflictReason::Management => "it is the management hostname".to_string(),
                db::ConflictReason::Owned(o) => format!("it is already routed to app {o:?}"),
                db::ConflictReason::LimitReached =>
                    format!("the app already has {} hostnames", db::MAX_APP_HOSTNAMES),
                db::ConflictReason::Invalid(m) => m.clone(),
            }
        );
    }
    // A management-hostname collision in stored data is a configuration error, not something to route around.
    let apps = db.with(|c| db::list_apps(c))?;
    if let Some((a, h)) = apps.iter().find_map(|a| {
        a.hostnames
            .iter()
            .find(|h| h.hostname == cfg.management_host)
            .map(|h| (a, h))
    }) {
        bail!(
            "app {:?} routes the management hostname {:?}; remove that hostname from the app or change the management hostname",
            a.id,
            h.hostname
        );
    }
    // D84: an app is never silently moved to another runtime. An image that no longer bundles
    // a version some app is pinned to refuses to start, so nothing runs that app's data with
    // a different PocketBase; start the image that bundles it.
    let unbundled: Vec<String> = apps
        .iter()
        .filter(|a| !crate::runtime::is_supported(&a.pocketbase))
        .map(|a| format!("{} (PocketBase {})", a.id, a.pocketbase))
        .collect();
    ensure!(
        unbundled.is_empty(),
        "this image does not bundle the PocketBase runtime these apps are pinned to: {}; \
         start an image that bundles it (supported here: {}). Nothing was changed.",
        unbundled.join(", "),
        crate::runtime::supported().join(", ")
    );
    let host = db.with(|c| db::host_settings(c))?;
    // D49 layout: before any worker can start (none runs yet: this gateway just started and
    // holds the singleton lock; workers of a previous gateway died with it, PDEATHSIG).
    if isolation.identities {
        crate::isolation::secure_data_root(&data, &paths.apps)
            .context("securing the data directory for per-app identities")?;
        for app in &apps {
            let Some(uid) = app.uid else { continue };
            if app.lifecycle == "deleting" {
                continue;
            }
            let dir = paths.apps.join(&app.id);
            if std::fs::symlink_metadata(&dir).is_err() {
                continue;
            }
            crate::isolation::prepare_app_tree(&dir, uid)
                .with_context(|| format!("preparing app {} for its identity {uid}", app.id))?;
        }
    }
    let apps_root = paths.apps.clone();
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(2))
        .pool_max_idle_per_host(0)
        .retry(reqwest::retry::never())
        .build()?;
    let notify_transport: Arc<dyn crate::notify::Transport> =
        Arc::new(crate::notify::RealTransport::new()?);
    let unknown_hosts = crate::platform::UnknownHosts::new(&host, &cfg.management_host);
    // D95: the trusted extensions. Nothing here can stop the platform from starting: an extension that
    // cannot be isolated on this host answers every call with `extension_unavailable` instead.
    let logs = Arc::new(crate::logs::LogStore::new(
        apps_root,
        host.log_max_bytes,
        host.log_max_age_days,
    ));
    let (extensions, extension_channel) = crate::extensions::Extensions::new(
        db.clone(),
        data.clone(),
        paths.extensions.clone(),
        paths.launcher.clone(),
        isolation.clone(),
        cfg.extension_timeout,
        logs.clone(),
    );
    for extension in crate::extensions::CATALOGUE {
        match extensions.runner.check(extension) {
            Ok(_) => eprintln!(
                "extensions: {} {} available",
                extension.id, extension.version
            ),
            Err(why) => eprintln!("extensions: {} unavailable: {why}", extension.id),
        }
    }
    let p = Arc::new(Platform {
        extensions: extensions.clone(),
        isolation,
        openapi: docs::render(docs::OPENAPI_JSON, cfg.cookie_secure),
        skill: docs::render(docs::SKILL_MD, cfg.cookie_secure),
        handoff: crate::admin_handoff::Handoff::default(),
        cfg,
        db,
        crypto,
        paths,
        routes: RwLock::new(Arc::new(HashMap::new())),
        runtimes: std::sync::Mutex::new(HashMap::new()),
        reload_lock: Mutex::new(()),
        create_lock: Mutex::new(()),
        provisioner,
        client,
        stopping: AtomicBool::new(false),
        bootstrapped,
        capacity: Arc::new(Capacity {
            active: AtomicUsize::new(0),
            max: AtomicUsize::new(crate::platform::capacity_limit(host.max_active_workers)),
        }),
        requests: Arc::new(Semaphore::new(128)),
        streams: Arc::new(Semaphore::new(crate::platform::stream_budget(
            crate::platform::raise_nofile(),
        ))),
        upload_slots: Arc::new(Semaphore::new(4)),
        reserved_space: Default::default(),
        storage_floor: std::sync::atomic::AtomicU64::new(host.storage_floor_bytes),
        request_body_max: std::sync::atomic::AtomicU64::new(host.request_body_max_bytes),
        scheduled_sleep: AtomicBool::new(host.scheduled_jobs_may_sleep),
        unknown_hosts: RwLock::new(Arc::new(unknown_hosts)),
        logs,
        below_floor: AtomicBool::new(false),
        notify: crate::notify::NotifyHandle::new(notify_transport),
        backups: crate::backup::Backups::new(&data),
        // D35/D66: read once at startup: the resolvers DNS may use, and this container's
        // own addresses (never a LAN destination: the platform listens on them).
        net: Arc::new(crate::egress::Net {
            resolvers: crate::egress::system_resolvers(),
            local: crate::egress::local_addresses(),
        }),
        _lock: lock,
    });
    extensions.serve(extension_channel);
    p.startup_recovery().await?;
    p.reload_routes()
        .await
        .map_err(|e| anyhow::anyhow!("{}", e.message))?;
    // D36: discovered schedules survive restarts, so a dormant known-scheduled
    // app is kept awake (host setting off, the default) or woken in its
    // window (host setting on) as before.
    for (id, d) in p.db.run(|c| crate::db::all_cron(c)).await? {
        if let Some(rt) = p.existing_runtime(&id) {
            rt.cron.lock().expect("cron").discovery = Some(d);
        }
    }
    Ok(p)
}

pub fn production_provisioner() -> Arc<dyn Provision> {
    Arc::new(Sandboxed)
}

pub fn management_router(p: &Arc<Platform>) -> (Router, Vec<api::RouteInfo>) {
    api::router(p.clone())
}

pub fn expand_path(p: &str) -> PathBuf {
    PathBuf::from(p)
}
