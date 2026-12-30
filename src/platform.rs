//! Shared state of the running gateway: configuration, the platform DB, the routing
//! table and the per-app runtime handles.

use crate::{
    config::Config,
    crypto::Crypto,
    db::{self, Db},
    error::ApiError,
};
use anyhow::{Context, Result, ensure};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    os::fd::AsRawFd,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex as StdMutex, RwLock,
        atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    process::Child,
    sync::{Mutex, OwnedSemaphorePermit, Semaphore},
};

pub const DEFAULT_IDLE_SECONDS: u64 = 300;
/// D30: ordinary response deadline, `PLATFORM_EXEC_TIMEOUT`.
pub const DEFAULT_EXEC_SECONDS: u64 = 30;
pub const MAX_EXEC_SECONDS: u64 = 600;
/// D121: ordinary app requests one app may have in flight, and the most the whole gateway may.
pub const APP_REQUESTS: usize = 128;
pub const HOST_REQUESTS: usize = 1024;
/// D121: how long a request waits for a free slot before it is refused `503 capacity`.
pub const SLOT_WAIT: Duration = Duration::from_secs(5);
/// D91: open realtime streams one app may hold.
pub const APP_STREAMS: usize = 128;
/// D91: eviction treats a worker that holds only streams as idle once its last request
/// ended this long ago.
pub const STREAM_EVICT_IDLE: Duration = Duration::from_secs(60);
/// D91: raise the soft open-file limit to the hard one (a container inherits the daemon's
/// soft limit, often 1024) and return what the gateway ends up with.
pub fn raise_nofile() -> u64 {
    let mut lim = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: plain getrlimit/setrlimit on a local struct.
    unsafe {
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut lim) != 0 {
            return 1024;
        }
        if lim.rlim_cur < lim.rlim_max {
            let wanted = libc::rlimit {
                rlim_cur: lim.rlim_max.min(1 << 20),
                rlim_max: lim.rlim_max,
            };
            if libc::setrlimit(libc::RLIMIT_NOFILE, &wanted) == 0 {
                lim = wanted;
            }
        }
    }
    lim.rlim_cur
}

/// D91: how many realtime streams the gateway holds at once. Each costs two descriptors
/// (client and worker side); a quarter of the limit is kept for everything else.
pub fn stream_budget(nofile: u64) -> usize {
    ((nofile.saturating_sub(256)) / 2).clamp(16, 512) as usize
}

/// D121: how many ordinary requests the gateway holds at once. Each costs two descriptors, so a
/// host with a very low open-file limit gets fewer, never less than one app's worth.
pub fn request_budget(nofile: u64) -> usize {
    (nofile / 8).clamp(APP_REQUESTS as u64, HOST_REQUESTS as u64) as usize
}

/// D121: one app slot and one gateway slot, waiting at most `SLOT_WAIT` for both. The app's own
/// slot comes first, so requests queueing for one busy app never hold gateway slots that other
/// apps could use. `Err` names what stayed full.
pub async fn request_slots(
    app: &Arc<Semaphore>,
    host: &Arc<Semaphore>,
) -> Result<(OwnedSemaphorePermit, OwnedSemaphorePermit), &'static str> {
    let deadline = tokio::time::Instant::now() + SLOT_WAIT;
    let wait = |s: &Arc<Semaphore>| tokio::time::timeout_at(deadline, s.clone().acquire_owned());
    let Ok(Ok(local)) = wait(app).await else {
        return Err("this app is busy");
    };
    let Ok(Ok(global)) = wait(host).await else {
        return Err("the gateway is busy");
    };
    Ok((global, local))
}

/// D30: a worker that stays up this long is considered healthy and clears the cooldown.
pub const STABLE_UPTIME: Duration = Duration::from_secs(60);
/// D30: an idle worker must have been quiet this long to be evicted.
pub const MIN_EVICT_IDLE: Duration = Duration::from_secs(1);
/// Host free-space floor for uploads and activation (D7), a host setting.
pub const DEFAULT_STORAGE_FLOOR_BYTES: u64 = 256 * 1024 * 1024;
/// D90: the largest app request body, host setting `request_body_max_bytes`.
pub const DEFAULT_REQUEST_BODY_BYTES: u64 = 128 * 1024 * 1024;
pub const MIN_REQUEST_BODY_BYTES: u64 = 1024 * 1024;
pub const MAX_REQUEST_BODY_BYTES: u64 = 1024 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    OnDemand,
    AlwaysOn,
    Disabled,
}
impl Mode {
    pub fn parse(s: &str) -> Option<Mode> {
        match s {
            "on-demand" => Some(Mode::OnDemand),
            "always-on" => Some(Mode::AlwaysOn),
            "disabled" => Some(Mode::Disabled),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::OnDemand => "on-demand",
            Mode::AlwaysOn => "always-on",
            Mode::Disabled => "disabled",
        }
    }
}

pub const RT_STOPPED: u8 = 0;
pub const RT_STARTING: u8 = 1;
pub const RT_RUNNING: u8 = 2;
pub const RT_STOPPING: u8 = 3;

