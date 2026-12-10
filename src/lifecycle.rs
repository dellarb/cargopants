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
const HEAD_BYTES: usize = 1024;
const REPORT_TAIL_BYTES: usize = 768;
const RESTART_BACKOFF: Duration = Duration::from_secs(5);

pub struct Lease {
    pub route: Arc<AppRoute>,
    pub generation: usize,
    streaming: bool,
    pub _app_request: OwnedSemaphorePermit,
    pub _global_request: OwnedSemaphorePermit,
}
impl Lease {
    pub fn mark_streaming(&mut self) {
        if !self.streaming {
            self.streaming = true;
            self.route
                .runtime
                .ordinary_inflight
                .fetch_sub(1, Ordering::AcqRel);
        }
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        let rt = &self.route.runtime;
        *rt.last.lock().expect("last activity") = Instant::now();
        if !self.streaming {
            rt.ordinary_inflight.fetch_sub(1, Ordering::AcqRel);
        }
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

/// Bounded capture of a worker's stdout/stderr: the first and the last few KiB
/// (Phase 3 replaces this with real logs).
#[derive(Default)]
pub struct Output {
    head: Vec<u8>,
    tail: Vec<u8>,
    total: usize,
}
impl Output {
    fn push(&mut self, bytes: &[u8]) {
        self.total += bytes.len();
        let room = HEAD_BYTES.saturating_sub(self.head.len());
        self.head.extend_from_slice(&bytes[..room.min(bytes.len())]);
        self.tail.extend_from_slice(bytes);
        let excess = self.tail.len().saturating_sub(TAIL_BYTES);
        self.tail.drain(..excess);
    }
    /// A short, redacted excerpt for error reports: installer tokens and this app's
    /// secret values are removed (I5), including fragments of a secret cut by the
    /// excerpt's boundaries.
    pub fn summary(&self, secrets: &[String]) -> String {
        let secrets: Vec<&[u8]> = secrets
            .iter()
            .map(|s| s.as_bytes())
            .filter(|s| !s.is_empty())
            .collect();
        let text = if self.total <= HEAD_BYTES {
            scrub(&self.head, &secrets, false, false)
        } else {
            let tail = &self.tail[self.tail.len().saturating_sub(REPORT_TAIL_BYTES)..];
            format!(
                "{} … {}",
                scrub(&self.head, &secrets, false, true),
                scrub(tail, &secrets, true, false)
            )
        };
        redact(&text)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// Replace every secret, then drop a leading suffix (`cut_start`) or a trailing prefix
/// (`cut_end`) of any secret, where the excerpt was cut out of a longer stream.
fn scrub(bytes: &[u8], secrets: &[&[u8]], cut_start: bool, cut_end: bool) -> String {
    let mut hidden = vec![false; bytes.len()];
    for s in secrets {
        for (i, window) in bytes.windows(s.len()).enumerate() {
            if window == *s {
                hidden[i..i + s.len()].fill(true);
            }
        }
        let max = s.len().min(bytes.len());
        if cut_end && let Some(k) = (1..=max).rev().find(|&k| bytes.ends_with(&s[..k])) {
            hidden[bytes.len() - k..].fill(true);
        }
        if cut_start
            && let Some(k) = (1..=max)
                .rev()
                .find(|&k| bytes.starts_with(&s[s.len() - k..]))
        {
            hidden[..k].fill(true);
        }
    }
    let mut redacted = Vec::with_capacity(bytes.len());
    let mut in_secret = false;
    for (byte, hidden) in bytes.iter().zip(hidden) {
        if !hidden {
            redacted.push(*byte);
        } else if !in_secret {
            redacted.extend_from_slice(b"[secret]");
        }
        in_secret = hidden;
    }
    String::from_utf8_lossy(&redacted).into_owned()
}

fn output_reader<R: tokio::io::AsyncRead + Send + Unpin + 'static>(
    mut stream: R,
    output: Arc<std::sync::Mutex<Output>>,
) {
    tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        while let Ok(n) = stream.read(&mut buf).await {
            if n == 0 {
                break;
            }
            output.lock().expect("output").push(&buf[..n]);
        }
    });
}

/// One failed start attempt (D14 `errors[]`).
#[derive(Debug, Clone)]
pub struct StartError {
    pub version: String,
    /// `start` (refused or exited) or `readiness` (no health answer in time).
    pub stage: &'static str,
    pub message: String,
    /// The process ran, so migrations may have been applied.
    pub spawned: bool,
}

pub struct Deleted {
    pub keys_removed: usize,
    pub worker_stopped: bool,
}

impl Platform {
    // ------------------------------------------------------------ workers

