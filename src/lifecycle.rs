//! Worker lifecycle (ported from the PB2 spike): per-app lock, start dedup, readiness,
//! generations, leases, SSE-aware idle stop, capacity, always-on reconcile; plus the
//! Phase 1 app operations that touch the filesystem: provisioning (D6) and deletion (D16).

use crate::{db, error::ApiError, platform::*};
use anyhow::{Context, Result, ensure};
use axum::http::StatusCode;
use futures_util::future::BoxFuture;
use serde_json::json;
use std::{
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};
use tokio::{
    io::AsyncReadExt,
    process::Command,
    sync::OwnedSemaphorePermit,
    time::{sleep, timeout},
};

/// D13: readiness deadline per start attempt.
pub const START_TIMEOUT: Duration = Duration::from_secs(20);
const TAIL_BYTES: usize = 8192;
const RESTART_BACKOFF: Duration = Duration::from_secs(5);

pub struct Lease {
    pub route: Arc<AppRoute>,
    pub generation: usize,
    pub _app_request: OwnedSemaphorePermit,
    pub _global_request: OwnedSemaphorePermit,
}
impl Drop for Lease {
    fn drop(&mut self) {
        let rt = &self.route.runtime;
        *rt.last.lock().expect("last activity") = Instant::now();
        rt.inflight.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Redact PocketBase installer tokens before any worker output is logged (D6 defence in depth).
pub fn redact(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("pbinstall/") {
        let (head, tail) = rest.split_at(i + "pbinstall/".len());
        out.push_str(head);
        out.push_str("[redacted]");
        let end = tail
            .find(|c: char| !(c.is_ascii_alphanumeric() || "-_.".contains(c)))
            .unwrap_or(tail.len());
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

/// Keep the last few KiB of a worker stream (bounded; Phase 3 replaces this with real logs).
fn tail_reader<R: tokio::io::AsyncRead + Send + Unpin + 'static>(
    mut stream: R,
    tail: Arc<std::sync::Mutex<Vec<u8>>>,
) {
    tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        while let Ok(n) = stream.read(&mut buf).await {
            if n == 0 {
                break;
            }
            let mut t = tail.lock().expect("tail");
            t.extend_from_slice(&buf[..n]);
            let excess = t.len().saturating_sub(TAIL_BYTES);
            t.drain(..excess);
        }
    });
}

pub struct Deleted {
    pub keys_removed: usize,
    pub worker_stopped: bool,
}

impl Platform {
    // ------------------------------------------------------------ workers

    fn release_dir(&self, route: &AppRoute) -> Result<PathBuf> {
        let version = route
            .active_version
            .as_deref()
            .context("no active release")?;
        ensure!(
            crate::validate::release_version(version).is_ok(),
            "unsafe release version"
        );
        let dir = checked_dir(&self.app_dir(&route.id).join("releases").join(version))?;
        for sub in ["pb_hooks", "pb_migrations", "pb_public"] {
            checked_dir(&dir.join(sub))?;
        }
        Ok(dir)
    }

    pub async fn start_worker(&self, route: &AppRoute, slot: &mut Option<Worker>) -> Result<()> {
        let rt = &route.runtime;
        ensure!(!self.stopping.load(Ordering::Acquire), "gateway stopping");
        let capacity = self
            .capacity
            .try_acquire()
            .context("active worker cap reached")?;
        rt.state.store(RT_STARTING, Ordering::Release);
        let attempt = async {
            let app_dir = checked_dir(&self.app_dir(&route.id))?;
            let release = self.release_dir(route)?;
            // The port is platform-assigned; refuse one that something else already holds.
            drop(
                std::net::TcpListener::bind(("127.0.0.1", rt.port))
                    .context("worker port in use")?,
            );
            self.spawn_and_wait(route, &app_dir, &release, capacity)
                .await
        };
        match attempt.await {
            Ok(worker) => {
                *slot = Some(worker);
                rt.state.store(RT_RUNNING, Ordering::Release);
                let id = route.id.clone();
                let _ = self.db.run(move |c| db::set_health(c, &id, "ok")).await;
                Ok(())
            }
            Err(e) => {
                rt.state.store(RT_STOPPED, Ordering::Release);
                eprintln!("app {}: start failed: {e:#}", route.id);
                let id = route.id.clone();
                let _ = self
                    .db
                    .run(move |c| db::set_health(c, &id, "start_failed"))
                    .await;
                Err(e)
            }
        }
    }

