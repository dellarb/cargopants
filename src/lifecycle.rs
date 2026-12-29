//! Worker lifecycle (ported from the PB2 spike): per-app lock, start dedup, readiness,
//! generations, leases, SSE-aware idle stop, capacity, always-on reconcile; plus the
//! app operations that touch the filesystem: provisioning (D6) and deletion (D16).

use crate::{
    db,
    error::ApiError,
    events::Event,
    logs::{Level, LineSink, LineSplitter},
    platform::*,
};
use anyhow::{Context, Result, ensure};
use axum::http::StatusCode;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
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

/// D43: the environment entry the launcher reads to confirm (and, on its side, validate) the
/// gateway-owned client-address channel. The value is the header name; the address of a request
/// never travels through the environment.
pub const WORKER_ADDRESS_ENV: &str = "PB_CLIENT_ADDRESS";

/// D43: apply the client-address channel to a worker's environment.
fn worker_address_env(mut env: Vec<(String, String)>) -> Vec<(String, String)> {
    env.retain(|(k, _)| !k.eq_ignore_ascii_case(WORKER_ADDRESS_ENV));
    env.push((
        WORKER_ADDRESS_ENV.to_string(),
        crate::access::WORKER_ADDRESS_HEADER.to_string(),
    ));
    env
}

/// D72: the public URL a worker is told: `https://` plus the app's primary hostname (D51),
/// lowercase, no port, path or trailing slash; empty (publish nothing) when the app has no
/// primary row or its name is not a plain hostname. The scheme is always https: a browser reaches
/// the app through the operator's TLS front, never through the gateway's own listener.
pub fn primary_public_url(hostnames: &[db::HostnameRow]) -> String {
    let mut primary = hostnames.iter().filter(|h| h.primary);
    let (Some(h), None) = (primary.next(), primary.next()) else {
        return String::new();
    };
    let name = h.hostname.to_ascii_lowercase();
    let plain = !name.is_empty()
        && name.len() <= 253
        && name
            .split('.')
            .all(|l| !l.is_empty() && !l.starts_with('-') && !l.ends_with('-'))
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-');
    if plain {
        format!("https://{name}")
    } else {
        String::new()
    }
}

const TAIL_BYTES: usize = 8192;
const HEAD_BYTES: usize = 1024;
const REPORT_TAIL_BYTES: usize = 768;

/// D36: how often a running worker's scheduled-job report is read.
const CRON_OBSERVE_EVERY: Duration = Duration::from_secs(1);

/// D9/D84: the whole compatibility policy. A release runs only on the app's pinned
/// PocketBase version, exact match after normalisation (trim, strip one leading `v`). There
/// is deliberately no range and no automatic upgrade: anything else is refused at
/// activation and at every start; only an explicit runtime upgrade moves a pin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Compatibility {
    Supported,
    Incompatible { required: String },
}
pub fn runtime_compatibility(required: &str, bundled: &str) -> Compatibility {
    let normalised = required.trim();
    let normalised = normalised.strip_prefix('v').unwrap_or(normalised);
    if normalised == bundled {
        Compatibility::Supported
    } else {
        Compatibility::Incompatible {
            required: required.chars().take(64).collect(),
        }
    }
}

/// D35-D37: per-start launcher options read from the app's settings.
pub struct WorkerOptions {
    pub hooks: PathBuf,
    pub egress: bool,
    /// D66: LAN egress. Only widens the destinations a brokered connect may reach.
    pub lan: bool,
    pub memory_limit: Option<u64>,
    /// D72: `https://<primary hostname>`, or empty when no valid primary is found (published
    /// nothing, fail closed). Read from the routed names at this start.
    pub public_url: String,
    /// False when the reporting hook could not be added (a release file uses its name).
    pub discovery: bool,
    /// D108: the app uses host mail (its broker may open the private relay's port).
    pub mail: bool,
}

/// Content hash of the image-owned hook files, so an image update recomposes hooks dirs.
fn hook_stamp(dir: &Path) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    for f in crate::cron::HOOK_FILES {
        h.update(std::fs::read(dir.join(f)).unwrap_or_default());
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// D30: a start was refused because the app is cooling down after failures.
#[derive(Debug)]
pub struct CooldownError(pub Duration);
impl std::fmt::Display for CooldownError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the app is cooling down for {} s", self.0.as_secs() + 1)
    }
}
impl std::error::Error for CooldownError {}

pub struct Lease {
    pub route: Arc<AppRoute>,
    pub generation: usize,
    pub worker_gone: tokio::sync::watch::Receiver<()>,
    streaming: bool,
    /// The app's and the gateway's request slots. A realtime stream gives both back when it
    /// starts: a long-lived realtime connection must not starve ordinary requests.
    app_request: Option<OwnedSemaphorePermit>,
    global_request: Option<OwnedSemaphorePermit>,
    /// D91: a stream holds one of the app's and one of the gateway's stream slots instead.
    stream_slots: Option<(OwnedSemaphorePermit, OwnedSemaphorePermit)>,
}
impl Lease {
    /// D91: turn this request into a stream. Streams are bounded (each costs the gateway two
    /// descriptors): `false` means no stream slot is free and the caller must refuse the
    /// response; the lease then ends as an ordinary request.
    #[must_use]
    pub fn mark_streaming(&mut self, global: &Arc<tokio::sync::Semaphore>) -> bool {
        if !self.streaming {
            let (Ok(app), Ok(host)) = (
                self.route.runtime.streams.clone().try_acquire_owned(),
                global.clone().try_acquire_owned(),
            ) else {
                return false;
            };
            self.stream_slots = Some((app, host));
            self.streaming = true;
            self.app_request.take();
            self.global_request.take();
            self.route
                .runtime
                .ordinary_inflight
                .fetch_sub(1, Ordering::AcqRel);
        }
        true
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        let rt = &self.route.runtime;
        *rt.last.lock().expect("last activity") = Instant::now();
        rt.touched.store(true, Ordering::Release);
        if !self.streaming {
            rt.ordinary_inflight.fetch_sub(1, Ordering::AcqRel);
        }
        rt.inflight.fetch_sub(1, Ordering::AcqRel);
    }
}

/// D53: map a wake-path start failure onto the API the way an ordinary request reports it,
/// so an explicit start and a routed wake tell the operator the same thing.
fn start_failure(e: &anyhow::Error) -> ApiError {
    if let Some(c) = e.downcast_ref::<CooldownError>() {
        return ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "app_unavailable",
            "the application is cooling down after failed starts",
        )
        .header("retry-after", (c.0.as_secs() + 1).to_string());
    }
    if e.to_string().contains("cap reached") {
        return ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "capacity",
            "no worker capacity is available",
        );
    }
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "app_unavailable",
        "the application could not be started",
    )
}

/// D74: hide the app's secret values in text read back out of PocketBase's own log, with the
/// same case-insensitive literal matching the ingest path uses (D31).
pub fn redact_secrets(text: &str, secrets: &[String]) -> String {
    let refs: Vec<&[u8]> = secrets
        .iter()
        .filter(|s| !s.is_empty())
        .map(|s| s.as_bytes())
        .collect();
    let out = scrub(text.as_bytes(), &refs, false, false);
    // The same installer/key tokens the platform log scrubs: a native log line may quote a
    // request URL that carried one.
    redact(&out)
}

/// Redact PocketBase installer tokens and platform key tokens before any worker output is
/// logged or reported (D6 defence in depth, D31).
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
    redact_key_tokens(&out)
}

/// D35/D66: the two stored egress settings as the worker sees them. Only the exact value
/// `on` grants anything; absent, `off`, `ON` or garbage mean off. LAN egress is subordinate:
/// it is never effective without egress (the launcher refuses connect itself then, and the
/// broker's policy would not be consulted), so the pair `(false, true)` cannot exist.
pub(crate) fn effective_egress(egress: Option<&str>, lan: Option<&str>) -> (bool, bool) {
    let egress = egress == Some("on");
    (egress, egress && lan == Some("on"))
}