    /// The immutable directory of one release, checked to be a real directory tree.
    pub fn release_path(&self, id: &str, version: &str) -> Result<PathBuf> {
        ensure!(
            crate::validate::release_version(version).is_ok(),
            "unsafe release version"
        );
        let dir = checked_dir(&self.app_dir(id).join("releases").join(version))?;
        for sub in crate::release::NATIVE_DIRS {
            checked_dir(&dir.join(sub))?;
        }
        Ok(dir)
    }

    /// I8: the ordinary variables of one app (secrets decrypted), and the secret values
    /// so worker output can be redacted before it is reported.
    pub async fn worker_env(&self, id: &str) -> Result<(Vec<(String, String)>, Vec<String>)> {
        let idc = id.to_string();
        let rows = self.db.run(move |c| db::list_variables(c, &idc)).await?;
        let mut env = Vec::new();
        let mut secrets = Vec::new();
        for r in rows {
            if crate::validate::is_reserved_prefix(&r.name) {
                continue;
            }
            let value = match (&r.value, &r.sealed) {
                (Some(v), _) if !r.secret => v.clone(),
                (_, Some(sealed)) if r.secret => {
                    let plain = self
                        .crypto
                        .open(sealed, &crate::crypto::aad(id, &r.name))
                        .context("a secret variable could not be decrypted")?;
                    let v = String::from_utf8(plain).context("secret is not UTF-8")?;
                    secrets.push(v.clone());
                    v
                }
                _ => anyhow::bail!("variable {} is malformed", r.name),
            };
            env.push((r.name, value));
        }
        Ok((env, secrets))
    }

    /// Wake path: start the active release for a routed request or the always-on reconciler.
    pub async fn start_worker(&self, route: &AppRoute, slot: &mut Option<Worker>) -> Result<()> {
        let rt = &route.runtime;
        ensure!(!self.stopping.load(Ordering::Acquire), "gateway stopping");
        let version = route.active_version.clone().context("no active release")?;
        let capacity = self
            .capacity
            .try_acquire()
            .context("active worker cap reached")?;
        let id = route.id.clone();
        match self.launch(rt, &route.id, &version, capacity).await {
            Ok(worker) => {
                *slot = Some(worker);
                let _ = self.db.run(move |c| db::set_health(c, &id, "ok")).await;
                Ok(())
            }
            Err((e, _)) => {
                let _ = self
                    .db
                    .run(move |c| db::set_health(c, &id, "start_failed"))
                    .await;
                Err(anyhow::anyhow!("{}", e.message))
            }
        }
    }