pub struct Worker {
    /// Dropped with this generation, cancelling even blocked WebSocket writes.
    pub sockets: tokio::sync::watch::Sender<()>,
    pub generation: usize,
    pub child: Child,
    pub started: Instant,
    /// The release this worker runs (D36 discovery belongs to it).
    pub version: String,
    /// D135: it runs the release's own binary.
    pub custom: bool,
    /// The worker's private temp directory (where the D36 hook reports).
    pub tmp: PathBuf,
    /// D37: the memory limit the worker was started with, if any.
    pub memory_limit: Option<u64>,
    /// D35/D49: the socket broker serving this worker (bind always, connect with egress on).
    /// D39: kept so startup waits for its positive ready signal and a later broker exit
    /// is observable as a degraded app instead of a silently unbrokered one.
    pub broker: Option<crate::egress::BrokerHandle>,
    /// D35: started with egress on (a later broker exit then degrades outbound traffic).
    pub egress: bool,
    /// Bounded excerpt of the worker's stderr (D37: Go's `out of memory` fatal error).
    pub tail: Arc<StdMutex<crate::lifecycle::Output>>,
    /// The worker's slot under the host cap; handed back on stop so an activation can reuse it.
    pub capacity: CapacityGuard,
}

/// D30: consecutive start failures delay the next start; a stable worker or an explicit
/// operator action clears it.
#[derive(Default)]
pub struct Cooldown {
    pub failures: u32,
    pub until: Option<Instant>,
    signal_retry_used: bool,
}
pub fn cooldown_delay(failures: u32) -> Duration {
    let exp = failures.saturating_sub(1).min(16);
    Duration::from_secs(5u64.saturating_mul(1 << exp)).min(Duration::from_secs(300))
}
impl Cooldown {
    pub fn remaining(&self) -> Option<Duration> {
        self.until
            .and_then(|t| t.checked_duration_since(Instant::now()))
            .filter(|d| !d.is_zero())
    }
    pub fn record_failure(&mut self) -> Duration {
        self.failures = self.failures.saturating_add(1);
        let d = cooldown_delay(self.failures);
        self.until = Some(Instant::now() + d);
        d
    }
    pub fn clear(&mut self) {
        *self = Cooldown::default();
    }

    /// D30 allows one immediate respawn per unstable period after a signal death.
    pub fn take_signal_retry(&mut self) -> bool {
        !std::mem::replace(&mut self.signal_retry_used, true)
    }
}

/// D32: bytes under one app directory.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Storage {
    pub data: u64,
    pub releases: u64,
    pub logs: u64,
}
impl Storage {
    pub fn total(&self) -> u64 {
        self.data + self.releases + self.logs
    }
}

/// D33: the latest sample only, no history. D155: `cpu_percent` is a time-weighted
/// moving average over the recent samples, never one 2 s window.
#[derive(Default)]
pub struct ResourceSample {
    pub pending_scan: Option<&'static str>,
    pub rss_bytes: Option<u64>,
    pub cpu_percent: Option<f64>,
    /// Cumulative worker CPU ticks and when they were read.
    pub prev_ticks: Option<(u64, Instant)>,
    /// The smoothed value's age and weight, so a late tick is weighted by
    /// its own elapsed time rather than by a fixed per-tick constant.
    pub cpu_avg: Option<(f64, Instant)>,
    /// The latest observed storage and when it was observed (live reporting).
    pub storage: Option<(Instant, Storage)>,
    /// When the enforcement sampler last took its own storage sample. Kept
    /// separate from `storage` so display/upload observations never defer
    /// the reactive allowance check.
    pub storage_enforced_at: Option<Instant>,
    pub over_allowance_logged: Option<Instant>,
}

/// D155: the half-life of the smoothed CPU reading. An app that runs a request
/// every few seconds still shows a steady number instead of flickering
/// between an idle and a busy 2 s window.
pub const CPU_AVERAGE_HALF_LIFE: Duration = Duration::from_secs(30);

impl ResourceSample {
    /// D155: fold one instantaneous `cpu_percent` sample taken `dt` seconds
    /// after the previous one into the moving average. The weight of the new
    /// sample follows from `dt`, so an irregular tick does not skew the
    /// average; the first sample after a start is the average itself.
    pub fn record_cpu(&mut self, instant: f64, dt: f64, at: Instant) {
        self.cpu_percent = Some(instant.max(0.0));
        let alpha = if dt > 0.0 {
            1.0 - 0.5f64.powf(dt / CPU_AVERAGE_HALF_LIFE.as_secs_f64())
        } else {
            0.0
        };
        self.cpu_avg = Some(match self.cpu_avg {
            Some((avg, _)) => (avg + alpha * (instant - avg), at),
            None => (instant, at),
        });
    }

    /// D155: the smoothed reading, or null before the first two samples.
    pub fn cpu_average(&self) -> Option<f64> {
        self.cpu_avg.map(|(avg, _)| avg)
    }

    /// D155: a started or stopped worker starts a fresh average.
    pub fn reset_cpu(&mut self) {
        self.cpu_percent = None;
        self.prev_ticks = None;
        self.cpu_avg = None;
    }

    /// Record a live observation (status display, upload preflight): updates
    /// the reported value only, never the enforcement timer.
    pub fn observe_storage(&mut self, at: Instant, storage: Storage) {
        self.storage = Some((at, storage));
    }

    /// Record the enforcement sampler's own sample: updates the reported
    /// value and re-arms the enforcement timer.
    pub fn record_enforcement_storage(&mut self, at: Instant, storage: Storage) {
        self.observe_storage(at, storage);
        self.storage_enforced_at = Some(at);
    }