    async fn spawn_and_wait(
        &self,
        route: &AppRoute,
        app_dir: &Path,
        release: &Path,
        capacity: CapacityGuard,
    ) -> Result<Worker> {
        let rt = &route.runtime;
        let mut child = Command::new(&self.paths.launcher)
            .arg("serve")
            .arg(&self.paths.pocketbase)
            .arg(release)
            .arg(app_dir.join("pb_data"))
            .arg(app_dir.join("tmp"))
            .arg(rt.port.to_string())
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let tail = Arc::new(std::sync::Mutex::new(Vec::new()));
        if let Some(out) = child.stdout.take() {
            tail_reader(out, tail.clone());
        }
        if let Some(err) = child.stderr.take() {
            tail_reader(err, tail.clone());
        }
        let start = Instant::now();
        let url = format!("http://127.0.0.1:{}/api/health", rt.port);
        let fail = |what: &str, tail: &std::sync::Mutex<Vec<u8>>| {
            let text = redact(&String::from_utf8_lossy(&tail.lock().expect("tail")));
            eprintln!(
                "app {}: {what}; last worker output: {}",
                route.id,
                text.trim()
            );
            anyhow::anyhow!("{what}")
        };
        while start.elapsed() < START_TIMEOUT {
            if child.try_wait()?.is_some() {
                return Err(fail("PocketBase exited before readiness", &tail));
            }
            if let Ok(Ok(r)) =
                timeout(Duration::from_millis(300), self.client.get(&url).send()).await
                && r.status().is_success()
                && child.try_wait()?.is_none()
            {
                let generation = rt.generation.fetch_add(1, Ordering::Relaxed) + 1;
                return Ok(Worker {
                    generation,
                    child,
                    tail,
                    _capacity: capacity,
                });
            }
            sleep(Duration::from_millis(10)).await;
        }
        let _ = child.kill().await;
        let _ = child.wait().await;
        Err(fail("PocketBase readiness timeout", &tail))
    }

    pub async fn stop_worker(&self, rt: &AppRuntime, mut worker: Worker) {
        rt.state.store(RT_STOPPING, Ordering::Release);
        if let Some(pid) = worker.child.id() {
            // The child is owned and not yet reaped, so the PID cannot have been reused.
            unsafe { libc::kill(pid as i32, libc::SIGTERM) };
        }
        if timeout(Duration::from_secs(3), worker.child.wait())
            .await
            .is_err()
        {
            let _ = worker.child.kill().await;
            let _ = worker.child.wait().await;
        }
        rt.state.store(RT_STOPPED, Ordering::Release);
    }

    pub async fn ensure_worker(&self, route: &AppRoute, slot: &mut Option<Worker>) -> Result<()> {
        ensure!(
            self.route_snapshot()
                .get(&route.hostname)
                .is_some_and(|current| {
                    Arc::ptr_eq(&current.runtime, &route.runtime)
                        && current.lifecycle == "deployed"
                        && current.mode != Mode::Disabled
                        && current.active_version == route.active_version
                }),
            "app route is no longer active"
        );
        if let Some(w) = slot.as_mut() {
            if w.child.try_wait()?.is_none() {
                return Ok(());
            }
            *slot = None;
            route.runtime.state.store(RT_STOPPED, Ordering::Release);
        }
        self.start_worker(route, slot).await
    }

