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
        // Set below the canonical data directory by `build`.
        runtimes: data.join(crate::runtime::CACHE_DIR),
        runtime_urls: crate::runtime::sources(),
        launcher: bin.join(naming::LAUNCHER_NAME),
        provision_hooks: libexec.join("provision/pb_hooks"),
        provision_migrations: libexec.join("provision/empty_migrations"),
        cron_hooks: libexec.join("cron"),
    };
    ensure!(
        paths.launcher.is_file(),
        "launcher not found at {}",
        paths.launcher.display()
    );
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
    paths.runtimes = data
        .join(crate::runtime::CACHE_DIR)
        .join(crate::runtime::arch());
    let lock = take_lock(&data)?;
    ensure!(
        !data.join("gateway.json").exists(),
        "gateway.json found in the data dir: the JSON fixture configuration is gone; the platform DB is the only configuration"
    );
    // D12: reject a bad or missing key before changing permissions, migrating
    // the database or assigning app identities. Reuse the verified key.
    let db_path = data.join(naming::PLATFORM_DB_FILE);
    let key_file = data.join(naming::ENCRYPTION_KEY_FILE);
    let verified = if let Some(check) = db::startup_check(&db_path)? {
        let (key, source) = crypto::load_or_create_key(cfg.encryption_key, &key_file, true)?;
        let crypto = Crypto::new(&key);
        ensure!(
            crypto.verify_check_value(&check),
            "{} does not match this platform DB (wrong key), which holds encrypted values; \
             refusing to start. Restore the key that encrypted this data or start the image \
             that produced it. Setting a different key is not a rotation and nothing was \
             changed; see docs/keys.md.",
            source.describe(&key_file)
        );
        Some(crypto)
    } else {
        None
    };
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
    let mut conn = db::open(&db_path).context("opening the platform DB")?;
    // D49 upgrade: every app gets its persistent identity (idempotent; creation order).
    for (id, uid) in db::assign_missing_uids(&mut conn).context("assigning app identities")? {
        eprintln!("isolation: app {id} assigned identity {uid}");
    }
    let db = Db::new(conn);

    let crypto = match verified {
        Some(crypto) => crypto,
        None => {
            ensure!(
                !db.with(|c| db::secrets_exist(c))?,
                "the platform DB holds encrypted values but no key check value"
            );
            let (key, _) = crypto::load_or_create_key(cfg.encryption_key, &key_file, false)?;
            let crypto = Crypto::new(&key);
            db.with(|c| db::meta_set(c, "key_check", &crypto.check_value()))?;
            crypto
        }
    };
    let crypto = Arc::new(crypto);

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
            db::ManagementKeyOutcome::Adopted { id } => {
                eprintln!("management key now manages existing host key {id}")
            }
            db::ManagementKeyOutcome::Unchanged { id } => {
                eprintln!("management key matches host key {id}")
            }
            db::ManagementKeyOutcome::Collision { id, name } => bail!(
                "{} is already the token of existing key {id} ({name:?}); set a different \
                 value or revoke that key first. Nothing was changed.",
                crate::config::var_name("MANAGEMENT_KEY")
            ),
        }
    }

    // Unset: stop owning the row. It stays a normal host key (revocable, not marked
    // supplied) so removing the variable never silently revokes access (D45).
    if cfg.management_key.is_none() && db.with(|c| db::release_management_key(c))? {
        eprintln!(
            "{} is not set: the previously configured management key row is now an \
             ordinary host key",
            crate::config::var_name("MANAGEMENT_KEY")
        )
    }

    // Any key row (live or an audit stub), or a key registered once under the retired variable,
    // makes the API authenticatable; without one the management API answers 503
    // not_bootstrapped to anonymous callers (D3).
    let bootstrapped = db.with(|c| db::bootstrap_done(c))? || db.with(|c| db::any_key(c))?;
    if cfg.retired_key_name {
        // D122: with a key registered the old variable was already ignored, so an existing
        // install keeps starting. A new one would come up with no way in: refuse instead.
        ensure!(
            bootstrapped,
            "{old} was replaced by {new}: rename the variable, keep its value, and start again",
            old = crate::config::RETIRED_KEY_VAR,
            new = crate::config::var_name("MANAGEMENT_KEY")
        );
        eprintln!(
            "warning: {} is ignored; keys registered with it keep working. Remove it from the \
             environment, or rename it to {} to keep managing that key from there.",
            crate::config::RETIRED_KEY_VAR,
            crate::config::var_name("MANAGEMENT_KEY")
        );
    }

    // D51: bring every app's generated hostname up to date with the app base and the
    // management host, and copy any primary that is missing from the routing table. A
    // derived name another app already owns is skipped (first saved wins), never taken.
    for skipped in db
        .with(|c| db::reconcile_generated(c, &cfg.management_host, cfg.base_domain.as_deref()))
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
    let host = db.with(|c| db::host_settings(c))?;
    // D49 layout: before any worker can start (none runs yet: this gateway just started and
    // holds the singleton lock; workers of a previous gateway died with it, PDEATHSIG).
    let mut unprepared = std::collections::HashSet::new();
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
            // D130: one app's files must not keep every other app down, as long as its
            // directory is closed to the others. Its own starts are refused until this works.
            if let Err(e) = crate::isolation::prepare_app_tree(&dir, uid) {
                if !crate::isolation::closed_to_others(&dir) {
                    return Err(e).with_context(|| {
                        format!(
                            "preparing app {} for its identity {uid}: its directory is open to other apps",
                            app.id
                        )
                    });
                }
                eprintln!(
                    "app {}: its files could not be prepared for identity {uid}; it stays offline and the next start tries again: {e}",
                    app.id
                );
                unprepared.insert(app.id.clone());
            }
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
    let unknown_hosts = crate::platform::UnknownHosts::new(&host, &cfg.management_host);
    let logs = Arc::new(crate::logs::LogStore::new(
        apps_root,
        host.log_max_bytes,
        host.log_max_age_days,
    ));
    let hostlog = Arc::new(
        crate::hostlog::HostLog::new(
            &data.join("host-log"),
            host.log_max_bytes,
            host.log_max_age_days,
        )
        .context("creating the host log directory")?,
    );
    let mail = crate::mail::Mail::new(db.clone(), crypto.clone(), logs.clone());
    let notify_transport: Arc<dyn crate::notify::Transport> =
        Arc::new(crate::notify::RealTransport::new(mail.clone())?);
    if db
        .with(|c| crate::notify::load_config(c, &crypto))
        .is_ok_and(|n| n.retired.contains(&crate::notify::Retired::Smtp))
    {
        eprintln!(
            "notifications: email alerts are OFF: this version sends them through host mail. Set up host mail, then enter the recipients under Notifications"
        );
    }
    let nofile = crate::platform::raise_nofile();
    let p = Arc::new(Platform {
        isolation,
        openapi: docs::render(docs::OPENAPI_JSON, cfg.cookie_secure),
        skill: docs::guide(docs::SKILL_MD, cfg.cookie_secure, &management_url(&cfg)),
        skill_reference: docs::guide(
            docs::SKILL_REFERENCE_MD,
            cfg.cookie_secure,
            &management_url(&cfg),
        ),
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
        bootstrapped: AtomicBool::new(bootstrapped),
        capacity: Arc::new(Capacity {
            active: AtomicUsize::new(0),
            max: AtomicUsize::new(crate::platform::capacity_limit(host.max_active_workers)),
        }),
        requests: Arc::new(Semaphore::new(crate::platform::request_budget(nofile))),
        streams: Arc::new(Semaphore::new(crate::platform::stream_budget(nofile))),
        upload_slots: Arc::new(Semaphore::new(4)),
        reserved_space: Default::default(),
        storage_floor: std::sync::atomic::AtomicU64::new(host.storage_floor_bytes),
        request_body_max: std::sync::atomic::AtomicU64::new(host.request_body_max_bytes),
        scheduled_sleep: AtomicBool::new(host.scheduled_jobs_may_sleep),
        timezone: RwLock::new(host.timezone.as_deref().and_then(crate::backup::zone)),
        unknown_hosts: RwLock::new(Arc::new(unknown_hosts)),
        logs,
        hostlog,
        below_floor: AtomicBool::new(false),
        notify: crate::notify::NotifyHandle::new(notify_transport),
        mail,
        backups: crate::backup::Backups::new(&data),
        unprepared: std::sync::Mutex::new(unprepared),
        // D35/D66: read once at startup: the resolvers DNS may use, and this container's
        // own addresses (never a LAN destination: the platform listens on them).
        net: Arc::new(crate::egress::Net {
            resolvers: crate::egress::system_resolvers(),
            local: crate::egress::local_addresses(),
        }),
        _lock: lock,
    });
    p.mail.start();
    p.startup_recovery().await?;
    p.reload_routes()
        .await
        .map_err(|e| anyhow::anyhow!("{}", e.message))?;
    // Seed the display without delaying the first enforcement scan.
    for (id, storage) in p.db.run(|c| db::storage_samples(c)).await? {
        if let Some(rt) = p.existing_runtime(&id) {
            rt.sample
                .lock()
                .expect("sample")
                .observe_storage(std::time::Instant::now(), storage);
        }
    }
    // D36: discovered schedules survive restarts, so a dormant known-scheduled
    // app is kept awake (host setting off, the default) or woken in its
    // window (host setting on) as before.
    for (id, d) in p.db.run(|c| crate::db::all_cron(c)).await? {
        if let Some(rt) = p.existing_runtime(&id) {
            // D141: also for schedules an older gateway stored as plannable.
            let d = p.pin_cron_timezone(&id, &rt, d).await;
            rt.cron.lock().expect("cron").discovery = Some(d);
        }
    }
    // D137: fetch what deployed apps need and the cache lacks, without delaying startup.
    p.reconcile_runtimes().await;
    Ok(p)
}