    /// True when the enforcement sampler is due, judged only by
    /// `storage_enforced_at` (never enforced yet counts as due).
    pub fn storage_enforcement_due(&self, now: Instant, every: Duration) -> bool {
        self.storage_enforced_at
            .is_none_or(|at| now.saturating_duration_since(at) >= every)
    }
}

/// D36: what the platform knows about an app's scheduled jobs and its current wake window.
#[derive(Default)]
pub struct CronRuntime {
    pub discovery: Option<crate::cron::Discovery>,
    /// D141: `(version, release sets the cron timezone)`, searched once per worker start.
    pub timezone: Option<(String, bool)>,
    /// The due minute of the current or next wake window.
    pub due: Option<time::OffsetDateTime>,
    /// D36: the due minute whose wake window started the live worker (`None` for
    /// a worker started by a request, a transient start, a restart or always-on).
    /// Stamped when a start in the window succeeds and cleared when that worker
    /// stops or exits, so it only ever describes the live generation.
    pub window_start: Option<time::OffsetDateTime>,
    /// Jobs running now (markers left by the hook).
    pub running: usize,
    pub observed: Option<Instant>,
    /// A failed wake is logged once per due minute (or once per 10 min for the fallback).
    pub wake_failure_logged: Option<(Option<time::OffsetDateTime>, Instant)>,
    /// D40: the live generation's readiness stamp (set at readiness completion,
    /// cleared on exit/stop); `None` while no worker of the active release is ready.
    pub ready: Option<crate::cron::ReadyStamp>,
    /// D40: the wake monitor's record for the current/last due minute (in
    /// memory only; the persisted discovery in `cron_schedules` is unaffected).
    pub wake: Option<crate::cron::WakeRecord>,
}

/// D35: refused outbound connections are logged at most once a minute per app.
#[derive(Default)]
pub struct EgressLog {
    pub last: Option<Instant>,
    pub unreported: u64,
}

/// Per-app mutable runtime, shared by every routing-table snapshot of the app.
pub struct AppRuntime {
    pub id: String,
    pub port: u16,
    pub worker: Mutex<Option<Worker>>,
    pub(crate) preview: Mutex<Option<crate::preview::Preview>>,
    /// Keeps a worker port tied to this app until upstream requests have headers.
    pub upstream: tokio::sync::RwLock<()>,
    /// Per-app operation lock (D13): held by create-provisioning, deletion, and the
    /// release operations. A second operation gets 409 immediately.
    pub op_lock: Arc<Mutex<()>>,
    /// D114: the managed superuser token reused across delegated operations.
    pub pb_token: StdMutex<Option<crate::delegated::CachedToken>>,
    /// Serialises release publication and release deletion with app deletion.
    pub releases: Mutex<()>,
    pub inflight: AtomicUsize,
    pub ordinary_inflight: AtomicUsize,
    pub generation: AtomicUsize,
    pub last: StdMutex<Instant>,
    pub requests: Arc<Semaphore>,
    /// D91: open realtime streams of this app.
    pub streams: Arc<Semaphore>,
    pub state: AtomicU8,
    pub cooldown: StdMutex<Cooldown>,
    pub storage_walk: Mutex<()>,
    pub sample: StdMutex<ResourceSample>,
    /// True once any request has been served since the gateway started.
    pub touched: AtomicBool,
    /// When the current worker became ready (for uptime).
    pub started: StdMutex<Option<Instant>>,
    /// D36: discovered jobs and the wake window.
    pub cron: StdMutex<CronRuntime>,
    /// D30/D36: the reconciler's cached mirror of `Platform::cron_protected`,
    /// refreshed on each tick. Eviction re-derives protection live from
    /// `cron_plan` instead of trusting this alone, so a newly recorded
    /// known schedule protects its worker before the next tick.
    pub scheduled: AtomicBool,
    /// D53: suppress automatic always-on recovery after a host Stop until
    /// a successful launch, mode transition or gateway restart.
    pub manually_stopped: AtomicBool,
    /// D35: rate limit for refused-connection log entries.
    pub egress_log: Arc<StdMutex<EgressLog>>,
    /// D39: the running worker's egress broker has exited; outbound now fails closed and
    /// the served health is `degraded` while the worker keeps serving inbound traffic.
    /// In memory only: the persisted health stays the last start attempt's result.
    pub egress_degraded: AtomicBool,
    /// D108: the app uses host mail, so its broker may open the private relay's port. Shared
    /// with the running worker's broker, so a change applies to it immediately.
    pub mail_relay: Arc<AtomicBool>,
    /// D111: a managed-access recovery task is running for this app.
    pub access_recovery: AtomicBool,
    /// D130: consecutive failed attempts to recover an unfinished operation.
    pub recovery_failures: std::sync::atomic::AtomicU32,
}
impl AppRuntime {
    pub fn new(id: &str, port: u16) -> AppRuntime {
        AppRuntime {
            id: id.into(),
            port,
            worker: Mutex::new(None),
            preview: Mutex::new(None),
            upstream: tokio::sync::RwLock::new(()),
            op_lock: Arc::new(Mutex::new(())),
            pb_token: StdMutex::new(None),
            releases: Mutex::new(()),
            inflight: AtomicUsize::new(0),
            ordinary_inflight: AtomicUsize::new(0),
            generation: AtomicUsize::new(0),
            last: StdMutex::new(Instant::now()),
            requests: Arc::new(Semaphore::new(APP_REQUESTS)),
            streams: Arc::new(Semaphore::new(APP_STREAMS)),
            state: AtomicU8::new(RT_STOPPED),
            cooldown: StdMutex::new(Cooldown::default()),
            storage_walk: Mutex::new(()),
            sample: StdMutex::new(ResourceSample::default()),
            touched: AtomicBool::new(false),
            started: StdMutex::new(None),
            cron: StdMutex::new(CronRuntime::default()),
            scheduled: AtomicBool::new(false),
            manually_stopped: AtomicBool::new(false),
            egress_log: Arc::new(StdMutex::new(EgressLog::default())),
            egress_degraded: AtomicBool::new(false),
            mail_relay: Arc::new(AtomicBool::new(false)),
            access_recovery: AtomicBool::new(false),
            recovery_failures: std::sync::atomic::AtomicU32::new(0),
        }
    }
    pub fn runtime_name(&self) -> &'static str {
        match self.state.load(Ordering::Acquire) {
            RT_STARTING => "starting",
            RT_RUNNING => "running",
            RT_STOPPING => "stopping",
            _ => "stopped",
        }
    }
}