    pub async fn acquire(
        self: Arc<Self>,
        route: Arc<AppRoute>,
        global: OwnedSemaphorePermit,
        local: OwnedSemaphorePermit,
    ) -> Result<Lease> {
        let rt = route.runtime.clone();
        let mut slot = rt.worker.lock().await;
        self.ensure_worker(&route, &mut slot).await?;
        let generation = slot.as_ref().context("worker unavailable")?.generation;
        rt.inflight.fetch_add(1, Ordering::AcqRel);
        drop(slot);
        Ok(Lease {
            route,
            generation,
            _app_request: local,
            _global_request: global,
        })
    }

    /// After a bodyless GET/HEAD failed to connect: wait for the exact generation to be
    /// reaped, then start a fresh worker. Never kills a healthy or newer generation.
    pub async fn recover_connect(&self, lease: &Lease) -> Result<()> {
        let rt = &lease.route.runtime;
        let mut slot = rt.worker.lock().await;
        if let Some(w) = slot.as_mut()
            && w.generation == lease.generation
        {
            let status = timeout(Duration::from_millis(750), w.child.wait())
                .await
                .context("worker has not exited")??;
            eprintln!("app {}: worker exited during connect: {status}", rt.id);
            *slot = None;
            rt.state.store(RT_STOPPED, Ordering::Release);
        }
        self.ensure_worker(&lease.route, &mut slot).await
    }

    /// Always-on starts, idle stops and cleanup of dead or no-longer-routable workers.
    pub async fn reconcile_once(&self) {
        let routes = self.route_snapshot();
        for route in routes.values() {
            let rt = &route.runtime;
            let Ok(mut slot) = rt.worker.try_lock() else {
                continue;
            };
            if let Some(w) = slot.as_mut() {
                match w.child.try_wait() {
                    Ok(Some(_)) => {
                        *slot = None;
                        rt.state.store(RT_STOPPED, Ordering::Release);
                    }
                    Ok(None) => {}
                    Err(_) => continue,
                }
            }
            let routable = route.lifecycle == "deployed" && route.mode != Mode::Disabled;
            if !routable {
                if let Some(w) = slot.take() {
                    self.stop_worker(rt, w).await;
                }
                continue;
            }
            if route.mode == Mode::AlwaysOn {
                let backoff = *rt.retry_after.lock().expect("retry");
                if slot.is_none() && backoff.is_none_or(|t| Instant::now() >= t) {
                    match self.ensure_worker(route, &mut slot).await {
                        Ok(()) => *rt.retry_after.lock().expect("retry") = None,
                        // Phase 3 replaces this fixed delay with the cooldown framework.
                        Err(_) => {
                            *rt.retry_after.lock().expect("retry") =
                                Some(Instant::now() + RESTART_BACKOFF)
                        }
                    }
                }
            } else if rt.inflight.load(Ordering::Acquire) == 0
                && rt.last.lock().expect("last activity").elapsed() >= route.idle
                && let Some(w) = slot.take()
            {
                self.stop_worker(rt, w).await;
            }
        }
    }

    pub async fn reconcile_loop(self: Arc<Self>) {
        while !self.stopping.load(Ordering::Acquire) {
            self.reconcile_once().await;
            sleep(Duration::from_millis(200)).await;
        }
    }

    pub async fn shutdown_workers(&self) {
        self.stopping.store(true, Ordering::Release);
        let runtimes: Vec<_> = self
            .runtimes
            .lock()
            .expect("runtimes")
            .values()
            .cloned()
            .collect();
        for rt in runtimes {
            let mut slot = rt.worker.lock().await;
            if let Some(w) = slot.take() {
                self.stop_worker(&rt, w).await;
            }
        }
    }

    // ------------------------------------------------------------ deletion (D16)