/// D139: a new install without a management key gets a generated one. Returns the token of
/// the key registered now, to be shown once; `None` when a key was ever registered.
pub fn first_run_key(p: &Platform) -> Result<Option<String>> {
    if p.bootstrapped.load(std::sync::atomic::Ordering::Acquire) {
        return Ok(None);
    }
    let token = keys::new_token();
    let new =
        p.db.with(|c| db::register_first_run_key(c, &keys::hash(&token), &keys::new_key_id()))?;
    p.bootstrapped
        .store(true, std::sync::atomic::Ordering::Release);
    Ok(new.then_some(token))
}

/// D139: what a first start prints. The key goes to the container log and nowhere else.
pub fn first_run_banner(cfg: &Config, token: &str) -> String {
    format!(
        "\n  Welcome to {product}. Your pockets are empty, but not for long.\n\n    \
         Open:    {url}\n    Sign in: {token}\n\n  \
         This key is shown once. Keep it somewhere safer than your pocket.\n",
        product = naming::PRODUCT_NAME,
        url = open_at(cfg),
    )
}

/// Where the operator opens the dashboard, as far as the gateway can know: an HTTPS proxy
/// answers on the standard port, a plain-HTTP trial on the listener's own.
fn management_url(cfg: &Config) -> String {
    if cfg.cookie_secure {
        return format!("https://{}/", cfg.management_host);
    }
    let port = cfg.management_listen.unwrap_or(cfg.listen).port();
    format!("http://{}:{port}/", cfg.management_host)
}