/// Immutable snapshot of one app for routing decisions.
pub struct AppRoute {
    pub app_uuid: String,
    pub id: String,
    pub hostname: String,
    pub lifecycle: String,
    pub mode: Mode,
    pub idle: Duration,
    /// D30: `PLATFORM_EXEC_TIMEOUT`.
    pub exec_timeout: Duration,
    /// D29: `PLATFORM_ADMIN_UI`.
    pub admin_ui: crate::access::AdminUi,
    /// D32: `PLATFORM_STORAGE_ALLOWANCE`; `None` is unlimited.
    pub allowance: Option<u64>,
    /// D37: `PLATFORM_MEMORY_LIMIT`; `None` is unlimited.
    pub memory_limit: Option<u64>,
    pub active_version: Option<String>,
    pub runtime: Arc<AppRuntime>,
}
pub type Routes = HashMap<String, Arc<AppRoute>>;

/// Each alias shares the same worker. Visit it once via its primary name.
pub fn app_routes(routes: &Routes) -> impl Iterator<Item = &Arc<AppRoute>> {
    routes
        .iter()
        .filter_map(|(name, route)| (name == &route.hostname).then_some(route))
}

pub struct Capacity {
    pub active: AtomicUsize,
    /// 0 is the unlimited sentinel (D54): no cap configured. Explicit caps
    /// validate to 1-256, so 0 can never be an operator value.
    pub max: AtomicUsize,
}
/// Stored `max_active_workers` -> the capacity counter's `max` (0 = no cap).
pub fn capacity_limit(max_active_workers: Option<i64>) -> usize {
    max_active_workers.map_or(0, |n| n.max(0) as usize)
}
pub struct CapacityGuard(Arc<Capacity>);
impl Capacity {
    pub fn try_acquire(self: &Arc<Self>) -> Option<CapacityGuard> {
        self.active
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |a| {
                let max = self.max.load(Ordering::Acquire);
                (max == 0 || a < max).then_some(a + 1)
            })
            .ok()
            .map(|_| CapacityGuard(self.clone()))
    }
}
impl Drop for CapacityGuard {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::AcqRel);
    }
}

pub struct Paths {
    pub data: PathBuf,
    pub apps: PathBuf,
    /// D137: this architecture's runtime cache, `<version>/pocketbase`; resolved only through
    /// `Platform::ensure_runtime`.
    pub runtimes: PathBuf,
    /// Where a missing runtime is downloaded from, in order (the lock's; tests point elsewhere).
    pub runtime_urls: Vec<String>,
    pub launcher: PathBuf,
    pub provision_hooks: PathBuf,
    pub provision_migrations: PathBuf,
    /// D36: the image-owned scheduled-job reporting hook.
    pub cron_hooks: PathBuf,
}

pub struct ProvisionRequest<'a> {
    pub app_id: &'a str,
    /// D49: the app's own identity, reserved before its directories are created.
    pub uid: u32,
    /// D84: the exact runtime the new app is pinned to.
    pub pocketbase: &'a str,
    pub email: &'a str,
    pub password: &'a str,
}
pub enum ProvisionError {
    /// PocketBase refused the credentials; the message never contains the password.
    Rejected(String),
    Failed(String),
    Exists,
    Required,
    /// The managed identity's native record no longer matches the stored credential (its
    /// password, its email or the email it owns was changed by hand). Verified drift only:
    /// every other managed failure stays `Failed`.
    Drift,
    Storage(crate::error::ApiError),
}
/// The D6 mechanism sits behind this seam so API tests can run without PocketBase.
pub trait Provision: Send + Sync {
    fn provision<'a>(
        &'a self,
        p: &'a Platform,
        req: ProvisionRequest<'a>,
    ) -> BoxFuture<'a, Result<(), ProvisionError>>;
    #[allow(clippy::too_many_arguments)]
    fn provision_managed<'a>(
        &'a self,
        p: &'a Platform,
        id: &'a str,
        uid: u32,
        pocketbase: &'a str,
        path: &'a std::path::Path,
        payload: serde_json::Value,
        settings_key: &'a str,
    ) -> BoxFuture<'a, Result<(), ProvisionError>> {
        Box::pin(crate::lifecycle::provision_managed(
            p,
            id,
            uid,
            pocketbase,
            path,
            payload,
            Some(settings_key),
        ))
    }
}