    /// Steps 2-5 of D16. Safe to call again after a crash.
    pub async fn finish_deletion(&self, id: &str) -> Result<Deleted, ApiError> {
        let mut remaining: Vec<&str> = Vec::new();
        let mut worker_stopped = false;
        if let Some(rt) = self.existing_runtime(id) {
            let worker = rt.worker.lock().await.take();
            if let Some(w) = worker {
                self.stop_worker(&rt, w).await;
                worker_stopped = true;
            }
            // Stopping the worker ends outstanding connections before the port can be reused.
            if timeout(Duration::from_secs(20), rt.upstream.write())
                .await
                .is_err()
            {
                return Err(self.incomplete(id, vec!["database_rows", "files"]));
            }
        }
        // Make the directory discoverable by recovery before removing the DB row.
        let dir = self.app_dir(id);
        let parent = self.paths.apps.clone();
        let aside = parent.join(format!(".deleted-{id}-{}", time_now_secs()));
        let staged = aside.clone();
        let moved = tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            match std::fs::rename(&dir, &staged) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            std::fs::File::open(parent)?.sync_all()
        })
        .await
        .expect("deletion task");
        if let Err(e) = moved {
            eprintln!("deletion of {id}: filesystem: {e}");
            return Err(self.incomplete(id, vec!["database_rows", "files"]));
        }
        let idc = id.to_string();
        let keys = match self.db.run(move |c| db::delete_app_rows(c, &idc)).await {
            Ok(k) => k,
            Err(e) => {
                eprintln!("deletion of {id}: database: {e}");
                remaining.extend(["database_rows", "files"]);
                return Err(self.incomplete(id, remaining));
            }
        };
        self.runtimes.lock().expect("runtimes").remove(id);
        let _ = self.reload_routes().await;
        if let Err(e) = tokio::fs::remove_dir_all(aside).await
            && e.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("deletion of {id}: filesystem: {e}");
            remaining.push("files");
            return Err(self.incomplete(id, remaining));
        }
        Ok(Deleted {
            keys_removed: keys,
            worker_stopped,
        })
    }

    fn incomplete(&self, id: &str, remaining: Vec<&str>) -> ApiError {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "deletion_incomplete",
            "deletion did not finish; the remaining parts are removed on the next start",
        )
        .details(json!({ "id": id, "remaining": remaining }))
    }

    /// Startup recovery: resume `deleting` rows and sweep `.deleted-*` leftovers (D16).
    pub async fn startup_recovery(&self) -> Result<()> {
        for id in self.db.run(|c| db::deleting_apps(c)).await? {
            eprintln!("resuming deletion of app {id}");
            self.finish_deletion(&id)
                .await
                .map_err(|e| anyhow::anyhow!("resuming deletion of {id}: {}", e.message))?;
        }
        for entry in std::fs::read_dir(&self.paths.apps)? {
            let entry = entry?;
            if entry.file_name().to_string_lossy().starts_with(".deleted-") {
                eprintln!("removing leftover {}", entry.file_name().to_string_lossy());
                std::fs::remove_dir_all(entry.path())?;
            }
        }
        Ok(())
    }

    // ------------------------------------------------------------ creation

    pub fn create_app_dirs(&self, id: &str) -> std::io::Result<()> {
        let root = self.app_dir(id);
        let mut b = std::fs::DirBuilder::new();
        b.mode(0o700);
        b.create(&root)?;
        for sub in ["pb_data", "releases", "logs", "tmp"] {
            b.create(root.join(sub))?;
        }
        Ok(())
    }

    /// Move a directory out of the way and delete it (never leaves a half-removed app dir).
    pub fn discard_app_dir(&self, id: &str) {
        let dir = self.app_dir(id);
        let aside = self
            .paths
            .apps
            .join(format!(".deleted-{id}-{}", time_now_secs()));
        if std::fs::rename(&dir, &aside).is_ok() {
            let _ = std::fs::remove_dir_all(&aside);
        }
    }
}

fn time_now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// ---------------------------------------------------------------- D6 provisioning

/// The production provisioner: sandboxed one-shot `migrate up` + FIFO.
pub struct Sandboxed;

const PROVISION_DEADLINE: Duration = Duration::from_secs(15);

impl Provision for Sandboxed {
    fn provision<'a>(
        &'a self,
        p: &'a Platform,
        req: ProvisionRequest<'a>,
    ) -> BoxFuture<'a, Result<(), ProvisionError>> {
        Box::pin(async move { provision_superuser(p, req).await })
    }
}