    /// Start `version` of an app under the launcher and wait for readiness (D13: ≤ 20 s).
    /// The capacity slot is handed back on failure so the caller can try another release.
    pub async fn launch(
        &self,
        rt: &AppRuntime,
        id: &str,
        version: &str,
        capacity: CapacityGuard,
    ) -> Result<Worker, (StartError, CapacityGuard)> {
        rt.state.store(RT_STARTING, Ordering::Release);
        let prepared = async {
            ensure!(!self.stopping.load(Ordering::Acquire), "gateway stopping");
            let app_dir = checked_dir(&self.app_dir(id))?;
            let release = self.release_path(id, version)?;
            let tmp = app_dir.join("tmp").join("worker");
            let mut b = std::fs::DirBuilder::new();
            b.mode(0o700).recursive(true);
            b.create(&tmp)?;
            checked_dir(&tmp)?;
            // The port is platform-assigned; refuse one that something else already holds.
            drop(
                std::net::TcpListener::bind(("127.0.0.1", rt.port))
                    .context("worker port in use")?,
            );
            let (env, secrets) = self.worker_env(id).await?;
            Ok::<_, anyhow::Error>((app_dir, release, tmp, env, secrets))
        }
        .await;
        let (app_dir, release, tmp, env, secrets) = match prepared {
            Ok(v) => v,
            Err(e) => {
                rt.state.store(RT_STOPPED, Ordering::Release);
                eprintln!("app {id}: start of {version} refused: {e:#}");
                return Err((
                    StartError {
                        version: version.into(),
                        stage: "start",
                        message: format!("{e:#}"),
                        spawned: false,
                    },
                    capacity,
                ));
            }
        };
        match self
            .spawn_and_wait(rt, id, &app_dir, &release, &tmp, env, &secrets)
            .await
        {
            Ok((child, output)) => {
                let generation = rt.generation.fetch_add(1, Ordering::Relaxed) + 1;
                rt.state.store(RT_RUNNING, Ordering::Release);
                *rt.last.lock().expect("last activity") = Instant::now();
                Ok(Worker {
                    generation,
                    child,
                    tail: output,
                    capacity,
                })
            }
            Err(mut e) => {
                rt.state.store(RT_STOPPED, Ordering::Release);
                e.version = version.into();
                eprintln!("app {id}: start of {version} failed: {}", e.message);
                Err((e, capacity))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn spawn_and_wait(
        &self,
        rt: &AppRuntime,
        id: &str,
        app_dir: &Path,
        release: &Path,
        tmp: &Path,
        env: Vec<(String, String)>,
        secrets: &[String],
    ) -> Result<(tokio::process::Child, Arc<std::sync::Mutex<Output>>), StartError> {
        let failed = |stage: &'static str, message: String, spawned: bool| StartError {
            version: String::new(),
            stage,
            message,
            spawned,
        };
        let mut command = Command::new(&self.paths.launcher);
        let parent = std::process::id() as libc::pid_t;
        // Install this before exec, including the launcher's blocking read of stdin.
        // The parent PID check closes the race where the gateway dies before prctl.
        unsafe {
            command.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::getppid() != parent {
                    return Err(std::io::Error::from_raw_os_error(libc::ESRCH));
                }
                Ok(())
            });
        }
        let mut child = command
            .arg("serve")
            .arg(&self.paths.pocketbase)
            .arg(release)
            .arg(app_dir.join("pb_data"))
            .arg(tmp)
            .arg(rt.port.to_string())
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| {
                eprintln!("app {id}: spawn launcher: {e}");
                failed(
                    "start",
                    "the sandbox launcher could not be started".into(),
                    false,
                )
            })?;
        // I8: variables travel through the launcher's stdin (NUL-separated NAME=VALUE),
        // never argv; the launcher validates the names again and then clears stdin.
        if let Some(mut stdin) = child.stdin.take() {
            let mut block = Vec::new();
            for (k, v) in env {
                block.extend_from_slice(k.as_bytes());
                block.push(b'=');
                block.extend_from_slice(v.as_bytes());
                block.push(0);
            }
            tokio::spawn(async move {
                use tokio::io::AsyncWriteExt;
                let _ = stdin.write_all(&block).await;
            });
        }
        let output = Arc::new(std::sync::Mutex::new(Output::default()));
        let errors = Arc::new(std::sync::Mutex::new(Output::default()));
        if let Some(out) = child.stdout.take() {
            output_reader(out, output.clone());
        }
        if let Some(err) = child.stderr.take() {
            output_reader(err, errors.clone());
        }
        let start = Instant::now();
        let url = format!("http://127.0.0.1:{}/api/health", rt.port);
        let report = |what: String, output: &std::sync::Mutex<Output>| {
            let text = [output, &errors]
                .into_iter()
                .map(|stream| stream.lock().expect("output").summary(secrets))
                .filter(|summary| !summary.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            if text.is_empty() {
                what
            } else {
                format!("{what}; PocketBase output: {text}")
            }
        };
        while start.elapsed() < START_TIMEOUT {
            match child.try_wait() {
                Ok(Some(status)) => {
                    // Let the readers drain what the process wrote before it exited.
                    sleep(Duration::from_millis(100)).await;
                    let what = match status.code() {
                        Some(125) => {
                            "the sandbox could not be set up (launcher exit 125)".to_string()
                        }
                        _ => format!("PocketBase exited before readiness ({status})"),
                    };
                    return Err(failed("start", report(what, &output), true));
                }
                Ok(None) => {}
                Err(e) => {
                    return Err(failed(
                        "start",
                        format!("waiting for the worker: {e}"),
                        true,
                    ));
                }
            }
            if let Ok(Ok(r)) =
                timeout(Duration::from_millis(300), self.client.get(&url).send()).await
                && r.status().is_success()
                && matches!(child.try_wait(), Ok(None))
            {
                return Ok((child, output));
            }
            sleep(Duration::from_millis(10)).await;
        }
        let _ = child.kill().await;
        let _ = child.wait().await;
        Err(failed(
            "readiness",
            report(
                format!(
                    "PocketBase did not answer /api/health within {} s",
                    START_TIMEOUT.as_secs()
                ),
                &output,
            ),
            true,
        ))
    }