pub struct Platform {
    pub cfg: Config,
    /// D49: the effective isolation mode and mechanisms, fixed at startup.
    pub isolation: crate::isolation::Isolation,
    pub db: Db,
    pub crypto: Arc<Crypto>,
    pub paths: Paths,
    pub routes: RwLock<Arc<Routes>>,
    pub runtimes: StdMutex<HashMap<String, Arc<AppRuntime>>>,
    pub reload_lock: Mutex<()>,
    pub create_lock: Mutex<()>,
    pub provisioner: Arc<dyn Provision>,
    pub client: reqwest::Client,
    pub stopping: AtomicBool,
    /// True once the bootstrap key has been registered (D3); otherwise the API answers 503.
    pub bootstrapped: AtomicBool,
    pub capacity: Arc<Capacity>,
    pub requests: Arc<Semaphore>,
    /// D91: open realtime streams across the gateway.
    pub streams: Arc<Semaphore>,
    /// Free bytes that uploads and activations must leave on the data filesystem.
    pub upload_slots: Arc<Semaphore>,
    pub(crate) reserved_space: std::sync::Mutex<u64>,
    pub storage_floor: std::sync::atomic::AtomicU64,
    /// D90: the largest app request body the proxy forwards; mirrored live by `reload_routes`.
    pub request_body_max: std::sync::atomic::AtomicU64,
    /// D36/D21: the host setting `scheduled_jobs_may_sleep`, mirrored live
    /// by `reload_routes` (initialised from the stored settings at startup).
    pub scheduled_sleep: AtomicBool,
    /// D144: the host setting `timezone`, mirrored live by `reload_routes`.
    pub timezone: RwLock<crate::backup::Zone>,
    /// D88: what an unrouted host gets; mirrored live by `reload_routes`.
    pub unknown_hosts: RwLock<Arc<UnknownHosts>>,
    /// D31: retained logs; one writer thread.
    pub logs: Arc<crate::logs::LogStore>,
    /// D120: the host log (host-level events, mirrored to stdout).
    pub hostlog: Arc<crate::hostlog::HostLog>,
    /// Edge detector for the host free-space floor event.
    pub below_floor: AtomicBool,
    /// D41: non-blocking enqueue point for notification delivery. The
    /// consumer loop is spawned from `main` (`start_notifications`); the
    /// handle exists from startup so producers never wait on it.
    pub notify: Arc<crate::notify::NotifyHandle>,
    /// D108: the optional managed mail relay (host account, per-app credentials).
    pub mail: Arc<crate::mail::Mail>,
    /// D59: the local backup directory (`<data>/backups`) and skip bookkeeping.
    pub backups: crate::backup::Backups,
    /// D130: apps whose files could not be handed to their identity at startup. Each start of
    /// one tries again first and is refused until it works.
    pub unprepared: std::sync::Mutex<std::collections::HashSet<String>>,
    /// D35/D66: the container's DNS resolvers and its own interface addresses, the network
    /// context every worker's socket broker decides on.
    pub net: Arc<crate::egress::Net>,
    pub openapi: String,
    pub skill: String,
    pub skill_reference: String,
    /// D105: single-use handoff tickets.
    pub handoff: crate::admin_handoff::Handoff,
    pub _lock: File,
}

/// D88: the host settings that decide the answer for a host no app routes.
#[derive(Debug, Default, Clone)]
pub struct UnknownHosts {
    /// The effective app base: the configured base domain, else the management hostname.
    pub app_base: String,
    pub app_url: Option<String>,
    pub host_url: Option<String>,
    /// D152: automatic mode is in effect, so LAN IP literals name the dashboard.
    pub automatic: bool,
    /// D152: the temporary app base, only in automatic mode.
    pub lan_base: Option<String>,
}

impl UnknownHosts {
    pub fn new(host: &db::HostSettings, management_host: &str) -> Self {
        UnknownHosts {
            app_base: db::effective_base(host.base_domain.as_deref(), management_host).to_string(),
            app_url: host.unknown_app_redirect_url.clone(),
            host_url: host.unknown_host_redirect_url.clone(),
            automatic: false,
            lan_base: None,
        }
    }

    /// D92: the host's own hostname range: the effective app base itself and every
    /// subdomain of it. A name is under the base when it equals the base or ends with
    /// `.<base>` (DNS label boundary: `xbase.test` is not under `base.test`). The
    /// generated `<app-id>.<base>` name is always in this range.
    pub fn under_base(&self, host: &str) -> bool {
        host == self.app_base
            || host
                .strip_suffix(self.app_base.as_str())
                .is_some_and(|p| p.ends_with('.'))
    }

    /// The redirect target for an unrouted `host`, if one is configured: the app URL for a
    /// name under the app base, the host URL for anything else.
    pub fn redirect_for(&self, host: &str) -> Option<&str> {
        let under = |base: &str| host.strip_suffix(base).is_some_and(|p| p.ends_with('.'));
        let under_base = under(&self.app_base) || self.lan_base.as_deref().is_some_and(under);
        if under_base {
            &self.app_url
        } else {
            &self.host_url
        }
        .as_deref()
    }
}