/// Drop the directories of absolute filesystem paths from text that leaves in an API
/// response (a start or activation failure): the data root, an app's tree, a release tree
/// and the image's own layout are the platform's business, not the caller's. A path of two
/// or more segments keeps only its last segment (`/a/b/main.pb.js:3` -> `.../main.pb.js:3`),
/// which is what a developer needs to find a failing hook. URLs and single-segment
/// words such as `and/or` are left alone. The full text stays in the platform log.
pub(crate) fn without_paths(text: &str) -> String {
    const OPEN: &str = " \t\r\n([{\"'=<";
    const STOP: &str = " \t\r\n\"'()[]{}<>,;";
    let mut out = String::with_capacity(text.len());
    let mut prev: Option<char> = None;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c == '/' && prev.is_none_or(|p| OPEN.contains(p)) {
            let end = rest.find(|ch| STOP.contains(ch)).unwrap_or(rest.len());
            let run = rest[..end].trim_end_matches('.');
            let run = if run.is_empty() { &rest[..end] } else { run };
            if run.matches('/').count() >= 2 {
                let last = run.rsplit('/').next().unwrap_or_default();
                out.push_str(".../");
                out.push_str(last);
                prev = Some('/');
                rest = &rest[run.len()..];
                continue;
            }
        }
        out.push(c);
        prev = Some(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// `<KEY_TOKEN_PREFIX>_` or any legacy prefix followed by token characters (D4):
/// never kept in a log. D115: keys issued before a rename keep being redacted.
fn redact_key_tokens(text: &str) -> String {
    let mut markers: Vec<String> = vec![format!("{}_", crate::naming::KEY_TOKEN_PREFIX)];
    for prefix in crate::naming::LEGACY_KEY_TOKEN_PREFIXES {
        markers.push(format!("{prefix}_"));
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    loop {
        // Redact the earliest-occurring marker first so an overlapping match
        // cannot hide one of the others.
        let mut found: Option<(usize, usize)> = None;
        for marker in &markers {
            if let Some(i) = rest.find(marker.as_str())
                && found.is_none_or(|(fi, _)| i < fi)
            {
                found = Some((i, marker.len()));
            }
        }
        let Some((i, marker_len)) = found else {
            break;
        };
        let after = &rest[i + marker_len..];
        let n = after
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
            .unwrap_or(after.len());
        // A real token has 43 body characters; anything that long is treated as one.
        if n >= 20 {
            out.push_str(&rest[..i]);
            out.push_str("[redacted]");
            rest = &after[n..];
        } else {
            out.push_str(&rest[..i + marker_len]);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// Bounded capture of a worker's stdout/stderr: the first and the last few KiB.
#[derive(Default)]
pub struct Output {
    head: Vec<u8>,
    tail: Vec<u8>,
    total: usize,
    /// D37: Go reported `out of memory` (a refused allocation under the RLIMIT_DATA
    /// backstop); seen while streaming, since the message precedes a long stack dump.
    pub out_of_memory: bool,
    carry: Vec<u8>,
}
const OOM_NEEDLE: &[u8] = b"out of memory";
impl Output {
    fn push(&mut self, bytes: &[u8]) {
        if !self.out_of_memory {
            let mut window = std::mem::take(&mut self.carry);
            window.extend_from_slice(bytes);
            self.out_of_memory = window.windows(OOM_NEEDLE.len()).any(|w| w == OOM_NEEDLE);
            let keep = window.len().saturating_sub(OOM_NEEDLE.len() - 1);
            self.carry = window.split_off(keep);
        }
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
///
/// Matching ignores ASCII case: an echo in capitals is the common accidental form, and
/// case-folding closes it without a transform engine. Every other transform (a partial
/// or split value, a re-encoded or encrypted one) is out of reach by design; see D31 for
/// what this does not cover and why no matcher can.
pub(crate) fn scrub(bytes: &[u8], secrets: &[&[u8]], cut_start: bool, cut_end: bool) -> String {
    let mut hidden = vec![false; bytes.len()];
    if !secrets.is_empty() {
        let folded = bytes.to_ascii_lowercase();
        for s in secrets.iter().filter(|s| !s.is_empty()) {
            let s = s.to_ascii_lowercase();
            for (i, window) in folded.windows(s.len()).enumerate() {
                if window == s.as_slice() {
                    hidden[i..i + s.len()].fill(true);
                }
            }
            let max = s.len().min(folded.len());
            if cut_end && let Some(k) = (1..=max).rev().find(|&k| folded.ends_with(&s[..k])) {
                hidden[folded.len() - k..].fill(true);
            }
            if cut_start
                && let Some(k) = (1..=max)
                    .rev()
                    .find(|&k| folded.starts_with(&s[s.len() - k..]))
            {
                hidden[..k].fill(true);
            }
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

/// Drain one pipe: keep the short excerpt for error reports and hand complete lines to the
/// log sink. Neither step ever waits on the log writer or on an API reader (I14).
fn output_reader<R: tokio::io::AsyncRead + Send + Unpin + 'static>(
    mut stream: R,
    output: Arc<std::sync::Mutex<Output>>,
    sink: LineSink,
) {
    tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        let mut lines = LineSplitter::new();
        loop {
            // A quiet second lets the sink report lines it dropped during a burst.
            let n = match timeout(Duration::from_secs(1), stream.read(&mut buf)).await {
                Ok(Ok(n)) if n > 0 => n,
                Ok(_) => break,
                Err(_) => {
                    sink.tick();
                    continue;
                }
            };
            output.lock().expect("output").push(&buf[..n]);
            lines.feed(&buf[..n], &sink);
        }
        lines.flush(&sink);
        sink.finish();
    });
}

/// D55: why a worker was started — the initiator of the transition, carried as
/// `fields.reason` on `app.worker_started` and `app.start_failed` and named in
/// the message. The caller that owns the transition fixes it; a start that
/// finds a worker already running is a no-op and logs nothing. Stop reasons
/// stay the existing `&'static str` values passed to `stop_worker` (D30, D55).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartReason {
    /// An incoming routed request woke the app.
    Request,
    /// The same request respawned the worker after its first attempt could
    /// not connect (`recover_connect`).
    RequestRecovery,
    /// The reconciler's scheduled-job wake window (D36, sleep on).
    CronWake,
    /// The reconciler keeping a scheduled app awake (D36, sleep off/fallback).
    CronKeepAwake,
    /// The always-on reconciler, including the first pass after boot.
    AlwaysOn,
    /// The transient start operation (D53; UI and API call the same endpoint).
    StartNow,
    /// The explicit restart operation (D30).
    Restart,
    /// An activation launching its target release.
    Activation,
    /// An activation relaunching the previous release after a failed target.
    Rollback,
    /// A variable/settings change restarting a running worker (D11).
    SettingsRestart,
    /// D59: the relaunch after a scheduled, manual or deploy backup.
    BackupRestore,
    /// D59: the validation start of a restored data pair before it is kept.
    DataRestore,
}
impl StartReason {
    pub const ALL: [StartReason; 12] = [
        StartReason::Request,
        StartReason::RequestRecovery,
        StartReason::CronWake,
        StartReason::CronKeepAwake,
        StartReason::AlwaysOn,
        StartReason::StartNow,
        StartReason::Restart,
        StartReason::Activation,
        StartReason::Rollback,
        StartReason::SettingsRestart,
        StartReason::BackupRestore,
        StartReason::DataRestore,
    ];
    pub fn as_str(self) -> &'static str {
        match self {
            StartReason::Request => "request",
            StartReason::RequestRecovery => "request_recovery",
            StartReason::CronWake => "cron_wake",
            StartReason::CronKeepAwake => "cron_keep_awake",
            StartReason::AlwaysOn => "always_on",
            StartReason::StartNow => "start_now",
            StartReason::Restart => "restart",
            StartReason::Activation => "activation",
            StartReason::Rollback => "rollback",
            StartReason::SettingsRestart => "settings_restart",
            StartReason::BackupRestore => "backup_restore",
            StartReason::DataRestore => "data_restore",
        }
    }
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

/// D39/D49: every worker has a socket broker (its bind is brokered even with egress off),
/// so readiness is PocketBase's answer AND the broker's positive signal that its thread is
/// polling the listener; a missing signal is never treated as ready, and an exited broker
/// fails the start.
fn broker_ready(broker: Option<&crate::egress::BrokerHandle>) -> bool {
    broker.is_some_and(crate::egress::BrokerHandle::is_ready)
}

fn broker_failure(broker: Option<&crate::egress::BrokerHandle>) -> Option<String> {
    broker.and_then(crate::egress::BrokerHandle::failure_reason)
}

pub struct Deleted {
    pub keys_removed: usize,
    pub worker_stopped: bool,
}

impl Platform {
    // ------------------------------------------------------------ workers

    /// D9/D84 runtime compatibility of one stored release against the app's pinned runtime,
    /// and its bundled or release-bound binary (D135). Every start path (activation, wake, restart, revert,
    /// restore, runtime upgrade) asks this one question, so the answer can never differ
    /// between them, and no PocketBase runs from anywhere else.
    async fn check_runtime(&self, id: &str, version: &str) -> Result<crate::custom::Binary> {
        let (idc, v) = (id.to_string(), version.to_string());
        let (row, app) = self
            .db
            .run(move |c| {
                Ok::<_, rusqlite::Error>((db::get_release(c, &idc, &v)?, db::get_app(c, &idc)?))
            })
            .await?;
        let app = app.context("the app no longer exists")?;
        let pinned = app.pocketbase;
        let stored = row
            .as_ref()
            .context("the release is no longer stored")?
            .manifest
            .as_str();
        // Read the declaration without the upload-time normalisation, so a mismatched
        // runtime is reported as a compatibility refusal and not as a broken manifest.
        let manifest: crate::release::Manifest =
            serde_json::from_str(stored).context("the release manifest is unreadable")?;
        match runtime_compatibility(&manifest.pocketbase, &pinned) {
            Compatibility::Supported => {
                if manifest.runtime.is_none() {
                    return self
                        .ensure_runtime(&pinned)
                        .await
                        .map(|p| crate::custom::Binary(p, false));
                }
                ensure!(
                    self.custom_allowed(&app.app_uuid),
                    "custom runtimes disabled for this app"
                );
                let root = self.release_path(id, version)?;
                let tmp = self.app_dir(id).join("tmp");
                let _space = self
                    .reserve_space(crate::release::LIMITS.file_bytes)
                    .map_err(|_| anyhow::anyhow!("insufficient runtime staging space"))?;
                tokio::task::spawn_blocking(move || {
                    crate::custom::materialize(&root, &tmp, &manifest)
                })
                .await?
            }
            Compatibility::Incompatible { required } => {
                anyhow::bail!(
                    "the release requires PocketBase {required} but this app runs PocketBase {pinned} (D9, D84); activate a release built for {pinned}, or upgrade the app's runtime"
                )
            }
        }
    }

    /// D137: the cached binary of one supported runtime, downloaded and verified first when
    /// it is missing (fails closed).
    pub async fn ensure_runtime(&self, version: &str) -> Result<PathBuf> {
        if let Ok(path) = crate::runtime::binary(&self.paths.runtimes, version) {
            return Ok(path);
        }
        // Holds the host's free-space floor while the download and extraction run.
        let _space = self.reserve_space(128 << 20).map_err(|e| {
            anyhow::anyhow!("PocketBase {version} was not downloaded: {}", e.message)
        })?;
        crate::runtime::ensure_cached(&self.paths.runtimes, &self.paths.runtime_urls, version).await
    }

    /// D137: ask for the stock runtime before an operation stops or changes anything, so a
    /// failed download leaves the app as it was. A release with its own binary needs none.
    pub(crate) async fn preflight_runtime(
        &self,
        id: &str,
        pocketbase: &str,
        release: Option<&str>,
    ) -> Result<(), ApiError> {
        if let Some(version) = release {
            let (idc, v) = (id.to_string(), version.to_string());
            let row = self.db.run(move |c| db::get_release(c, &idc, &v)).await?;
            if row.is_some_and(|r| crate::custom::declared(&r.manifest)) {
                return Ok(());
            }
        }
        self.ensure_runtime(pocketbase).await.map(drop).map_err(|e| {
            eprintln!("app {id}: {e:#}");
            ApiError::new(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "runtime_unavailable",
                format!(
                    "PocketBase {pocketbase} is not cached and could not be downloaded; nothing was changed. Check the server's network access and try again (the server log has the cause)"
                ),
            )
            .details(serde_json::json!({"pocketbase": pocketbase}))
        })
    }

    /// D137: at startup, download the runtimes deployed apps need and the cache lacks. A
    /// failure is logged on each affected app; its next start tries again.
    pub(crate) async fn reconcile_runtimes(self: &Arc<Self>) {
        let mut apps = match self.db.run(|c| db::list_apps(c)).await {
            Ok(apps) => apps,
            Err(e) => return eprintln!("runtime reconciliation: {e}"),
        };
        apps.retain(|app| {
            app.active_version.is_some()
                && crate::runtime::binary(&self.paths.runtimes, &app.pocketbase).is_err()
        });
        // Nothing missing, nothing spawned: the task would only hold the platform alive.
        if apps.is_empty() {
            return;
        }
        let p = self.clone();
        tokio::spawn(async move { p.download_missing(apps).await });
    }

    async fn download_missing(&self, apps: Vec<db::AppRow>) {
        for app in apps {
            let Some(version) = app.active_version.as_deref() else {
                continue;
            };
            if let Err(e) = self
                .preflight_runtime(&app.id, &app.pocketbase, Some(version))
                .await
            {
                self.logs.lifecycle(
                    &app.id,
                    Level::Error,
                    e.message,
                    serde_json::json!({"operation": "runtime_download", "pocketbase": app.pocketbase}),
                );
            }
        }
    }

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
            // Reserved settings never reach a worker. Nor do launcher-controlled names: the
            // API refuses to set them, but a row written by an older version may still exist,
            // and the launcher would refuse the entry and fail the start. Deleting such a row
            // stays possible through the API.
            // (D72's published URL name is launcher-controlled in any spelling.)
            if crate::validate::is_reserved_prefix(&r.name)
                || crate::validate::is_launcher_controlled(&r.name)
            {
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

    /// D72: the URL a start of this app publishes, read from the routed names now, so a primary
    /// change is seen by the next start (a running worker keeps the value it started with).
    pub async fn public_url(&self, id: &str) -> Result<String> {
        let idc = id.to_string();
        let app = self.db.run(move |c| db::get_app(c, &idc)).await?;
        Ok(app
            .map(|a| primary_public_url(&a.hostnames))
            .unwrap_or_default())
    }

    /// Wake path: start the active release for a routed request or the always-on reconciler.
    /// `reason` names the initiator and is logged on the outcome (D55).
    pub async fn start_worker(
        &self,
        route: &AppRoute,
        slot: &mut Option<Worker>,
        reason: StartReason,
    ) -> Result<()> {
        let rt = &route.runtime;
        ensure!(!self.stopping.load(Ordering::Acquire), "gateway stopping");
        let version = route.active_version.clone().context("no active release")?;
        let remaining = rt.cooldown.lock().expect("cooldown").remaining();
        if let Some(left) = remaining {
            return Err(CooldownError(left).into());
        }
        let capacity = match self.capacity.try_acquire() {
            Some(c) => c,
            // D30: make room by evicting the least recently used genuinely idle worker.
            None => self
                .evict_idle(rt)
                .await
                .context("active worker cap reached")?,
        };
        let id = route.id.clone();
        match self.launch(rt, &route.id, &version, capacity, reason).await {
            Ok(worker) => {
                *slot = Some(worker);
                let _ = self.db.run(move |c| db::set_health(c, &id, "ok")).await;
                Ok(())
            }
            Err((e, _)) => {
                self.note_start_failure(rt);
                let _ = self
                    .db
                    .run(move |c| db::set_health(c, &id, "start_failed"))
                    .await;
                Err(anyhow::anyhow!("{}", e.message))
            }
        }
    }

    /// D30: one more consecutive failure; log the delay it earns.
    pub fn note_start_failure(&self, rt: &AppRuntime) {
        let (failures, delay) = {
            let mut c = rt.cooldown.lock().expect("cooldown");
            let d = c.record_failure();
            (c.failures, d)
        };
        self.log_event(
            &rt.id,
            Event::CooldownStarted,
            Level::Warn,
            format!(
                "no start will be attempted for {} s after {failures} consecutive failure(s)",
                delay.as_secs()
            ),
            serde_json::json!({"failures": failures, "seconds": delay.as_secs()}),
        );
    }

    /// An exited worker is reaped: log it, and count a quick death against the cooldown.
    pub fn note_exit(&self, rt: &AppRuntime, w: &Worker, status: std::process::ExitStatus) {
        use std::os::unix::process::ExitStatusExt;
        let uptime = w.started.elapsed();
        *rt.started.lock().expect("started") = None;
        rt.egress_degraded.store(false, Ordering::Release);
        self.log_event(
            &rt.id,
            Event::Crashed,
            Level::Error,
            format!("worker exited on its own ({status}) after {} s", uptime.as_secs()),
            serde_json::json!({"reason": "crashed", "status": status.to_string(), "uptime_seconds": uptime.as_secs(), "generation": w.generation, "signal": status.signal()}),
        );
        rt.cron.lock().expect("cron").running = 0;
        rt.cron.lock().expect("cron").ready = None;
        rt.cron.lock().expect("cron").window_start = None;
        // D37: Go reports an allocation refused by the RLIMIT_DATA backstop as "out of memory";
        // that is a resource breach and always earns the cooldown, however long it ran.
        let out_of_memory = w.memory_limit.is_some_and(|limit| {
            let hit = w.tail.lock().expect("output").out_of_memory;
            if hit {
                self.log_event(
                    &rt.id,
                    Event::ResourceLimitExceeded,
                    Level::Error,
                    format!("worker ran out of memory under its {limit} byte limit (kernel RLIMIT_DATA backstop); a wake is allowed after the cooldown"),
                    serde_json::json!({"resource": "memory", "limit_bytes": limit, "enforcement": "rlimit_data"}),
                );
            }
            hit
        });
        if out_of_memory {
            self.note_start_failure(rt);
        } else if uptime >= STABLE_UPTIME {
            rt.cooldown.lock().expect("cooldown").clear();
        } else if status.signal().is_none()
            || !rt.cooldown.lock().expect("cooldown").take_signal_retry()
        {
            self.note_start_failure(rt);
        }
    }

    /// D30/D91: a worker with no ordinary request in flight and none for `MIN_EVICT_IDLE` is
    /// idle. One that holds only realtime streams counts as idle after `STREAM_EVICT_IDLE`
    /// instead, so a client opening a stream per app cannot pin the whole worker cap.
    /// Evicting it ends its streams; their clients reconnect.
    fn evictable_idle(rt: &AppRuntime, since_last: Duration) -> bool {
        let ordinary = rt.ordinary_inflight.load(Ordering::Acquire);
        let all = rt.inflight.load(Ordering::Acquire);
        if ordinary != 0 {
            return false;
        }
        since_last
            >= if all == 0 {
                MIN_EVICT_IDLE
            } else {
                STREAM_EVICT_IDLE
            }
    }

    /// D30: the least recently used worker that is genuinely idle gives up its slot.
    /// Candidates are only ever `try_lock`ed (no lock-order wait) and re-checked under
    /// their slot lock, which requests take before counting themselves in flight.
    /// Scheduled protection is derived live from `cron_plan` (see `cron_protected`)
    /// at selection and again under the slot lock, never from the reconciler's
    /// cached `scheduled` flag alone: a schedule recorded since the last tick
    /// (or loaded at startup) protects its worker immediately.
    pub async fn evict_idle(&self, requester: &AppRuntime) -> Option<CapacityGuard> {
        let routes = self.route_snapshot();
        let now = time::OffsetDateTime::now_utc();
        let mut candidates: Vec<(Instant, Arc<AppRoute>)> = Vec::new();
        for r in crate::platform::app_routes(&routes) {
            let rt = &r.runtime;
            if std::ptr::eq(&**rt, requester)
                || r.mode != Mode::OnDemand
                || r.lifecycle != "deployed"
                || rt.state.load(Ordering::Acquire) != RT_RUNNING
                || self.cron_protected(r, now)
            {
                continue;
            }
            let last = *rt.last.lock().expect("last activity");
            if Self::evictable_idle(rt, last.elapsed()) {
                candidates.push((last, r.clone()));
            }
        }
        candidates.sort_by_key(|(last, _)| *last);
        for (_, r) in candidates {
            let rt = &r.runtime;
            let Ok(_op) = rt.op_lock.try_lock() else {
                continue;
            };
            let Ok(mut slot) = rt.worker.try_lock() else {
                continue;
            };
            let idle = !self.cron_protected(&r, time::OffsetDateTime::now_utc())
                && Self::evictable_idle(rt, rt.last.lock().expect("last activity").elapsed())
                && rt.state.load(Ordering::Acquire) == RT_RUNNING;
            if !idle {
                continue;
            }
            let Some(w) = slot.take() else { continue };
            let freed = self.stop_worker(rt, w, "evicted").await;
            self.log_event(
                &rt.id,
                Event::Evicted,
                Level::Info,
                format!("worker evicted to free a slot for {}", requester.id),
                serde_json::json!({"reason": "evicted", "for_app": requester.id}),
            );
            return Some(freed);
        }
        None
    }

    /// Record one lifecycle entry for an app (D31, D34).
    pub fn log_event(
        &self,
        app: &str,
        event: Event,
        level: Level,
        message: String,
        mut fields: serde_json::Value,
    ) {
        fields["event"] = event.as_str().into();
        // D41/I16: offer the event to notification delivery after logging.
        // The handle only `try_send`s, so this never blocks the caller and
        // unsubscribed kinds are dropped before they reach the queue.
        let notification =
            crate::notify::Notification::from_event(Some(app), event, &message, &fields);
        // D120: the same entry, mirrored into the host log (and its stdout copy).
        self.hostlog
            .mirror_app(app, event, level, &message, &fields);
        self.logs.lifecycle(app, level, message, fields);
        if let Some(n) = notification {
            self.notify.enqueue(n);
        }
    }

    /// D130: finish at this start what startup could not do for this app's files.
    async fn prepare_held(&self, id: &str, app_dir: &Path, uid: u32) -> Result<()> {
        if !self.unprepared.lock().expect("unprepared").contains(id) {
            return Ok(());
        }
        let dir = app_dir.to_path_buf();
        tokio::task::spawn_blocking(move || crate::isolation::prepare_app_tree(&dir, uid))
            .await?
            .context("preparing the app's files for its identity")?;
        self.unprepared.lock().expect("unprepared").remove(id);
        Ok(())
    }

    /// Start `version` of an app under the launcher and wait for readiness (D13: ≤ 20 s).
    /// The capacity slot is handed back on failure so the caller can try another release.
    pub async fn launch(
        &self,
        rt: &AppRuntime,
        id: &str,
        version: &str,
        capacity: CapacityGuard,
        reason: StartReason,
    ) -> Result<Worker, (StartError, CapacityGuard)> {
        rt.state.store(RT_STARTING, Ordering::Release);
        // D118: startup time, from the start of the launch to readiness.
        let launched = Instant::now();
        let prepared = async {
            ensure!(!self.stopping.load(Ordering::Acquire), "gateway stopping");
            // Runtime compatibility (D9) is re-verified for every start, not only at upload
            // and activation: after a bundled-runtime change a wake, restart, revert or
            // export recovery must not run a release the platform no longer bundles.
            let binary = self.check_runtime(id, version).await?;
            let uid = self.app_uid(id).await?;
            let app_dir = checked_dir(&self.app_dir(id))?;
            self.prepare_held(id, &app_dir, uid).await?;
            let release = self.release_path(id, version)?;
            let tmp = if self.isolation.identities {
                crate::isolation::worker_tmp(&app_dir, uid)?
            } else {
                let tmp = app_dir.join("tmp").join("worker");
                let mut b = std::fs::DirBuilder::new();
                b.mode(0o700).recursive(true);
                b.create(&tmp)?;
                tmp
            };
            checked_dir(&tmp)?;
            // The port is platform-assigned; refuse one that something else already holds.
            drop(
                std::net::TcpListener::bind(("127.0.0.1", rt.port))
                    .context("worker port in use")?,
            );
            let (env, secrets) = self.worker_env(id).await?;
            // D43: the client-address channel is configured at every start (wake, restart,
            // revert, recovery, provisioning), not stored as an ordinary variable, so it
            // cannot be dropped, renamed or forged through the variables API.
            let env = worker_address_env(env);
            let opts = self.worker_options(id, &app_dir, &release, version).await?;
            if binary.1 && matches!(reason, StartReason::Activation | StartReason::DataRestore) {
                self.probe_custom(rt, id, uid, &binary.0, &app_dir, opts.memory_limit)
                    .await?;
            }
            crate::cron::reset(&tmp);
            // D141: a restore may have rebuilt the release under the same version.
            rt.cron.lock().expect("cron").timezone = None;
            Ok::<_, anyhow::Error>((binary, uid, app_dir, release, tmp, env, secrets, opts))
        }
        .await;
        let (binary, uid, app_dir, release, tmp, env, secrets, opts) = match prepared {
            Ok(v) => v,
            Err(e) => {
                rt.state.store(RT_STOPPED, Ordering::Release);
                rt.egress_degraded.store(false, Ordering::Release);
                eprintln!("app {id}: start of {version} refused: {e:#}");
                self.log_event(
                    id,
                    Event::StartFailed,
                    Level::Error,
                    // The container's stderr (above) keeps the full text; the retained log is
                    // readable with app keys, so it carries no filesystem paths.
                    format!(
                        "start of {version} refused ({}): {}",
                        reason.as_str(),
                        without_paths(&format!("{e:#}"))
                    ),
                    serde_json::json!({"version": version, "stage": "start", "reason": reason.as_str()}),
                );
                return Err((
                    StartError {
                        version: version.into(),
                        stage: "start",
                        message: without_paths(&format!("{e:#}")),
                        spawned: false,
                    },
                    capacity,
                ));
            }
        };
        if !opts.discovery {
            self.record_cron(
                id,
                rt,
                crate::cron::Discovery {
                    version: version.into(),
                    jobs: Vec::new(),
                    status: crate::cron::Status::Unknown(format!(
                        "the release's pb_hooks already has a file named {}; scheduled-job discovery is unavailable",
                        crate::cron::HOOK_FILES[0]
                    )),
                },
            )
            .await;
        }
        match self
            .spawn_and_wait(
                rt, id, &binary.0, uid, &app_dir, &release, &tmp, env, &secrets, &opts,
            )
            .await
        {
            Ok((child, output, broker)) => {
                let generation = rt.generation.fetch_add(1, Ordering::Relaxed) + 1;
                rt.egress_degraded.store(false, Ordering::Release);
                rt.manually_stopped.store(false, Ordering::Release);
                rt.state.store(RT_RUNNING, Ordering::Release);
                let now = Instant::now();
                *rt.last.lock().expect("last activity") = now;
                *rt.started.lock().expect("started") = Some(now);
                // D40: stamp this generation's readiness at the same completion
                // point; the wake monitor reads it and never polls readiness itself.
                rt.cron.lock().expect("cron").ready = Some(crate::cron::ReadyStamp {
                    generation,
                    version: version.into(),
                    at: time::OffsetDateTime::now_utc(),
                });
                {
                    let mut s = rt.sample.lock().expect("sample");
                    s.rss_bytes = None;
                    s.reset_cpu();
                }
                let startup_ms = u64::try_from(launched.elapsed().as_millis()).unwrap_or(u64::MAX);
                self.log_event(
                    id,
                    Event::WorkerStarted,
                    Level::Info,
                    format!(
                        "worker started on release {version} ({}) in {startup_ms} ms",
                        reason.as_str()
                    ),
                    serde_json::json!({"version": version, "generation": generation, "reason": reason.as_str(), "startup_ms": startup_ms}),
                );
                // D36: the readiness check was the worker's first request, so its report exists.
                self.collect_cron(rt, version, &tmp).await;
                Ok(Worker {
                    sockets: tokio::sync::watch::channel(()).0,
                    generation,
                    custom: binary.1,
                    child,
                    started: now,
                    version: version.into(),
                    tmp,
                    memory_limit: opts.memory_limit,
                    broker,
                    egress: opts.egress,
                    tail: output,
                    capacity,
                })
            }
            Err(mut e) => {
                rt.state.store(RT_STOPPED, Ordering::Release);
                rt.egress_degraded.store(false, Ordering::Release);
                e.version = version.into();
                eprintln!("app {id}: start of {version} failed: {}", e.message);
                self.log_event(
                    id,
                    Event::StartFailed,
                    Level::Error,
                    format!("start of {version} failed ({}; {}): {}", reason.as_str(), e.stage, e.message),
                    serde_json::json!({"version": version, "stage": e.stage, "spawned": e.spawned, "reason": reason.as_str()}),
                );
                Err((e, capacity))
            }
        }
    }

    // The app is drained and holds its normal worker slot. Probe disposable
    // data under the same UID, with no app variables, hooks or outbound access.
    async fn probe_custom(
        &self,
        rt: &AppRuntime,
        id: &str,
        uid: u32,
        binary: &Path,
        app: &Path,
        memory_limit: Option<u64>,
    ) -> Result<()> {
        let dir = app
            .join("tmp")
            .join(format!("staging-{}", crate::crypto::random_hex::<12>()));
        std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let result = async {
            std::fs::create_dir(dir.join("pb_data"))?;
            let password = crate::crypto::random_hex::<24>();
            let email = "probe@example.test";
            run_provision(
                self,
                id,
                uid,
                "",
                &dir,
                json!({"email":email,"password":password,"importing":false}),
                false,
                Some(binary),
                Some(&password),
                None,
            )
            .await
            .map_err(|_| {
                anyhow::anyhow!(
                    "custom PocketBase migration or superuser probe failed: `migrate up` on an empty database with no app variables must succeed, with jsvm registered for --hooksDir (the packaging preflight shows the binary's output)"
                )
            })?;
            let root = dir.join("empty");
            for name in crate::release::NATIVE_DIRS {
                std::fs::create_dir_all(root.join(name))?;
            }
            let opts = WorkerOptions {
                hooks: root.join("pb_hooks"),
                egress: false,
                lan: false,
                memory_limit,
                public_url: String::new(),
                discovery: false,
                mail: false,
            };
            let (mut child, _output, _broker) = self
                .spawn_and_wait(
                    rt,
                    id,
                    binary,
                    uid,
                    &dir,
                    &root,
                    &dir.join("tmp/worker"),
                    Vec::new(),
                    std::slice::from_ref(&password),
                    &opts,
                )
                .await
                .map_err(|e| {
                    anyhow::anyhow!("custom PocketBase readiness probe failed: {}", e.message)
                })?;
            let check = timeout(
                Duration::from_secs(8),
                crate::custom::round_trip(self, rt.port, email, &password),
            )
            .await;
            let _ = child.kill().await;
            child.wait().await?;
            check??;
            Ok(())
        }
        .await;
        crate::release::remove_tree(&dir)?;
        result
    }

    #[allow(clippy::too_many_arguments)]
    async fn spawn_and_wait(
        &self,
        rt: &AppRuntime,
        id: &str,
        binary: &Path,
        uid: u32,
        app_dir: &Path,
        release: &Path,
        tmp: &Path,
        env: Vec<(String, String)>,
        secrets: &[String],
        opts: &WorkerOptions,
    ) -> Result<
        (
            tokio::process::Child,
            Arc<std::sync::Mutex<Output>>,
            Option<crate::egress::BrokerHandle>,
        ),
        StartError,
    > {
        // D108: the stored opt-in decides whether this worker's broker may open the relay.
        rt.mail_relay.store(opts.mail, Ordering::Release);
        // D13/D39: one bounded deadline covers the handoff and both readiness signals.
        let deadline = Instant::now() + START_TIMEOUT;
        let failed = |stage: &'static str, message: String, spawned: bool| StartError {
            version: String::new(),
            stage,
            message: without_paths(&message),
            spawned,
        };
        let mut command = Command::new(&self.paths.launcher);
        let parent = std::process::id() as libc::pid_t;
        // D35/D49: the launcher hands its seccomp listener (bind, and connect with egress
        // on) back over fd 3; every worker has a broker.
        let handoff = std::os::unix::net::UnixStream::pair().map_err(|e| {
            eprintln!("app {id}: socket broker handoff socket: {e}");
            failed(
                "start",
                "the socket broker could not be set up".into(),
                false,
            )
        })?;
        let theirs = std::os::fd::AsRawFd::as_raw_fd(&handoff.1);
        // D49: become the app's own identity first (setting it clears the parent-death
        // signal, so that is installed after), then the parent-death signal, which must be in
        // place before exec, including the launcher's blocking read of stdin. The parent PID
        // check closes the race where the gateway dies before prctl.
        unsafe {
            command.pre_exec(move || {
                crate::isolation::become_app(uid)?;
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::getppid() != parent {
                    return Err(std::io::Error::from_raw_os_error(libc::ESRCH));
                }
                crate::egress::install_fd3(theirs)?;
                Ok(())
            });
        }
        let settings_key = crate::delegated::settings_key(self, id)
            .await
            .map_err(|_| failed("start", "cannot open the app settings key".into(), false))?;
        command.env_clear();
        if let Some(key) = &settings_key {
            command.env(crate::delegated::SETTINGS_ENV, key.as_str());
        }
        let mut child = command
            .arg("serve")
            .arg(binary)
            .arg(release)
            .arg(app_dir.join("pb_data"))
            .arg(tmp)
            .arg(rt.port.to_string())
            .arg(&opts.hooks)
            .arg(if opts.egress { "on" } else { "off" })
            .arg(opts.memory_limit.unwrap_or(0).to_string())
            .arg(if self.isolation.landlock { "on" } else { "off" })
            // D72: after the variable block in effect (the launcher applies it last, from argv).
            .arg(&opts.public_url)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| {
                eprintln!("app {id}: spawn launcher as identity {uid}: {e}");
                failed(
                    "start",
                    "the sandbox launcher could not be started as the app's own identity".into(),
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
        let broker: Option<crate::egress::BrokerHandle>;
        {
            let (ours, theirs) = handoff;
            drop(theirs);
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                let _ = child.kill().await;
                let _ = child.wait().await;
                return Err(failed(
                    "start",
                    "the socket broker could not be set up within the start deadline; the worker was not started"
                        .into(),
                    false,
                ));
            }
            let received = tokio::task::spawn_blocking(move || {
                crate::egress::receive_listener(&ours, remaining)
            })
            .await
            .map_err(std::io::Error::other)
            .and_then(|r| r);
            match received {
                Ok(listener) => {
                    match crate::egress::spawn_broker(
                        id.to_string(),
                        listener,
                        crate::egress::Policy {
                            port: rt.port,
                            egress: opts.egress,
                            lan: opts.lan,
                            identity: self.isolation.identities.then_some(uid),
                            relay: Some(rt.mail_relay.clone()),
                        },
                        self.net.clone(),
                        self.egress_logger(rt, opts.egress && opts.lan),
                    ) {
                        Ok(handle) => broker = Some(handle),
                        Err(e) => {
                            eprintln!("app {id}: socket broker thread: {e}");
                            let _ = child.kill().await;
                            let _ = child.wait().await;
                            return Err(failed(
                                "start",
                                "the socket broker could not be set up (broker thread could not be started); the worker was not started"
                                    .into(),
                                false,
                            ));
                        }
                    }
                }
                Err(e) => {
                    eprintln!("app {id}: socket broker handoff: {e}");
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    // Let the readers see what the launcher wrote: an identity or sandbox
                    // refusal (exit 125) explains itself on stderr.
                    let mut detail = String::new();
                    if let Some(mut err) = child.stderr.take() {
                        use tokio::io::AsyncReadExt;
                        let mut buf = vec![0u8; 2048];
                        if let Ok(Ok(n)) =
                            timeout(Duration::from_millis(200), err.read(&mut buf)).await
                        {
                            detail = redact(&String::from_utf8_lossy(&buf[..n]))
                                .split_whitespace()
                                .collect::<Vec<_>>()
                                .join(" ");
                        }
                    }
                    return Err(failed(
                        "start",
                        if detail.is_empty() {
                            "the sandbox could not be set up (launcher exit 125 or no seccomp listener); the worker was not started".into()
                        } else {
                            format!(
                                "the sandbox could not be set up (launcher exit 125 or no seccomp listener); the worker was not started; launcher: {detail}"
                            )
                        },
                        false,
                    ));
                }
            }
        }
        let output = Arc::new(std::sync::Mutex::new(Output::default()));
        let errors = Arc::new(std::sync::Mutex::new(Output::default()));
        let mut redactions = secrets.to_vec();
        if let Some(key) = &settings_key {
            redactions.push(key.to_string());
        }
        let secrets = redactions.as_slice();
        let sink = LineSink::new(self.logs.clone(), id, secrets);
        if let Some(out) = child.stdout.take() {
            output_reader(out, output.clone(), sink.clone());
        }
        if let Some(err) = child.stderr.take() {
            output_reader(err, errors.clone(), sink);
        }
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
        // D39: readiness is PocketBase's answer AND (with egress on) the broker's
        // positive signal, both inside the one start deadline. A broker that exits
        // here fails the start at once; the partial worker is cleaned up below and
        // the caller applies the existing D30 cooldown, as for any failed start.
        let mut pocketbase_ready = false;
        while Instant::now() < deadline {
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
            if let Some(reason) = broker_failure(broker.as_ref()) {
                let _ = child.kill().await;
                let _ = child.wait().await;
                sleep(Duration::from_millis(100)).await;
                return Err(failed(
                    "readiness",
                    report(
                        format!(
                            "the socket broker exited before readiness ({reason}); the worker was stopped so its sockets stay fail closed"
                        ),
                        &output,
                    ),
                    true,
                ));
            }
            if pocketbase_ready {
                if broker_ready(broker.as_ref()) {
                    // The worker keeps its stderr excerpt: Go's fatal errors go there (D37).
                    return Ok((child, errors, broker));
                }
            } else {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                let attempt = Duration::from_millis(300).min(left);
                if let Ok(Ok(r)) = timeout(attempt, self.client.get(&url).send()).await
                    && r.status().is_success()
                    && matches!(child.try_wait(), Ok(None))
                {
                    pocketbase_ready = true;
                    if broker_ready(broker.as_ref()) {
                        return Ok((child, errors, broker));
                    }
                }
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            sleep(Duration::from_millis(10).min(left)).await;
        }
        let _ = child.kill().await;
        let _ = child.wait().await;
        let what = if !broker_ready(broker.as_ref()) {
            if pocketbase_ready {
                format!(
                    "PocketBase answered /api/health but the socket broker did not signal readiness within {} s; the worker was stopped so its sockets stay fail closed",
                    START_TIMEOUT.as_secs()
                )
            } else {
                format!(
                    "PocketBase did not answer /api/health within {} s and the socket broker did not signal readiness; the worker was stopped",
                    START_TIMEOUT.as_secs()
                )
            }
        } else {
            format!(
                "PocketBase did not answer /api/health within {} s",
                START_TIMEOUT.as_secs()
            )
        };
        Err(failed("readiness", report(what, &output), true))
    }

    /// SIGTERM, 3 s grace, SIGKILL, reap. Returns the worker's capacity slot. `reason` is
    /// one of the D30 stop reasons and goes into the lifecycle log.
    pub async fn stop_worker(
        &self,
        rt: &AppRuntime,
        worker: Worker,
        reason: &'static str,
    ) -> CapacityGuard {
        if matches!(reason, "idle" | "scheduled" | "evicted") {
            rt.stop_preview(&self.hostlog, "worker_stopped").await;
        }
        let Worker {
            mut child,
            capacity,
            started,
            generation,
            version,
            tmp,
            ..
        } = worker;
        // D36: keep what this worker reported before it goes (e.g. a validation start).
        self.collect_cron(rt, &version, &tmp).await;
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
        *rt.started.lock().expect("started") = None;
        rt.egress_degraded.store(false, Ordering::Release);
        rt.cron.lock().expect("cron").running = 0;
        rt.cron.lock().expect("cron").ready = None;
        // D36: the due minute that started this worker dies with it.
        rt.cron.lock().expect("cron").window_start = None;
        self.log_event(
            &rt.id,
            Event::WorkerStopped,
            Level::Info,
            format!("worker stopped ({reason})"),
            serde_json::json!({"reason": reason, "uptime_seconds": started.elapsed().as_secs(), "generation": generation}),
        );
        capacity
    }

    pub async fn ensure_worker(
        &self,
        route: &AppRoute,
        slot: &mut Option<Worker>,
        reason: StartReason,
    ) -> Result<()> {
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
            let Some(status) = w.child.try_wait()? else {
                return Ok(());
            };
            self.note_exit(&route.runtime, w, status);
            *slot = None;
            route.runtime.state.store(RT_STOPPED, Ordering::Release);
        }
        self.start_worker(route, slot, reason).await
    }

    /// D53: start the app right now, exactly as an ordinary request would, but without a
    /// request to proxy. The worker is left running and the normal lifecycle applies from
    /// here: an on-demand app still idle-stops after `PLATFORM_IDLE_TIMEOUT`, an always-on
    /// app keeps running, and a `disabled` app is refused (it never starts). Nothing about
    /// the app's mode, health or policy is written, so this has no lasting effect.
    pub async fn start_now(self: &Arc<Self>, route: Arc<AppRoute>) -> Result<(), ApiError> {
        if !self.is_routable(&route) {
            return Err(self.not_startable(&route).await);
        }
        let rt = route.runtime.clone();
        let mut slot = rt.worker.lock().await;
        // A worker already running is the whole point of the button; do not restart it.
        if let Some(w) = slot.as_mut()
            && w.child.try_wait().ok().flatten().is_none()
        {
            *rt.last.lock().expect("last activity") = Instant::now();
            rt.touched.store(true, Ordering::Release);
            return Ok(());
        }
        self.ensure_worker(&route, &mut slot, StartReason::StartNow)
            .await
            .map_err(|e| start_failure(&e))
    }

    /// D53: stop the app's worker now, as a transient action. Mode, health and every other
    /// persisted field are untouched and the next ordinary request wakes it normally. An
    /// explicit Stop also suspends always-on recovery, even between launch attempts.
    /// A disabled or undeployed app has no worker to stop and is a no-op.
    pub async fn stop_now(self: &Arc<Self>, route: Arc<AppRoute>) -> Result<(), ApiError> {
        let rt = route.runtime.clone();
        let Ok(_op) = rt.op_lock.clone().try_lock_owned() else {
            return Err(self.busy(&route.id).await);
        };
        rt.stop_preview(&self.hostlog, "app_stopped").await;
        let mut slot = rt.worker.lock().await;
        if route.lifecycle == "deployed" && route.mode != Mode::Disabled {
            rt.manually_stopped.store(true, Ordering::Release);
        }
        let running = match slot.as_mut() {
            Some(w) => w.child.try_wait().ok().flatten().is_none(),
            None => false,
        };
        if !running {
            if let Some(w) = slot.take() {
                drop(w);
                rt.state.store(RT_STOPPED, Ordering::Release);
            }
            return Ok(());
        }
        self.drain(&rt).await;
        if let Some(w) = slot.take() {
            self.stop_worker(&rt, w, "stop_now").await;
        }
        Ok(())
    }

    /// D53: whether an app may run a routed worker at all (mirrors `ensure_worker`).
    fn is_routable(&self, route: &AppRoute) -> bool {
        self.route_snapshot()
            .get(&route.hostname)
            .is_some_and(|current| {
                Arc::ptr_eq(&current.runtime, &route.runtime)
                    && current.lifecycle == "deployed"
                    && current.mode != Mode::Disabled
                    && current.active_version == route.active_version
            })
    }

    /// The refusal for a start that the app's own state forbids, naming the reason.
    async fn not_startable(&self, route: &AppRoute) -> ApiError {
        let current = self.route_snapshot().get(&route.hostname).cloned();
        let (code, message) = match current.as_deref() {
            Some(c) if c.lifecycle != "deployed" => (
                StatusCode::CONFLICT,
                "this app has no active release to start",
            ),
            Some(c) if c.mode == Mode::Disabled => (
                StatusCode::CONFLICT,
                "this app is disabled and never starts; enable it first",
            ),
            _ => (StatusCode::CONFLICT, "the app route is no longer active"),
        };
        ApiError::new(code, "app_not_startable", message)
            .state(self.state_of(&route.id).await.unwrap_or(Value::Null))
    }

    pub async fn acquire(
        self: Arc<Self>,
        route: Arc<AppRoute>,
        global: OwnedSemaphorePermit,
        local: OwnedSemaphorePermit,
    ) -> Result<Lease> {
        let rt = route.runtime.clone();
        let mut slot = rt.worker.lock().await;
        self.ensure_worker(&route, &mut slot, StartReason::Request)
            .await?;
        let worker = slot.as_ref().context("worker unavailable")?;
        let generation = worker.generation;
        let worker_gone = worker.sockets.subscribe();
        rt.inflight.fetch_add(1, Ordering::AcqRel);
        rt.ordinary_inflight.fetch_add(1, Ordering::AcqRel);
        rt.touched.store(true, Ordering::Release);
        drop(slot);
        Ok(Lease {
            route,
            generation,
            worker_gone,
            streaming: false,
            app_request: Some(local),
            global_request: Some(global),
            stream_slots: None,
        })
    }

    /// After a bodyless GET/HEAD failed to connect: wait for the exact generation to be
    /// reaped, then start a fresh worker. Never kills a healthy or newer generation.
    pub async fn recover_connect(&self, lease: &mut Lease) -> Result<()> {
        let rt = &lease.route.runtime;
        let mut slot = rt.worker.lock().await;
        if let Some(w) = slot.as_mut()
            && w.generation == lease.generation
        {
            let status = timeout(Duration::from_millis(750), w.child.wait())
                .await
                .context("worker has not exited")??;
            eprintln!("app {}: worker exited during connect: {status}", rt.id);
            self.note_exit(rt, w, status);
            *slot = None;
            rt.state.store(RT_STOPPED, Ordering::Release);
        }
        self.ensure_worker(&lease.route, &mut slot, StartReason::RequestRecovery)
            .await?;
        let worker = slot.as_ref().context("worker unavailable")?;
        lease.generation = worker.generation;
        lease.worker_gone = worker.sockets.subscribe();
        Ok(())
    }

    /// Always-on starts, idle stops and cleanup of dead or no-longer-routable workers.
    pub async fn reconcile_once(&self) {
        let routes = self.route_snapshot();
        for route in crate::platform::app_routes(&routes) {
            let rt = &route.runtime;
            // D30: an operation (activation, restart, mode change, deletion) owns the worker;
            // the reconciler never stops or starts one underneath it.
            let Ok(_op) = rt.op_lock.try_lock() else {
                continue;
            };
            let Ok(mut slot) = rt.worker.try_lock() else {
                continue;
            };
            if let Some(w) = slot.as_mut() {
                match w.child.try_wait() {
                    Ok(Some(status)) => {
                        self.note_exit(rt, w, status);
                        *slot = None;
                        rt.state.store(RT_STOPPED, Ordering::Release);
                    }
                    Ok(None) => {
                        // A worker that stayed up long enough has earned a clean slate.
                        if w.started.elapsed() >= STABLE_UPTIME {
                            rt.cooldown.lock().expect("cooldown").clear();
                        }
                        // D39: the broker thread exited under a still-running worker.
                        // Its listener is gone, so outbound connections fail closed;
                        // the worker is marked degraded and kept serving inbound
                        // traffic. It is not restarted for this, and a destination
                        // being unreachable never reaches this branch (that is a
                        // per-connection error in the broker, not a broker exit).
                        if let Some(reason) = w
                            .broker
                            .as_ref()
                            .filter(|_| w.egress)
                            .and_then(|b| b.failure_reason())
                        {
                            rt.egress_degraded.store(true, Ordering::Release);
                            if w.broker.as_ref().is_some_and(|b| b.take_failure_report()) {
                                self.log_event(
                                    &rt.id,
                                    Event::EgressBrokerFailed,
                                    Level::Warn,
                                    format!(
                                        "egress broker exited ({reason}); outbound connections now fail closed, the worker keeps serving inbound traffic and is not restarted (restart the app to restore outbound)"
                                    ),
                                    serde_json::json!({"reason": reason, "generation": w.generation}),
                                );
                            }
                        }
                        let due = rt
                            .cron
                            .lock()
                            .expect("cron")
                            .observed
                            .is_none_or(|t| t.elapsed() >= CRON_OBSERVE_EVERY);
                        if due {
                            let (version, tmp) = (w.version.clone(), w.tmp.clone());
                            self.collect_cron(rt, &version, &tmp).await;
                        }
                    }
                    Err(_) => continue,
                }
            }
            let routable = route.lifecycle == "deployed" && route.mode != Mode::Disabled;
            if !routable {
                if let Some(w) = slot.take() {
                    let why = if route.mode == Mode::Disabled {
                        "mode_disabled"
                    } else {
                        "not_routable"
                    };
                    self.stop_worker(rt, w, why).await;
                }
                continue;
            }
            if route.mode == Mode::AlwaysOn {
                rt.scheduled.store(false, Ordering::Release);
                if slot.is_none() && !rt.manually_stopped.load(Ordering::Acquire) {
                    // Errors are already counted (cooldown) or are a full host; try again later.
                    let _ = self
                        .ensure_worker(route, &mut slot, StartReason::AlwaysOn)
                        .await;
                }
                continue;
            }
            // D36: while the host setting `scheduled_jobs_may_sleep` is off
            // (the default), an on-demand app with known registered jobs is
            // kept awake so PocketBase can run them, and a fallback likewise;
            // with it on, the app may sleep and is woken shortly before a due
            // job instead. Either way a running job and the due window protect
            // it from idle stop and eviction, and the ordinary cap/cooldown
            // path starts it. A start made from the window is remembered for
            // the worker it starts, which then closes at the end of the window
            // instead of serving out a full idle timeout.
            let (window, keep_awake, running) =
                self.cron_plan(route, time::OffsetDateTime::now_utc());
            let wanted = window.is_some() || keep_awake;
            let scheduled = wanted || (running > 0 && slot.is_some());
            rt.scheduled.store(scheduled, Ordering::Release);
            if wanted && slot.is_none() {
                // D36: a start made from the wake window records that due minute
                // first, so the worker it starts is known to be a schedule start.
                // D55: the window start is a `cron_wake`; a keep-awake start
                // (sleep off, or the fallback) is a `cron_keep_awake`.
                rt.cron.lock().expect("cron").window_start = window;
                let reason = if window.is_some() {
                    StartReason::CronWake
                } else {
                    StartReason::CronKeepAwake
                };
                if let Err(e) = self.ensure_worker(route, &mut slot, reason).await {
                    self.note_wake_failure(route, window, &e);
                }
            } else if !scheduled
                && rt.inflight.load(Ordering::Acquire) == 0
                && let Some(w) = slot.take()
            {
                // D36: a worker started for a due minute closes as soon as that
                // minute's window has ended and no job is running (the markers
                // above were read this tick); every other worker keeps the
                // ordinary idle timeout.
                let may_close = self
                    .schedule_started_worker_may_close(route, time::OffsetDateTime::now_utc())
                    .is_some();
                let idle = || rt.last.lock().expect("last activity").elapsed() >= route.idle;
                if (may_close || idle()) && self.cron_still_idle(route, &w).await {
                    if may_close {
                        self.stop_worker(rt, w, "scheduled").await;
                        continue;
                    } else if idle() {
                        self.stop_worker(rt, w, "idle").await;
                        continue;
                    }
                }
                *slot = Some(w);
            }
        }
    }

    pub async fn reconcile_loop(self: Arc<Self>) {
        let mut tick = 0u64;
        while !self.stopping.load(Ordering::Acquire) {
            self.reconcile_once().await;
            if tick.is_multiple_of(10) {
                self.sample_resources(tick / 10).await;
            }
            if tick.is_multiple_of(150) {
                self.logs.sweep();
            }
            // D111: resume interrupted managed-access changes (every ~5 s, pending apps only).
            if tick.is_multiple_of(25) {
                crate::delegated::recover_managed_access(&self).await;
                // D130: operations that ended without recording their outcome.
                self.recover_stranded().await;
            }
            tick += 1;
            sleep(Duration::from_millis(200)).await;
        }
    }

    /// D35-D37: how this app's next worker is started.
    async fn worker_options(
        &self,
        id: &str,
        app_dir: &Path,
        release: &Path,
        version: &str,
    ) -> Result<WorkerOptions> {
        let idc = id.to_string();
        let (egress, lan, memory, mail) = self
            .db
            .run(move |c| {
                Ok::<_, rusqlite::Error>((
                    db::get_variable(c, &idc, "PLATFORM_EGRESS")?,
                    db::get_variable(c, &idc, "PLATFORM_LAN_EGRESS")?,
                    db::get_variable(c, &idc, "PLATFORM_MEMORY_LIMIT")?,
                    crate::mail::enabled(c, &idc)?,
                ))
            })
            .await?;
        // D47: the stock-shaped worker root; `--hooksDir` is its `pb_hooks`.
        let tmp = app_dir.join("tmp");
        let root = tmp.join(crate::cron::ROOT_DIR);
        let hooks = root.join("pb_hooks");
        let (release, data, platform) = (
            release.to_path_buf(),
            app_dir.join("pb_data"),
            self.paths.cron_hooks.clone(),
        );
        let stamp = format!("{version}\n{}", hook_stamp(&platform));
        let discovery = tokio::task::spawn_blocking(move || {
            // The pre-D47 composed copy (`tmp/hooks`) is no longer used by any worker.
            let _ = crate::release::remove_tree(&tmp.join("hooks"));
            let _ = std::fs::remove_file(tmp.join("hooks.stamp"));
            crate::cron::compose_root(&release, &data, &platform, &root, &stamp)
        })
        .await
        .context("composing the worker root")?
        .context("composing the worker's stock-shaped root")?;
        let (egress, lan) = effective_egress(egress.as_deref(), lan.as_deref());
        Ok(WorkerOptions {
            hooks,
            egress,
            lan,
            memory_limit: memory.and_then(|m| m.parse().ok()),
            public_url: self.public_url(id).await?,
            discovery,
            mail,
        })
    }

    /// D35: refused connections, at most one log entry a minute per app (with a count).
    /// `lan` only changes the wording: it says which destinations the policy allowed.
    fn egress_logger(&self, rt: &AppRuntime, lan: bool) -> crate::egress::OnBlock {
        let (logs, app, state) = (self.logs.clone(), rt.id.clone(), rt.egress_log.clone());
        Box::new(move |proto, dest| {
            let mut s = state.lock().expect("egress log");
            s.unreported += 1;
            if s.last
                .is_some_and(|t| t.elapsed() < Duration::from_secs(60))
            {
                return;
            }
            let count = std::mem::take(&mut s.unreported);
            s.last = Some(Instant::now());
            drop(s);
            let dest = dest
                .map(|d| d.to_string())
                .unwrap_or_else(|| "an unsupported address".into());
            let proto = match proto {
                crate::egress::Proto::Tcp => "tcp",
                crate::egress::Proto::Udp => "udp",
            };
            logs.lifecycle(
                &app,
                Level::Warn,
                format!(
                    "outbound {proto} connection to {dest} refused: only {} addresses and the DNS resolvers are reachable ({count} refused since the last entry)",
                    if lan { "public and private-network" } else { "public" }
                ),
                json!({"event": Event::EgressBlocked.as_str(), "protocol": proto, "destination": dest, "count": count}),
            );
        })
    }

    /// D36: record a discovery (memory and platform DB), unless it is unchanged.
    pub async fn record_cron(&self, id: &str, rt: &AppRuntime, d: crate::cron::Discovery) {
        {
            let mut c = rt.cron.lock().expect("cron");
            if c.discovery.as_ref() == Some(&d) {
                return;
            }
            c.discovery = Some(d.clone());
            c.due = None;
            // D40: a new release's wake record starts clean; the old one's stops tracking.
            if c.wake.as_ref().is_some_and(|w| w.version != d.version) {
                c.wake = None;
            }
        }
        let idc = id.to_string();
        if let Err(e) = self.db.run(move |c| db::put_cron(c, &idc, &d)).await {
            eprintln!("app {id}: storing the scheduled-job discovery: {e:#}");
        }
    }

    /// D36: read what the worker's hook reported: the jobs it has registered now.
    pub async fn collect_cron(&self, rt: &AppRuntime, version: &str, tmp: &Path) {
        let o = crate::cron::observe(tmp);
        let found = {
            let mut c = rt.cron.lock().expect("cron");
            c.running = o.running;
            c.observed = Some(Instant::now());
            let Some(first) = o.first else { return };
            crate::cron::Discovery::from_reports(version, &first, o.latest.as_deref())
        };
        let found = self.pin_cron_timezone(&rt.id, rt, found).await;
        self.record_cron(&rt.id, rt, found).await;
    }

    /// D141: apply the cron-timezone rule to a planned discovery. A release is immutable, so it
    /// is searched once per version.
    pub async fn pin_cron_timezone(
        &self,
        id: &str,
        rt: &AppRuntime,
        d: crate::cron::Discovery,
    ) -> crate::cron::Discovery {
        if d.status != crate::cron::Status::Scheduled {
            return d;
        }
        let cached = rt.cron.lock().expect("cron").timezone.clone();
        let sets = match cached {
            Some((version, sets)) if version == d.version => sets,
            _ => {
                let release = self.app_dir(id).join("releases").join(&d.version);
                let sets =
                    tokio::task::spawn_blocking(move || crate::cron::sets_timezone(&release))
                        .await
                        .unwrap_or(true);
                rt.cron.lock().expect("cron").timezone = Some((d.version.clone(), sets));
                sets
            }
        };
        d.pin_timezone(sets)
    }

    /// D36: the last look before an idle stop. A request makes the worker's hook publish the
    /// jobs registered right now (one added by a timer or goroutine since the last request is
    /// otherwise unseen for up to a minute); then the policy is judged again.
    async fn cron_still_idle(&self, route: &AppRoute, w: &Worker) -> bool {
        let rt = &route.runtime;
        let url = format!("http://127.0.0.1:{}/api/health", rt.port);
        // No answer: nothing newer to learn; the stop goes ahead on what was last reported.
        let _ = timeout(Duration::from_secs(1), self.client.get(&url).send()).await;
        self.collect_cron(rt, &w.version, &w.tmp).await;
        !self.cron_protected(route, time::OffsetDateTime::now_utc())
            && rt.inflight.load(Ordering::Acquire) == 0
    }

    /// D36: whether a running worker is protected from eviction right now,
    /// derived live from `cron_plan` — the single policy source for both the
    /// reconciler and eviction. With scheduled sleep off, a known schedule
    /// (or the fallback) for the active release keeps the app awake at every
    /// instant; with it on, only the fallback, the wake window, or a running
    /// job protect it. Unknown/`none` discovery and another release's
    /// schedule never protect. Judged from the discovery already recorded in
    /// `rt.cron`, so it takes effect immediately, independent of the next
    /// reconcile tick updating `rt.scheduled`.
    ///
    /// Closing a schedule-started worker is deliberately *not* part of this:
    /// eviction hands the slot to another app, and a worker that merely
    /// reached the end of its window may still be wanted by a request. Only
    /// `reconcile_once` closes it, and only with no request in flight.
    pub fn cron_protected(&self, route: &AppRoute, now: time::OffsetDateTime) -> bool {
        let (window, keep_awake, running) = self.cron_plan(route, now);
        window.is_some() || keep_awake || running > 0
    }

    /// The due minute of the wake window at `now`, advancing the stored due
    /// minute past a window that has ended (D36). A `keep_awake` plan plans no
    /// window, so a stale one never reads as open.
    fn window_at(
        &self,
        d: &crate::cron::Discovery,
        due: &mut Option<time::OffsetDateTime>,
        now: time::OffsetDateTime,
    ) -> Option<time::OffsetDateTime> {
        let hold = time::Duration::try_from(crate::cron::WAKE_HOLD).expect("hold");
        let lead = time::Duration::try_from(crate::cron::WAKE_LEAD).expect("lead");
        if due.is_none_or(|due| now > due + hold) {
            *due = d.next_due(now - hold);
        }
        due.filter(|due| now >= *due - lead && now <= *due + hold)
    }

    /// D36: the wake plan of one app at `now`: `(due minute if inside the wake
    /// window, keep-awake, running jobs)`.
    /// With scheduled sleep off, a known schedule (or the always-on fallback)
    /// is keep-awake and no window is planned; with it on, the wake-before-due
    /// window applies. Unknown/none never keep awake. `window_start` is the due
    /// minute that started the live worker: its window is still reported as
    /// open until it ends, so a schedule-started worker is never idle-stopped
    /// out of its own window.
    pub fn cron_plan(
        &self,
        route: &AppRoute,
        now: time::OffsetDateTime,
    ) -> (Option<time::OffsetDateTime>, bool, usize) {
        let mut c = route.runtime.cron.lock().expect("cron");
        let running = c.running;
        let Some(d) = c
            .discovery
            .clone()
            .filter(|d| route.active_version.as_deref() == Some(d.version.as_str()))
        else {
            c.due = None;
            return (None, false, running);
        };
        if !self.scheduled_jobs_may_sleep()
            && crate::cron::kept_awake_without_wake(Some(&d), route.active_version.as_deref())
        {
            c.due = None;
            return (None, true, running);
        }
        match d.status {
            crate::cron::Status::Fallback(_) => (None, true, running),
            crate::cron::Status::Scheduled => {
                let window = self.window_at(&d, &mut c.due, now);
                let held = c
                    .window_start
                    .filter(|due| !Self::schedule_window_ended(*due, now));
                (window.or(held), false, running)
            }
            _ => (None, false, running),
        }
    }

    /// D36: has the wake window of the due minute `due` ended at `now` (due +
    /// `WAKE_HOLD`, so a job that starts late in its minute is never cut off)?
    pub fn schedule_window_ended(due: time::OffsetDateTime, now: time::OffsetDateTime) -> bool {
        let hold = time::Duration::try_from(crate::cron::WAKE_HOLD).expect("hold");
        now > due + hold
    }

    /// D36: the due minute of the worker that may close now on the strength of
    /// its schedule alone, without waiting for `PLATFORM_IDLE_TIMEOUT` — it was
    /// started for `due`, that window has ended, and nothing it was started for
    /// is still running. `None` for any other worker, which keeps the ordinary
    /// idle timeout. A job registered late makes the app a fallback (`keep_awake`)
    /// while it is registered, and so also blocks this.
    pub fn schedule_started_worker_may_close(
        &self,
        route: &AppRoute,
        now: time::OffsetDateTime,
    ) -> Option<time::OffsetDateTime> {
        let (_, keep_awake, running) = self.cron_plan(route, now);
        let c = route.runtime.cron.lock().expect("cron");
        let due = c.window_start?;
        (!keep_awake && running == 0 && Self::schedule_window_ended(due, now)).then_some(due)
    }

    /// D36: the planned wake time for status (`next_wake_at`), on-demand apps
    /// only, and only when scheduled sleep is on. With it off there is no
    /// planned wake: a known-scheduled app is kept awake instead.
    pub fn next_wake(&self, route: &AppRoute) -> Option<time::OffsetDateTime> {
        if !self.scheduled_jobs_may_sleep()
            || route.mode != Mode::OnDemand
            || route.lifecycle != "deployed"
        {
            return None;
        }
        let (_, keep_awake, _) = self.cron_plan(route, time::OffsetDateTime::now_utc());
        if keep_awake {
            return None;
        }
        let lead = time::Duration::try_from(crate::cron::WAKE_LEAD).expect("lead");
        route
            .runtime
            .cron
            .lock()
            .expect("cron")
            .due
            .map(|d| d - lead)
    }

    /// D40: one report-only wake-monitor pass. For each on-demand app whose
    /// active release's discovery is `scheduled`, track the current due
    /// minute against the live generation's ready stamp and the run-marker
    /// count, and emit exactly one `app.cron_wake_late`/`app.cron_wake_missed`
    /// per due minute when the worker was not ready in time. This pass never
    /// starts, stops or pins a worker, never retries and never touches
    /// `PLATFORM_MODE` or the discovery status: the reconciler (sleep off:
    /// kept awake; sleep on: wake window), request wakes, caps and cooldowns
    /// keep their existing behaviour, and PocketBase still owns every job
    /// with no catch-up or replay. It awaits nothing per app, so a slow
    /// unrelated start/stop elsewhere cannot delay it.
    pub fn cron_monitor_once(&self, now: time::OffsetDateTime) {
        struct Hit {
            app: String,
            record: crate::cron::WakeRecord,
        }
        let hold = time::Duration::try_from(crate::cron::WAKE_HOLD).expect("hold");
        let mut hits: Vec<Hit> = Vec::new();
        for route in crate::platform::app_routes(&self.route_snapshot()) {
            if route.mode != Mode::OnDemand || route.lifecycle != "deployed" {
                continue;
            }
            let rt = &route.runtime;
            let mut hit = None;
            {
                let mut c = rt.cron.lock().expect("cron");
                let tracked = c.discovery.clone().filter(|d| {
                    d.status == crate::cron::Status::Scheduled
                        && route.active_version.as_deref() == Some(d.version.as_str())
                });
                let Some(d) = tracked else {
                    // Fallback/unknown/none or another release: nothing is
                    // tracked for this app (its last record is not carried
                    // across a release or a status change).
                    c.wake = None;
                    continue;
                };
                let ready_at = c
                    .ready
                    .as_ref()
                    .filter(|s| s.version == d.version)
                    .map(|s| s.at);
                let running = c.running;
                let needs_arm = match &c.wake {
                    None => true,
                    Some(w) => {
                        w.version != d.version
                            || (w.outcome.terminal() && now > w.due + hold)
                            // A still-pending record must track the discovery's
                            // current due minute: a changed schedule re-arms it (a
                            // far-future stale due is judged from `now`), while a
                            // matching due is left alone so ready/outcome are not
                            // reset. A minute that passes unsettled classifies as
                            // Missed (terminal) and re-arms after due + hold.
                            || (!w.outcome.terminal()
                                && d.next_due(w.due.min(now) - hold) != Some(w.due))
                    }
                };
                if needs_arm {
                    c.wake = d
                        .next_due(now - hold)
                        .map(|due| crate::cron::WakeRecord::new(d.version.clone(), due));
                }
                let Some(w) = c.wake.as_mut() else {
                    continue;
                };
                let was = w.outcome;
                if !w.outcome.terminal() {
                    // Only the live stamp counts until the outcome settles:
                    // a worker that died before the due minute had its stamp
                    // cleared by the exit/stop path, so it cannot pass here.
                    w.ready_at = ready_at;
                }
                w.outcome =
                    crate::cron::classify_wake(w.due, w.ready_at, now, crate::cron::WAKE_HOLD);
                w.execution = crate::cron::execution_after(w.execution, running);
                if matches!(
                    w.outcome,
                    crate::cron::WakeOutcome::Late | crate::cron::WakeOutcome::Missed
                ) && was != w.outcome
                {
                    hit = Some(Hit {
                        app: rt.id.clone(),
                        record: w.clone(),
                    });
                }
            }
            if let Some(h) = hit {
                hits.push(h);
            }
        }
        for h in hits {
            let record = &h.record;
            let (event, what) = match record.outcome {
                crate::cron::WakeOutcome::Late => (
                    Event::CronWakeLate,
                    "scheduled worker became ready after its due minute; a job due then cannot run in that worker and PocketBase does not catch up",
                ),
                crate::cron::WakeOutcome::Missed => (
                    Event::CronWakeMissed,
                    "scheduled worker was not ready by its due minute plus the hold; a job due then may not run and PocketBase does not catch up",
                ),
                _ => continue,
            };
            self.log_event(
                &h.app,
                event,
                Level::Warn,
                format!(
                    "{what}: due {}, ready {}, lead {} s",
                    crate::db::fmt(record.due),
                    record
                        .ready_at
                        .map(crate::db::fmt)
                        .unwrap_or_else(|| "never".into()),
                    record
                        .lead_seconds()
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| "-".into()),
                ),
                json!({
                    "due_at": crate::db::fmt(record.due),
                    "ready_at": record.ready_at.map(crate::db::fmt),
                    "lead_seconds": record.lead_seconds(),
                    "outcome": record.outcome.as_str(),
                    "execution": record.execution.as_str(),
                    "version": record.version,
                }),
            );
        }
    }

    /// D40: the monitor loop, alongside `reconcile_loop` (spawned and aborted
    /// with it in `main`). Observation only — see `cron_monitor_once`.
    pub async fn cron_monitor_loop(self: Arc<Self>) {
        while !self.stopping.load(Ordering::Acquire) {
            self.cron_monitor_once(time::OffsetDateTime::now_utc());
            sleep(Duration::from_millis(200)).await;
        }
    }

    /// D36: a wake that could not start the worker is logged once per due minute.
    fn note_wake_failure(
        &self,
        route: &AppRoute,
        window: Option<time::OffsetDateTime>,
        e: &anyhow::Error,
    ) {
        let rt = &route.runtime;
        {
            let mut c = rt.cron.lock().expect("cron");
            let repeat = c.wake_failure_logged.is_some_and(|(due, at)| {
                due == window && (window.is_some() || at.elapsed() < Duration::from_secs(600))
            });
            if repeat {
                return;
            }
            c.wake_failure_logged = Some((window, Instant::now()));
        }
        let due = window.map(crate::db::fmt);
        // Sleep on: a timed wake failed. Sleep off: the keep-awake start
        // failed. Same event and once-per-window suppression either way (D36).
        let what = if self.scheduled_jobs_may_sleep() {
            "scheduled-job wake could not start the worker"
        } else {
            "scheduled-job keep-awake could not start the worker"
        };
        self.log_event(
            &rt.id,
            Event::CronWakeFailed,
            Level::Warn,
            format!("{what}: {e:#}; a job due now may not run"),
            json!({"due_at": due, "reason": format!("{e:#}")}),
        );
    }

    /// D37: terminate a worker over a reactive limit: log, stop at once, cooldown. A wake is
    /// allowed after the cooldown; nothing is disabled.
    pub async fn terminate_for_limit(
        &self,
        rt: &AppRuntime,
        worker: Worker,
        resource: &'static str,
        message: String,
        fields: serde_json::Value,
    ) {
        let Worker {
            mut child,
            capacity,
            started,
            generation,
            ..
        } = worker;
        rt.state.store(RT_STOPPING, Ordering::Release);
        let _ = child.kill().await;
        let _ = child.wait().await;
        rt.state.store(RT_STOPPED, Ordering::Release);
        *rt.started.lock().expect("started") = None;
        rt.egress_degraded.store(false, Ordering::Release);
        rt.cron.lock().expect("cron").running = 0;
        rt.cron.lock().expect("cron").ready = None;
        rt.cron.lock().expect("cron").window_start = None;
        drop(capacity);
        let mut fields = fields;
        fields["resource"] = resource.into();
        fields["enforcement"] = "reactive".into();
        fields["reason"] = format!("{resource}_limit").into();
        self.log_event(
            &rt.id,
            Event::ResourceLimitExceeded,
            Level::Error,
            message,
            fields,
        );
        self.log_event(
            &rt.id,
            Event::WorkerStopped,
            Level::Info,
            format!("worker stopped ({resource}_limit)"),
            json!({"reason": format!("{resource}_limit"), "uptime_seconds": started.elapsed().as_secs(), "generation": generation}),
        );
        self.note_start_failure(rt);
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
        futures_util::future::join_all(runtimes.into_iter().map(|rt| async move {
            rt.stop_preview(&self.hostlog, "shutdown").await;
            let mut slot = rt.worker.lock().await;
            if let Some(w) = slot.take() {
                self.stop_worker(&rt, w, "shutdown").await;
            }
        }))
        .await;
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
            rt.stop_preview(&self.hostlog, "app_deleted").await;
            let worker = rt.worker.lock().await.take();
            if let Some(w) = worker {
                self.stop_worker(rt, w, "deleted").await;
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
        // D59: this app's backup archives live outside its directory; remove them with it.
        if let Err(e) = tokio::task::spawn_blocking({
            let dir = self.backups.root.join(id);
            move || crate::release::remove_tree(&dir)
        })
        .await
        .expect("backup removal")
        {
            eprintln!("deletion of {id}: backup archives: {e}");
            // D16: report incomplete file cleanup. Keep retiring the app so
            // the startup archive sweep can retry without blocking other apps.
            remaining.push("backup_archives");
        }
        let idc = id.to_string();
        // No reuse until the writer closes the old directory's handles.
        let logs = self.logs.clone();
        let old_id = id.to_string();
        if !matches!(
            tokio::task::spawn_blocking(move || logs.retire_blocking(&old_id)).await,
            Ok(Ok(()))
        ) {
            return Err(self.incomplete(id, vec!["database_rows", "files"]));
        }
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
        }
        if !remaining.is_empty() {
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
            // D130: it stays `deleting` and the next start tries again.
            if let Err(e) = self.finish_deletion(&id).await {
                eprintln!("deletion of {id} is still unfinished: {}", e.message);
            }
        }
        for entry in std::fs::read_dir(&self.paths.apps)? {
            let entry = entry?;
            if entry.file_name().to_string_lossy().starts_with(".deleted-") {
                eprintln!("removing leftover {}", entry.file_name().to_string_lossy());
                // D91: a leftover that cannot go must not keep every other app down.
                if let Err(e) = crate::release::remove_tree(&entry.path()) {
                    eprintln!(
                        "leftover {} stays: {e}",
                        entry.file_name().to_string_lossy()
                    );
                }
            }
        }
        // D59: roll an interrupted restore back to its previous data before the generic
        // intent recovery clears the record, then sweep incomplete backup writes.
        let held = self.recover_backups().await?;
        self.recover_operations(held).await?;
        self.sweep_release_debris().await?;
        Ok(())
    }

    // ------------------------------------------------------------ creation

    pub fn create_app_dirs(&self, id: &str, uid: u32) -> std::io::Result<()> {
        let root = self.app_dir(id);
        let mut b = std::fs::DirBuilder::new();
        b.mode(0o700);
        b.create(&root)?;
        for sub in ["pb_data", "releases", "logs", "tmp"] {
            b.create(root.join(sub))?;
        }
        // D49: the per-app ownership layout (pb_data and tmp/worker to the app identity).
        if self.isolation.identities {
            crate::isolation::prepare_app_tree(&root, uid)?;
        }
        Ok(())
    }

    /// D49: the app's own identity. Fails closed when the row has none yet (rows are
    /// assigned one at startup) or it is outside the app range.
    pub async fn app_uid(&self, id: &str) -> Result<u32> {
        let idc = id.to_string();
        let row = self.db.run(move |c| db::get_app(c, &idc)).await?;
        match row.and_then(|r| r.uid) {
            Some(uid) if crate::isolation::is_app_id(uid) => Ok(uid),
            _ => anyhow::bail!(
                "the app has no isolation identity (restart the gateway to assign one)"
            ),
        }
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
const PROVISION_STDERR_LIMIT: usize = 1024;

async fn drain_provision_stderr(
    mut stderr: tokio::process::ChildStderr,
    excerpt: &mut Vec<u8>,
) -> std::io::Result<()> {
    let mut buffer = [0; 4096];
    loop {
        let n = stderr.read(&mut buffer).await?;
        if n == 0 {
            return Ok(());
        }
        // Keep draining even after the excerpt is full so the pipe cannot block the child.
        let room = PROVISION_STDERR_LIMIT.saturating_sub(excerpt.len());
        excerpt.extend_from_slice(&buffer[..n.min(room)]);
    }
}

impl Provision for Sandboxed {
    fn provision<'a>(
        &'a self,
        p: &'a Platform,
        req: ProvisionRequest<'a>,
    ) -> BoxFuture<'a, Result<(), ProvisionError>> {
        Box::pin(async move {
            provision_superuser(
                p,
                req.app_id,
                req.uid,
                req.pocketbase,
                &p.app_dir(req.app_id),
                Some((req.email, req.password)),
                false,
            )
            .await
        })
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

pub(crate) async fn provision_superuser(
    p: &Platform,
    id: &str,
    uid: u32,
    pocketbase: &str,
    app_dir: &Path,
    credentials: Option<(&str, &str)>,
    importing: bool,
) -> Result<(), ProvisionError> {
    let payload = match credentials {
        Some((email, password)) => {
            json!({"email": email, "password": password, "importing": importing})
        }
        None => json!({"importing": importing}),
    };
    run_provision(
        p,
        id,
        uid,
        pocketbase,
        app_dir,
        payload,
        importing,
        None,
        credentials.map(|(_, password)| password),
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn provision_additional_superuser(
    p: &Platform,
    id: &str,
    uid: u32,
    pocketbase: &str,
    app_dir: &Path,
    email: &str,
    password: &str,
    settings_key: Option<&str>,
) -> Result<(), ProvisionError> {
    run_provision(
        p,
        id,
        uid,
        pocketbase,
        app_dir,
        json!({"email": email, "password": password, "importing": true}),
        true,
        None,
        Some(password),
        settings_key,
    )
    .await
}

pub(crate) async fn provision_managed(
    p: &Platform,
    id: &str,
    uid: u32,
    pocketbase: &str,
    app_dir: &Path,
    payload: serde_json::Value,
    settings_key: Option<&str>,
) -> Result<(), ProvisionError> {
    run_provision(
        p,
        id,
        uid,
        pocketbase,
        app_dir,
        payload,
        true,
        None,
        None,
        settings_key,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_provision(
    p: &Platform,
    id: &str,
    uid: u32,
    pocketbase: &str,
    app_dir: &Path,
    request: serde_json::Value,
    importing: bool,
    probe: Option<&Path>,
    password: Option<&str>,
    settings_key: Option<&str>,
) -> Result<(), ProvisionError> {
    use std::io::Write;
    let fail = |m: &str| ProvisionError::Failed(m.to_string());
    // D84: provisioning runs the same pinned runtime the app's worker will run.
    let active = if probe.is_none() && app_dir == p.app_dir(id) {
        p.route_for_app(id)
            .await
            .and_then(|route| route.active_version.clone())
    } else {
        None
    };
    let selected = if let Some(path) = probe {
        Ok(crate::custom::Binary(path.to_owned(), false))
    } else if let Some(version) = active {
        p.check_runtime(id, &version).await
    } else {
        p.ensure_runtime(pocketbase)
            .await
            .map(|path| crate::custom::Binary(path, false))
    };
    let binary = selected.map_err(|e| {
        eprintln!("provisioning {id}: {e:#}");
        fail("the app's PocketBase runtime is not available")
    })?;
    // D49: the provisioning step runs as the app's identity in the app's (or the staged
    // tree's) private worker tmp; its pb_data is handed to that identity first.
    let (data, tmp) = (app_dir.join("pb_data"), app_dir.join("tmp").join("worker"));
    if p.isolation.identities {
        let (apps, dir, data, uid2) = (
            p.paths.apps.clone(),
            app_dir.to_path_buf(),
            data.clone(),
            uid,
        );
        let prepared = tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            std::fs::create_dir_all(dir.join("tmp"))?;
            crate::isolation::gate_path(&apps, &dir.join("tmp"), uid2)?;
            crate::isolation::own_tree(&data, uid2)?;
            crate::isolation::worker_tmp(&dir, uid2).map(|_| ())
        })
        .await
        .map_err(std::io::Error::other)
        .and_then(|r| r);
        if let Err(e) = prepared {
            eprintln!("provisioning {id}: preparing the app identity's directories: {e}");
            return Err(fail("could not prepare the app's directories"));
        }
    } else if let Err(e) = std::fs::create_dir_all(&tmp) {
        eprintln!("provisioning {id}: tmp: {e}");
        return Err(fail("could not prepare the app's directories"));
    }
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
                id,
                std::io::Error::last_os_error()
            );
            return Err(fail("could not create the provisioning channel"));
        }
        if p.isolation.identities && unsafe { libc::chown(c.as_ptr(), uid, uid) } != 0 {
            eprintln!(
                "provisioning {}: chown FIFO: {}",
                id,
                std::io::Error::last_os_error()
            );
            let _ = std::fs::remove_file(&fifo);
            return Err(fail("could not create the provisioning channel"));
        }
    }
    let mut command = Command::new(&p.paths.launcher);
    // D49: the provisioning step runs PocketBase too, so it gets the app identity as well.
    unsafe {
        command.pre_exec(move || crate::isolation::become_app(uid));
    }
    command.env_clear();
    if let Some(key) = settings_key {
        command.env(crate::delegated::SETTINGS_ENV, key);
    }
    let mut child = match command
        .arg("provision")
        .arg(&binary.0)
        .arg(&data)
        .arg(&tmp)
        .arg(&p.paths.provision_hooks)
        .arg(&p.paths.provision_migrations)
        .arg(if p.isolation.landlock { "on" } else { "off" })
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            cleanup();
            eprintln!("provisioning {}: spawn launcher: {e}", id);
            return Err(fail("could not start the provisioning step"));
        }
    };
    let started = Instant::now();
    let deadline = started + PROVISION_DEADLINE;
    let timed_out = |stage| {
        format!(
            "timed out during {stage} after {} ms",
            started.elapsed().as_millis()
        )
    };
    let payload = zeroize::Zeroizing::new(serde_json::to_vec(&request).expect("json"));
    drop(request);
    let stderr = child.stderr.take().expect("piped launcher stderr");
    let mut excerpt = Vec::new();
    let mut space_error = None;
    let ((exchange, observed_status, termination), capture_complete) = {
        let mut exchange = async |child: &mut tokio::process::Child| {
            let mut writer = loop {
                if Instant::now() >= deadline {
                    return Err(timed_out("FIFO open"));
                }
                match fifo_open_nonblocking(&fifo) {
                    Ok(f) => break f,
                    Err(e) if e.raw_os_error() == Some(libc::ENXIO) => match child.try_wait() {
                        Ok(Some(_)) => return Err(format!("exited before opening FIFO: {e}")),
                        Err(e) => return Err(format!("check launcher during FIFO open: {e}")),
                        Ok(None) => sleep(Duration::from_millis(20)).await,
                    },
                    Err(e) => return Err(format!("open FIFO: {e}")),
                }
            };
            if Instant::now() >= deadline {
                return Err(timed_out("FIFO write"));
            }
            writer
                .write_all(&payload)
                .map_err(|e| format!("write FIFO: {e}"))?;
            drop(writer);

            let wait = async {
                if !importing {
                    return Ok(child.wait().await);
                }
                loop {
                    p.check_space(0)?;
                    tokio::select! {
                        result = child.wait() => return Ok(result),
                        _ = sleep(Duration::from_millis(25)) => {}
                    }
                }
            };
            match timeout(deadline.saturating_duration_since(Instant::now()), wait).await {
                Ok(Ok(result)) => result.map_err(|e| format!("wait for launcher: {e}")),
                Ok(Err(e)) => {
                    space_error = Some(e);
                    Err("storage check failed while waiting for launcher".into())
                }
                Err(_) => Err(timed_out("launcher wait")),
            }
        };
        // Drain concurrently and allow a short grace period to read buffered stderr after
        // an exit or kill. Keep the drain in this task so cancellation closes the pipe.
        let run = async {
            let exchange = exchange(&mut child).await;
            let mut termination = String::new();
            let observed_status = match &exchange {
                Ok(status) => Some(*status),
                Err(_) => match child.try_wait() {
                    Ok(Some(status)) => Some(status),
                    _ => match child.kill().await {
                        Ok(()) => {
                            termination = "; killed".into();
                            child.try_wait().ok().flatten()
                        }
                        Err(e) => {
                            termination = format!("; kill failed: {e}");
                            None
                        }
                    },
                },
            };
            (exchange, observed_status, termination)
        };
        let drain = drain_provision_stderr(stderr, &mut excerpt);
        tokio::pin!(run, drain);
        tokio::select! {
            result = &mut run => (result, matches!(timeout(Duration::from_millis(250), &mut drain).await, Ok(Ok(())))),
            result = &mut drain => (run.await, result.is_ok()),
        }
    };
    let result = {
        use std::io::Read;
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&result_file)
            .ok()
            .and_then(|file| {
                if !file.metadata().ok()?.is_file() {
                    return None;
                }
                let mut bytes = Vec::new();
                file.take(4097).read_to_end(&mut bytes).ok()?;
                Some(bytes)
            })
    }
    .and_then(|b| (b.len() <= 4096).then_some(b))
    .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
    cleanup();
    let outcome = if let Some(e) = space_error {
        Err(ProvisionError::Storage(e))
    } else {
        match (exchange.as_ref().ok(), result) {
            (Some(s), Some(r))
                if s.success()
                    && r["ok"] == true
                    && (r["removed"].is_boolean()
                        || r["count"]
                            .as_u64()
                            .is_some_and(|n| if importing { n > 0 } else { n == 1 })) =>
            {
                Ok(())
            }
            (_, Some(r)) if importing && r["code"] == "superuser_exists" => {
                Err(ProvisionError::Exists)
            }
            (_, Some(r)) if r["code"] == "managed_identity_drift" => Err(ProvisionError::Drift),
            (_, Some(r)) if importing && r["code"] == "superuser_required" => {
                Err(ProvisionError::Required)
            }
            (_, Some(r)) if r["ok"] == false => {
                let mut message = r["message"]
                    .as_str()
                    .unwrap_or("superuser rejected")
                    .to_string();
                if importing
                    || password.is_some_and(|password| message.contains(password))
                    || message.len() > 512
                {
                    message = "superuser rejected".into();
                }
                Err(ProvisionError::Rejected(message))
            }
            _ => Err(fail("the provisioning step did not complete")),
        }
    };
    if outcome.is_err() {
        let status = observed_status.map_or_else(|| "no exit status".into(), |s| s.to_string());
        let reason = match &exchange {
            Err(reason) => reason,
            Ok(s) if !s.success() => "launcher exited unsuccessfully",
            Ok(_) => "provisioning result missing, invalid, or rejected",
        };
        let secrets: Vec<_> = [password, settings_key]
            .into_iter()
            .flatten()
            .filter(|s| !s.is_empty())
            .map(str::as_bytes)
            .collect();
        let truncated = excerpt.len() == PROVISION_STDERR_LIMIT || !capture_complete;
        let stderr = redact(&scrub(&excerpt, &secrets, false, truncated))
            .split(|c: char| c.is_control() || c.is_whitespace())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let stderr = if stderr.is_empty() {
            "(empty)"
        } else {
            &stderr
        };
        let suffix = if truncated {
            " [excerpt capped or incomplete]"
        } else {
            ""
        };
        eprintln!(
            "provisioning {id}: {reason}{termination}; launcher {status}; stderr: {stderr}{suffix}"
        );
    }
    outcome
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_egress_setting_combination_resolves_fail_closed() {
        use super::effective_egress as e;
        let values = [
            None,
            Some("off"),
            Some("on"),
            Some("ON"),
            Some("yes"),
            Some(""),
        ];
        for egress in values {
            for lan in values {
                let (want_egress, want_lan) = (
                    egress == Some("on"),
                    egress == Some("on") && lan == Some("on"),
                );
                assert_eq!(
                    e(egress, lan),
                    (want_egress, want_lan),
                    "{egress:?} {lan:?}"
                );
                assert!(
                    !e(egress, lan).1 || e(egress, lan).0,
                    "LAN never without egress"
                );
            }
        }
        assert_eq!(e(None, None), (false, false), "default is closed");
        assert_eq!(
            e(Some("off"), Some("on")),
            (false, false),
            "stored grant is dormant"
        );
        assert_eq!(
            e(Some("on"), None),
            (true, false),
            "egress alone is public only"
        );
        assert_eq!(e(Some("on"), Some("on")), (true, true));
    }

    #[test]
    fn failure_text_loses_directories_and_keeps_the_rest() {
        use super::without_paths as w;
        assert_eq!(
            w("/data/apps/a1/releases/1.0.0/pb_hooks: not a real directory"),
            ".../pb_hooks: not a real directory"
        );
        assert_eq!(
            w("symlink in directory path: /data/apps/a1/tmp (x)"),
            "symlink in directory path: .../tmp (x)"
        );
        assert_eq!(
            w(
                "ReferenceError at \"/data/apps/a1/releases/2/pb_hooks/main.pb.js:3:5\"; see /usr/local/bin/pocketbase."
            ),
            "ReferenceError at \".../main.pb.js:3:5\"; see .../pocketbase."
        );
        // Prose, URLs and one-segment names are not paths.
        let plain = "needs PocketBase 0.39.0 and/or http://127.0.0.1:8090/api/health (D9) /tmp";
        assert_eq!(w(plain), plain);
        assert_eq!(w("/a//b"), ".../b");
    }

    #[test]
    fn the_public_url_is_https_plus_the_one_primary_and_fails_closed() {
        // D72: only the primary, lowercase, no port; empty when there is not exactly one
        // primary or the name is not a plain hostname.
        let row = |h: &str, primary: bool| db::HostnameRow {
            hostname: h.into(),
            kind: "custom".into(),
            primary,
        };
        let url = |v: &[db::HostnameRow]| primary_public_url(v);
        assert_eq!(
            url(&[
                row("a.example.test", false),
                row("Scouts.Example.Test", true)
            ]),
            "https://scouts.example.test"
        );
        assert_eq!(url(&[]), "");
        assert_eq!(url(&[row("a.example.test", false)]), "");
        assert_eq!(url(&[row("a.test", true), row("b.test", true)]), "");
        for bad in [
            "",
            "a.test:8443",
            "a.test/",
            "a b.test",
            "a..test",
            "-a.test",
            "a.test.",
            "a@b.test",
        ] {
            assert_eq!(url(&[row(bad, true)]), "", "{bad:?}");
        }
    }

    #[test]
    fn the_worker_address_channel_is_added_at_launch_and_wins_over_a_same_named_variable() {
        // D43: applied to every start, so the channel is present whatever the app's variables
        // are; a stored variable of the same name can never replace it, in any spelling.
        let env = worker_address_env(vec![
            ("NOTES_GREETING".into(), "hi".into()),
            ("Remote-Address".into(), "203.0.113.9".into()),
            ("remote-address".into(), "198.51.100.1".into()),
        ]);
        let channel: Vec<_> = env
            .iter()
            .filter(|(k, _)| k == WORKER_ADDRESS_ENV)
            .collect();
        assert_eq!(
            channel,
            [&(
                WORKER_ADDRESS_ENV.to_string(),
                crate::access::WORKER_ADDRESS_HEADER.to_string()
            )]
        );
        assert!(env.iter().any(|(k, v)| k == "NOTES_GREETING" && v == "hi"));
        // Idempotent: applying it twice changes nothing.
        let again = worker_address_env(env.clone());
        assert_eq!(again, env);
    }

    /// D55: the start-reason vocabulary is a published log contract, like the
    /// D34 event names — every value is documented and none repeats.
    #[test]
    fn start_reasons_are_stable_and_documented() {
        let decisions = include_str!("../docs/internals/contract-decisions.md");
        let mut seen = std::collections::HashSet::new();
        for r in StartReason::ALL {
            assert!(seen.insert(r.as_str()), "duplicate {}", r.as_str());
            assert!(
                decisions.contains(&format!("`{}`", r.as_str())),
                "{} is not documented in D55",
                r.as_str()
            );
        }
    }

    #[test]
    fn runtime_compatibility_is_exact_for_the_one_bundled_version() {
        use Compatibility::*;
        // The supported form, and the same version in its documented normalised spellings.
        for ok in ["0.43.1", " v0.43.1 ", "v0.43.1", "\t0.43.1\n"] {
            assert_eq!(runtime_compatibility(ok, "0.43.1"), Supported, "{ok:?}");
        }
        // Anything else is refused: no ranges, no pre-releases, no near misses, no wildcards.
        for bad in [
            "0.43.0",
            "0.43.2",
            "0.41",
            "0",
            "0.4",
            ">=0.43",
            "^0.43.1",
            "~0.43.1",
            "0.43.*",
            "*",
            "",
            "v",
            "0.43.1.0",
            "0.43.1-rc1",
            "vv0.43.1",
            "0.43.1 0.43.1",
            "latest",
        ] {
            assert_eq!(
                runtime_compatibility(bad, "0.43.1"),
                Incompatible {
                    required: bad.chars().take(64).collect()
                },
                "{bad:?}"
            );
        }
        // A long declaration is truncated in the reported detail, never echoed whole.
        let long = "1".repeat(200);
        assert_eq!(
            runtime_compatibility(&long, "0.43.1"),
            Incompatible {
                required: "1".repeat(64)
            }
        );
    }

    use super::*;

    #[test]
    fn out_of_memory_is_seen_across_chunks_and_after_a_long_dump() {
        let mut o = Output::default();
        o.push(b"booting\nfatal error: runtime: out o");
        assert!(!o.out_of_memory);
        o.push(b"f memory\n");
        o.push(&vec![b'g'; 100_000]);
        assert!(o.out_of_memory, "a split message still counts");
        let mut quiet = Output::default();
        quiet.push(b"memory is fine; out of");
        quiet.push(b" order");
        assert!(!quiet.out_of_memory);
    }

    #[test]
    fn readiness_always_requires_the_socket_broker_signal() {
        use crate::egress::{BrokerHandle, BrokerState};
        let ready = BrokerHandle::synthetic(BrokerState::Ready, None);
        let starting = BrokerHandle::synthetic(BrokerState::Starting, None);
        let failed =
            BrokerHandle::synthetic(BrokerState::Failed, Some("synthetic broker failure".into()));
        // D49: every worker's bind is brokered, egress on or off; only the positive signal counts.
        assert!(broker_ready(Some(&ready)));
        assert!(!broker_ready(None), "no handle, no readiness");
        assert!(!broker_ready(Some(&starting)), "not yet signaled");
        assert!(!broker_ready(Some(&failed)));
        assert_eq!(
            broker_failure(Some(&failed)),
            Some("synthetic broker failure".into())
        );
        assert_eq!(broker_failure(Some(&starting)), None);
        assert_eq!(broker_failure(Some(&ready)), None);
    }

    #[test]
    fn key_tokens_are_redacted_for_current_and_legacy_prefixes() {
        let body = "a".repeat(43);
        let current = format!("{}_{}", crate::naming::KEY_TOKEN_PREFIX, body);
        let legacy = format!("{}_{}", crate::naming::LEGACY_KEY_TOKEN_PREFIXES[0], body);
        // D115: both prefixes are masked, and short non-tokens are left alone.
        let got = redact(&format!("old {legacy} mid {current} end"));
        assert_eq!(got, "old [redacted] mid [redacted] end");
        assert_eq!(
            redact(&format!(
                "{}_short",
                crate::naming::LEGACY_KEY_TOKEN_PREFIXES[0]
            )),
            format!("{}_short", crate::naming::LEGACY_KEY_TOKEN_PREFIXES[0])
        );
    }

    #[test]
    fn output_excerpts_never_contain_a_secret_or_a_cut_fragment_of_one() {
        let secret = "S3CRET-0123456789-abcdefghij".to_string();
        let secrets = [secret.clone()];
        // Short output: whole secrets are replaced, installer tokens redacted.
        let mut o = Output::default();
        o.push(format!("boot {secret} ok /_/#/pbinstall/eyJabc.def done").as_bytes());
        let s = o.summary(&secrets);
        assert_eq!(s, "boot [secret] ok /_/#/pbinstall/[redacted] done");
        // ASCII case is not significant: an echo in other capitals, and a differently-cased
        // fragment at either excerpt cut, are masked too (D31).
        let mut upper = Output::default();
        upper.push(format!("boot {} ok", secret.to_ascii_uppercase()).as_bytes());
        assert_eq!(upper.summary(&secrets), "boot [secret] ok");
        assert_eq!(
            scrub(
                b"using HUNTER2-SECRET now",
                &[b"hunter2-secret"],
                false,
                false
            ),
            "using [secret] now"
        );
        assert_eq!(
            scrub(
                b"TER2-0123456789 tail",
                &[b"hunter2-0123456789"],
                true,
                false
            ),
            "[secret] tail"
        );
        assert_eq!(
            scrub(b"head HUNTER2-0123", &[b"hunter2-0123abcd"], false, true),
            "head [secret]"
        );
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

    #[test]
    fn a_worker_holding_only_streams_is_evictable_after_a_grace_period() {
        // D91: one anonymous stream per app must not pin the whole worker cap.
        let rt = AppRuntime::new("a1", 20001);
        assert!(!Platform::evictable_idle(&rt, Duration::ZERO));
        assert!(Platform::evictable_idle(&rt, MIN_EVICT_IDLE));
        // A stream: in flight, but not an ordinary request.
        rt.inflight.store(1, Ordering::Release);
        assert!(!Platform::evictable_idle(&rt, MIN_EVICT_IDLE));
        assert!(Platform::evictable_idle(&rt, STREAM_EVICT_IDLE));
        // An ordinary request in flight always protects the worker.
        rt.ordinary_inflight.store(1, Ordering::Release);
        assert!(!Platform::evictable_idle(&rt, STREAM_EVICT_IDLE * 10));
    }
}