    /// SIGTERM, 3 s grace, SIGKILL, reap. Returns the worker's capacity slot.
    pub async fn stop_worker(&self, rt: &AppRuntime, worker: Worker) -> CapacityGuard {
        let Worker {
            mut child,
            capacity,
            ..
        } = worker;
        rt.state.store(RT_STOPPING, Ordering::Release);
        if let Some(pid) = child.id() {
            // The child is owned and not yet reaped, so the PID cannot have been reused.
            unsafe { libc::kill(pid as i32, libc::SIGTERM) };
        }
        if timeout(Duration::from_secs(3), child.wait()).await.is_err() {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        rt.state.store(RT_STOPPED, Ordering::Release);
        capacity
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
        rt.ordinary_inflight.fetch_add(1, Ordering::AcqRel);
        drop(slot);
        Ok(Lease {
            route,
            generation,
            streaming: false,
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
        let rt = self.existing_runtime(id);
        // Keep publication excluded until the directory and its row are both gone.
        let _releases = match &rt {
            Some(rt) => Some(rt.releases.lock().await),
            None => None,
        };
        if let Some(rt) = &rt {
            let worker = rt.worker.lock().await.take();
            if let Some(w) = worker {
                self.stop_worker(rt, w).await;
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
        if let Err(e) = tokio::task::spawn_blocking(move || crate::release::remove_tree(&aside))
            .await
            .expect("removal task")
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
                crate::release::remove_tree(&entry.path())?;
            }
        }
        self.recover_operations().await?;
        self.sweep_release_debris().await?;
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
            let _ = crate::release::remove_tree(&aside);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_excerpts_never_contain_a_secret_or_a_cut_fragment_of_one() {
        let secret = "S3CRET-0123456789-abcdefghij".to_string();
        let secrets = [secret.clone()];
        // Short output: whole secrets are replaced, installer tokens redacted.
        let mut o = Output::default();
        o.push(format!("boot {secret} ok /_/#/pbinstall/eyJabc.def done").as_bytes());
        let s = o.summary(&secrets);
        assert_eq!(s, "boot [secret] ok /_/#/pbinstall/[redacted] done");
        assert_eq!(
            scrub(b"before abcdef after", &[b"abcd", b"cdef"], false, false),
            "before [secret] after"
        );
        assert_eq!(
            scrub(b"xxxx", &[b"x", b"e", b"e", b"e"], false, false),
            "[secret]"
        );
        // Long output: secrets straddling the head cut and the tail cut leave no fragment.
        for shift in 0..secret.len() {
            let mut o = Output::default();
            let mut head = "h".repeat(HEAD_BYTES - shift);
            head.push_str(&secret);
            o.push(head.as_bytes());
            o.push("m".repeat(20_000).as_bytes());
            let mut tail = secret.clone();
            tail.push_str(&"t".repeat(REPORT_TAIL_BYTES - shift - 1));
            o.push(tail.as_bytes());
            let s = o.summary(&secrets);
            for k in 4..=secret.len() {
                for w in secret.as_bytes().windows(k) {
                    let frag = std::str::from_utf8(w).unwrap();
                    assert!(
                        !s.contains(frag),
                        "shift {shift}: fragment {frag:?} in {s:?}"
                    );
                }
            }
        }
    }
}