impl Platform {
    pub fn runtime_for(&self, id: &str, port: u16) -> Arc<AppRuntime> {
        let mut map = self.runtimes.lock().expect("runtimes");
        map.entry(id.to_string())
            .or_insert_with(|| Arc::new(AppRuntime::new(id, port)))
            .clone()
    }

    /// D144: the zone host schedules are read in.
    pub fn zone(&self) -> crate::backup::Zone {
        self.timezone.read().expect("timezone").clone()
    }

    /// D36/D21: may on-demand apps with known scheduled jobs sleep between
    /// runs (host setting `scheduled_jobs_may_sleep`, default false).
    pub fn scheduled_jobs_may_sleep(&self) -> bool {
        self.scheduled_sleep.load(Ordering::Acquire)
    }
    pub fn existing_runtime(&self, id: &str) -> Option<Arc<AppRuntime>> {
        self.runtimes.lock().expect("runtimes").get(id).cloned()
    }

    pub fn app_dir(&self, id: &str) -> PathBuf {
        self.paths.apps.join(id)
    }

    /// Rebuild the routing table from the DB and swap it in atomically. Serialised so
    /// an older snapshot can never overwrite a newer one. Call after every committed change.
    pub async fn reload_routes(&self) -> Result<(), ApiError> {
        let _guard = self.reload_lock.lock().await;
        let (apps, settings, host, lan_base) = self
            .db
            .run(|c| {
                Ok::<_, rusqlite::Error>((
                    db::list_apps(c)?,
                    db::all_platform_settings(c)?,
                    db::host_settings(c)?,
                    db::lan_base(c)?,
                ))
            })
            .await?;
        let automatic = self.cfg.automatic_addresses() && host.base_domain.is_none();
        let lan_base = lan_base.filter(|_| automatic);
        let mut aliases = Vec::new();
        let mut table: Routes = HashMap::new();
        for app in apps {
            let rt = self.runtime_for(&app.id, app.port);
            let s = settings.get(&app.id);
            let mode = s
                .and_then(|m| m.get("PLATFORM_MODE"))
                .and_then(|v| Mode::parse(v))
                .unwrap_or(Mode::OnDemand);
            let idle = s
                .and_then(|m| m.get("PLATFORM_IDLE_TIMEOUT"))
                .and_then(|v| v.parse().ok())
                .unwrap_or(DEFAULT_IDLE_SECONDS);
            let exec = s
                .and_then(|m| m.get("PLATFORM_EXEC_TIMEOUT"))
                .and_then(|v| v.parse().ok())
                .unwrap_or(DEFAULT_EXEC_SECONDS);
            // A stored value that no longer parses fails closed: the dashboard stays off.
            let admin_ui = s
                .and_then(|m| m.get("PLATFORM_ADMIN_UI"))
                .map(|v| crate::access::AdminUi::parse(v).unwrap_or_default())
                .unwrap_or_default();
            let allowance = s
                .and_then(|m| m.get("PLATFORM_STORAGE_ALLOWANCE"))
                .and_then(|v| v.parse::<u64>().ok());
            let memory_limit = s
                .and_then(|m| m.get("PLATFORM_MEMORY_LIMIT"))
                .and_then(|v| v.parse::<u64>().ok());
            // D51: every name the app answers to shares one route; `hostname` is the primary.
            let names: Vec<String> = app.hostnames.iter().map(|h| h.hostname.clone()).collect();
            let route = Arc::new(AppRoute {
                app_uuid: app.app_uuid,
                id: app.id,
                hostname: app.hostname,
                lifecycle: app.lifecycle,
                mode,
                idle: Duration::from_secs(idle),
                exec_timeout: Duration::from_secs(exec),
                admin_ui,
                allowance,
                memory_limit,
                active_version: app.active_version,
                runtime: rt,
            });
            for name in names {
                // D152: every `<label>.localhost` name also answers under the LAN base.
                if let Some(base) = &lan_base
                    && let Some(label) = name.strip_suffix(".localhost")
                    && !label.contains('.')
                {
                    aliases.push((format!("{label}.{base}"), route.clone()));
                }
                table.insert(name, route.clone());
            }
        }
        // D152: a stored name always wins over a temporary one.
        for (name, route) in aliases {
            table.entry(name).or_insert(route);
        }
        self.capacity
            .max
            .store(capacity_limit(host.max_active_workers), Ordering::Release);
        self.storage_floor
            .store(host.storage_floor_bytes, Ordering::Release);
        self.request_body_max
            .store(host.request_body_max_bytes, Ordering::Release);
        self.scheduled_sleep
            .store(host.scheduled_jobs_may_sleep, Ordering::Release);
        *self.timezone.write().expect("timezone") =
            host.timezone.as_deref().and_then(crate::backup::zone);
        *self.unknown_hosts.write().expect("unknown hosts") = Arc::new(UnknownHosts {
            automatic,
            lan_base,
            ..UnknownHosts::new(&host, &self.cfg.management_host)
        });
        let limits = &self.logs.limits;
        if limits.max_bytes.load(Ordering::Acquire) != host.log_max_bytes
            || limits.max_age_days.load(Ordering::Acquire) != host.log_max_age_days
        {
            self.logs
                .set_limits(host.log_max_bytes, host.log_max_age_days);
        }
        self.hostlog
            .store()
            .set_limits(host.log_max_bytes, host.log_max_age_days);
        *self.routes.write().expect("routes") = Arc::new(table);
        Ok(())
    }