/// What a start may tell the operator to open. With nothing configured it is the local
/// default; a configured name's public scheme and port belong to the proxy in front, except
/// that `COOKIE_SECURE` says it is HTTPS.
fn open_at(cfg: &Config) -> String {
    if cfg.management_host_defaulted {
        let port = cfg.management_listen.unwrap_or(cfg.listen).port();
        format!("http://{}:{port}/", cfg.management_host)
    } else if cfg.cookie_secure {
        format!("https://{}/", cfg.management_host)
    } else {
        format!(
            "{} (scheme and port as your proxy or published port serve it)",
            cfg.management_host
        )
    }
}

/// D152: printed at every start.
pub fn address_notice(p: &Platform) -> String {
    let cfg = &p.cfg;
    let url = open_at(cfg);
    if !cfg.management_host_defaulted {
        return format!("Management address: {url}");
    }
    let policy = p.unknown_hosts.read().expect("unknown hosts").clone();
    let lan = match &policy.lan_base {
        Some(base) => {
            let ip = base.trim_end_matches(".sslip.io").replace('-', ".");
            format!(" Last used from the LAN at {ip} (same published port).")
        }
        None if policy.automatic => {
            " From another device on your LAN, open the server's IP address at the published port."
                .into()
        }
        None => String::new(),
    };
    let var = crate::config::var_name("BASE_DOMAIN");
    let secure = crate::config::var_name("COOKIE_SECURE");
    format!(
        "Management address: {url} on this machine (use your published port if it differs).{lan}\n\
         warning: {var} is not set. For permanent hosting, set {var} (for example apps.example.com) \
         and {secure}=true in your Compose environment, and point the wildcard *.apps.example.com at \
         an HTTPS reverse proxy."
    )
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