fn fifo_open_nonblocking(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::{ffi::OsStrExt, io::FromRawFd};
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(std::io::Error::other)?;
    let fd = unsafe {
        libc::open(
            c.as_ptr(),
            libc::O_WRONLY | libc::O_NONBLOCK | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    if fd < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(unsafe { std::fs::File::from_raw_fd(fd) })
    }
}

async fn provision_superuser(
    p: &Platform,
    req: ProvisionRequest<'_>,
) -> Result<(), ProvisionError> {
    use std::io::Write;
    let fail = |m: &str| ProvisionError::Failed(m.to_string());
    let app_dir = p.app_dir(req.app_id);
    let (data, tmp) = (app_dir.join("pb_data"), app_dir.join("tmp"));
    let fifo = tmp.join("provision.fifo");
    let result_file = tmp.join("provision.result");
    let cleanup = || {
        let _ = std::fs::remove_file(&fifo);
        let _ = std::fs::remove_file(&result_file);
    };
    cleanup();
    {
        use std::os::unix::ffi::OsStrExt;
        let c =
            std::ffi::CString::new(fifo.as_os_str().as_bytes()).map_err(|_| fail("bad path"))?;
        if unsafe { libc::mkfifo(c.as_ptr(), 0o600) } != 0 {
            eprintln!(
                "provisioning {}: mkfifo: {}",
                req.app_id,
                std::io::Error::last_os_error()
            );
            return Err(fail("could not create the provisioning channel"));
        }
    }
    let mut child = match Command::new(&p.paths.launcher)
        .arg("provision")
        .arg(&p.paths.pocketbase)
        .arg(&data)
        .arg(&tmp)
        .arg(&p.paths.provision_hooks)
        .arg(&p.paths.provision_migrations)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            cleanup();
            eprintln!("provisioning {}: spawn launcher: {e}", req.app_id);
            return Err(fail("could not start the provisioning step"));
        }
    };
    let deadline = Instant::now() + PROVISION_DEADLINE;
    // The password travels through the kernel pipe buffer only: not argv, env, file or log.
    let payload =
        serde_json::to_vec(&json!({"email": req.email, "password": req.password})).expect("json");
    let mut writer = None;
    while Instant::now() < deadline {
        match fifo_open_nonblocking(&fifo) {
            Ok(f) => {
                writer = Some(f);
                break;
            }
            Err(e) if e.raw_os_error() == Some(libc::ENXIO) => {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    break;
                }
                sleep(Duration::from_millis(20)).await;
            }
            Err(e) => {
                eprintln!("provisioning {}: open fifo: {e}", req.app_id);
                break;
            }
        }
    }
    let mut written = false;
    if let Some(mut w) = writer {
        written = w.write_all(&payload).is_ok();
        drop(w);
    }
    let status = if written {
        match timeout(
            deadline.saturating_duration_since(Instant::now()),
            child.wait(),
        )
        .await
        {
            Ok(Ok(s)) => Some(s),
            _ => None,
        }
    } else {
        let _ = child.kill().await;
        let _ = child.wait().await;
        None
    };
    if status.is_none() {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
    let result = std::fs::read(&result_file)
        .ok()
        .and_then(|b| (b.len() <= 4096).then_some(b))
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
    cleanup();
    match (status, result) {
        (Some(s), Some(r)) if s.success() && r["ok"] == true && r["count"] == 1 => Ok(()),
        (_, Some(r)) if r["ok"] == false => {
            let mut message = r["message"]
                .as_str()
                .unwrap_or("superuser rejected")
                .to_string();
            if message.contains(req.password) || message.len() > 512 {
                message = "superuser rejected".into();
            }
            Err(ProvisionError::Rejected(message))
        }
        (s, _) => {
            eprintln!(
                "provisioning {}: launcher status {:?}",
                req.app_id,
                s.map(|s| s.to_string())
            );
            Err(fail("the provisioning step did not complete"))
        }
    }
}