    pub fn route_snapshot(&self) -> Arc<Routes> {
        self.routes.read().expect("routes").clone()
    }

    /// D92: whether `host` (normalised) lies in the host's own hostname range: the
    /// effective app base and its subdomains, read live so a base change applies at once.
    pub fn in_host_range(&self, host: &str) -> bool {
        let policy = self.unknown_hosts.read().expect("unknown hosts");
        // D152: in automatic mode every private-address sslip.io range is the host's too,
        // so a scoped key cannot claim an app's temporary name before or after it exists.
        policy.under_base(host)
            || (policy.automatic
                && host.strip_suffix(".sslip.io").is_some_and(|rest| {
                    let label = rest.rsplit('.').next().unwrap_or_default();
                    crate::config::private_ipv4(&label.replace('-', ".")).is_some()
                }))
    }

    /// D152: whether `host` (from `Host`) is a name of the dashboard: the configured one,
    /// or in automatic mode this machine or a private IPv4 literal. A literal cannot be
    /// rebound by DNS, so this admits no name an outsider controls.
    pub fn is_management_host(&self, host: &str) -> bool {
        host == self.cfg.management_host
            || (self.unknown_hosts.read().expect("unknown hosts").automatic
                && (host == "localhost"
                    || host
                        .parse::<std::net::Ipv4Addr>()
                        .is_ok_and(|ip| ip.is_loopback() || ip.is_private())))
    }

    /// D53: the route an app answers on, for a route-level action that has no hostname in
    /// hand. One app answers on several names (D51) but shares a single route.
    pub async fn route_for_app(&self, id: &str) -> Option<Arc<AppRoute>> {
        let idc = id.to_string();
        let app = self.db.run(move |c| db::get_app(c, &idc)).await.ok()??;
        self.route_snapshot().get(&app.hostname).cloned()
    }

    /// The contract's `AppState` for one app.
    pub fn state_json(&self, row: &db::AppRow, mode: &str) -> Value {
        let rt = self.existing_runtime(&row.id);
        let runtime = rt.as_ref().map(|r| r.runtime_name()).unwrap_or("stopped");
        // D39: a running worker whose egress broker exited is served as health
        // `degraded` (existing health field, in-memory value; the row keeps the last
        // start attempt's result). It is not restarted for this.
        let degraded = runtime == "running"
            && rt
                .as_ref()
                .is_some_and(|r| r.egress_degraded.load(Ordering::Acquire));
        json!({
            "lifecycle": row.lifecycle,
            "mode": mode,
            "health": if degraded { "degraded" } else { &row.health },
            "runtime": runtime,
            "active_version": row.active_version,
        })
    }

    pub fn app_json(
        &self,
        row: &db::AppRow,
        settings: Option<&HashMap<String, String>>,
        staged_releases: i64,
        access_pending: Value,
    ) -> Value {
        let mode = settings
            .and_then(|m| m.get("PLATFORM_MODE").cloned())
            .unwrap_or_else(|| "on-demand".into());
        let allowance = settings
            .and_then(|m| m.get("PLATFORM_STORAGE_ALLOWANCE"))
            .and_then(|v| v.parse::<u64>().ok());
        json!({
            "id": row.id,
            "hostname": row.hostname,
            "hostnames": row.hostnames.iter().map(|h| json!({
                "hostname": h.hostname,
                "kind": h.kind,
                "primary": h.primary,
            })).collect::<Vec<_>>(),
            "created_at": row.created_at,
            "pocketbase": row.pocketbase,
            "app_uuid": row.app_uuid,
            // D135: the app's switch, whether the server and host allow it, and the result.
            "custom_runtime": row.custom_runtime,
            "custom_runtime_available": self.custom_available(),
            "custom_runtime_allowed": self.custom_allowed(&row.app_uuid),
            // D110: whether the platform holds a managed PocketBase account for the app.
            "managed_access": settings
                .and_then(|m| m.get(crate::db::MANAGED_ACCESS_VAR))
                .is_none_or(|v| v != "off"),
            // D111: an unfinished managed-access change, else null.
            "managed_access_pending": access_pending,
            "state": self.state_json(row, &mode),
            // D86: staged (never-activated) releases awaiting promotion.
            "staged_releases": staged_releases,
            "resources": self.resources_json(row, allowance),
        })
    }

    /// D158: where a caller can open the app now. D72's `primary_public_url` (https plus the
    /// primary name) stays what a worker is told; in automatic LAN mode the dashboard reaches
    /// `<label>.localhost` names under the LAN base (D152) over plain HTTP on the published
    /// port, so a preview link says that instead of a `.localhost` name that only works on the
    /// server itself. `None` (no valid primary) stays empty.
    pub fn app_url(&self, hostnames: &[db::HostnameRow]) -> String {
        let public = crate::lifecycle::primary_public_url(hostnames);
        let policy = self.unknown_hosts.read().expect("unknown hosts");
        let Some(base) = policy.lan_base.as_deref().filter(|_| policy.automatic) else {
            return public;
        };
        let primary = hostnames
            .iter()
            .find(|h| h.primary)
            .map(|h| h.hostname.as_str());
        let Some(label) = primary.and_then(|n| n.strip_suffix(".localhost")) else {
            return public;
        };
        if label.is_empty() || label.contains('.') {
            return public;
        }
        let port = self.cfg.management_listen.unwrap_or(self.cfg.listen).port();
        format!("http://{label}.{base}:{port}")
    }

    /// App JSON from the DB, or `None` if the app does not exist.
    pub async fn load_app_json(&self, id: &str) -> Result<Option<Value>, ApiError> {
        let id = id.to_string();
        let (row, mut all, staged, pending) = self
            .db
            .run(move |c| {
                Ok::<_, rusqlite::Error>((
                    db::get_app(c, &id)?,
                    db::all_platform_settings(c)?,
                    db::staged_release_counts(c)?,
                    crate::delegated::pending_json(c, &id),
                ))
            })
            .await?;
        Ok(row.map(|r| {
            let s = all.remove(&r.id);
            let n = staged.get(&r.id).copied().unwrap_or(0);
            self.app_json(&r, s.as_ref(), n, pending)
        }))
    }
}

pub fn checked_dir(path: &Path) -> Result<PathBuf> {
    let meta = fs::symlink_metadata(path).with_context(|| format!("{}", path.display()))?;
    ensure!(meta.is_dir(), "not a real directory: {}", path.display());
    let actual = path.canonicalize()?;
    ensure!(
        actual == path,
        "symlink in directory path: {}",
        path.display()
    );
    Ok(actual)
}

/// Singleton advisory lock on the data dir (porting plan: `.platform.lock`).
pub fn take_lock(data: &Path) -> Result<File> {
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(data.join(crate::naming::LOCK_FILE))?;
    ensure!(
        unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0,
        "another gateway already owns this data directory"
    );
    Ok(lock)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unstable_signal_death_is_re_tried_before_it_cools_the_app_down() {
        // An unstable worker killed by a signal is owed its respawn: no cooldown yet, so a
        // kill -9 in traffic recovers instead of answering 503 for five seconds.
        let mut c = Cooldown::default();
        assert!(c.take_signal_retry());
        assert!(!c.take_signal_retry());
        c.record_failure();
        assert!(c.remaining().is_some());
        assert!(!c.take_signal_retry());
        c.clear();
        assert!(c.take_signal_retry());
    }

    #[test]
    fn an_unset_worker_cap_never_refuses_while_an_explicit_cap_does() {
        // D54: unset (0 sentinel) admits past the old default of 10 without
        // spawning any worker; an explicit cap refuses at its value.
        let uncapped = Arc::new(Capacity {
            active: AtomicUsize::new(0),
            max: AtomicUsize::new(capacity_limit(None)),
        });
        let guards: Vec<_> = (0..25)
            .map(|_| uncapped.try_acquire().expect("no cap configured"))
            .collect();
        assert_eq!(uncapped.active.load(Ordering::SeqCst), 25);
        drop(guards);
        assert_eq!(capacity_limit(Some(3)), 3);
        let capped = Arc::new(Capacity {
            active: AtomicUsize::new(0),
            max: AtomicUsize::new(capacity_limit(Some(3))),
        });
        let _guards: Vec<_> = (0..3)
            .map(|_| capped.try_acquire().expect("under the cap"))
            .collect();
        assert!(capped.try_acquire().is_none(), "explicit cap still refuses");
    }

    #[test]
    fn cooldown_delays_double_and_stop_at_five_minutes() {
        assert_eq!(cooldown_delay(1), Duration::from_secs(5));
        assert_eq!(cooldown_delay(2), Duration::from_secs(10));
        assert_eq!(cooldown_delay(7), Duration::from_secs(300));
        assert_eq!(cooldown_delay(99), Duration::from_secs(300));
    }

    #[test]
    fn the_stream_budget_keeps_descriptors_for_everything_else() {
        // D91: two descriptors per stream, a reserve for the rest, never absurd either way.
        assert_eq!(stream_budget(1024), 384);
        assert_eq!(stream_budget(65536), 512);
        assert_eq!(stream_budget(100), 16);
        assert!(raise_nofile() >= 256);
        // D121: never below one app's worth, never above the host maximum.
        assert_eq!(request_budget(1024), APP_REQUESTS);
        assert_eq!(request_budget(65536), HOST_REQUESTS);
    }

    #[tokio::test(start_paused = true)]
    async fn a_full_app_queues_briefly_without_holding_gateway_slots() {
        let (app, host) = (Arc::new(Semaphore::new(1)), Arc::new(Semaphore::new(2)));
        let held = request_slots(&app, &host).await.unwrap();
        // Queued on the app: no second gateway slot is taken while it waits.
        let (a, h) = (app.clone(), host.clone());
        let queued = tokio::spawn(async move { request_slots(&a, &h).await.map(drop) });
        tokio::time::sleep(SLOT_WAIT / 2).await;
        assert_eq!(host.available_permits(), 1);
        drop(held);
        assert_eq!(queued.await.unwrap(), Ok(()));
        // Nothing frees up: refused after the whole wait, and everything is given back.
        let held = request_slots(&app, &host).await.unwrap();
        let started = tokio::time::Instant::now();
        assert_eq!(
            request_slots(&app, &host).await.unwrap_err(),
            "this app is busy"
        );
        assert_eq!(started.elapsed(), SLOT_WAIT);
        drop(held);
        let all = host.clone().acquire_many_owned(2).await.unwrap();
        assert_eq!(
            request_slots(&app, &host).await.unwrap_err(),
            "the gateway is busy"
        );
        drop(all);
        assert_eq!((app.available_permits(), host.available_permits()), (1, 2));
    }
}
