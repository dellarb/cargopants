//! Live resources and storage (D32, D33): the latest sample only, never a history.
//! One sampling loop (driven by the reconciler tick) reads `/proc/<pid>` of running
//! workers every few seconds and walks app directories for storage hourly or once a minute for apps with an allowance.

use crate::{events::Event, logs::Level, platform::*};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

pub const WORKER_SAMPLE_EVERY: Duration = Duration::from_secs(2);
pub const STORAGE_SAMPLE_EVERY: Duration = Duration::from_secs(60);
const OVER_ALLOWANCE_LOG_EVERY: Duration = Duration::from_secs(600);

/// RSS bytes and cumulative CPU ticks of one process, from `/proc`.
pub fn read_proc(pid: u32) -> Option<(u64, u64)> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // `comm` may contain spaces and parentheses: fields restart after the last ')'.
    let rest = &stat[stat.rfind(')')? + 1..];
    let mut f = rest.split_whitespace();
    let utime: u64 = f.nth(11)?.parse().ok()?;
    let stime: u64 = f.next()?.parse().ok()?;
    let statm = fs::read_to_string(format!("/proc/{pid}/statm")).ok()?;
    let pages: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(4096) as u64;
    Some((pages * page, utime + stime))
}

pub use crate::fdtree::walk_bytes;

/// D155: the CPU value an app reports: the smoothed average once two samples
/// exist, the single sample before that, null when nothing was sampled yet.
pub fn reported_cpu(sample: &ResourceSample) -> Option<f64> {
    sample.cpu_average().or(sample.cpu_percent)
}

fn measure_storage(dir: &Path, files: &mut u64) -> std::io::Result<Storage> {
    use crate::fdtree::measure;
    Ok(Storage {
        data: measure(&dir.join("pb_data"), files)?
            .saturating_add(measure(&dir.join("tmp"), files)?),
        releases: measure(&dir.join("releases"), files)?,
        logs: measure(&dir.join("logs"), files)?,
    })
}

impl Platform {
    pub(crate) fn queue_storage(&self, id: &str, trigger: &'static str) {
        if let Some(rt) = self.existing_runtime(id) {
            rt.sample.lock().expect("sample").pending_scan = Some(trigger);
        }
    }

    pub async fn refresh_storage(&self, id: &str) -> Option<Storage> {
        self.sample_storage(id, "upload").await
    }

    pub(crate) async fn sample_storage(&self, id: &str, trigger: &'static str) -> Option<Storage> {
        let route = self.route_snapshot().values().find(|r| r.id == id)?.clone();
        self.walk_storage(&route, trigger, false).await
    }

    async fn walk_storage(
        &self,
        route: &AppRoute,
        trigger: &'static str,
        periodic: bool,
    ) -> Option<Storage> {
        let id = &route.id;
        let rt = &route.runtime;
        let _walk = rt.storage_walk.lock().await;
        let dir = self.app_dir(id);
        let (result, elapsed, files) = tokio::task::spawn_blocking(move || {
            let start = Instant::now();
            let mut files = 0;
            let result = measure_storage(&dir, &mut files);
            (result, start.elapsed(), files)
        })
        .await
        .ok()?;
        let level = if result.is_err() || elapsed > Duration::from_secs(1) {
            Level::Warn
        } else {
            Level::Info
        };
        let outcome = if result.is_ok() {
            "completed"
        } else {
            "failed"
        };
        self.hostlog.event(
            crate::hostlog::STORAGE_SCAN,
            level,
            format!("app {id}: storage scan {outcome}"),
            json!({
                "app_id": id, "trigger": trigger, "duration_ms": elapsed.as_millis(),
                "files": files, "bytes": result.as_ref().ok().map(|s| s.total()),
                "error": result.as_ref().err().map(|e| e.to_string()),
            }),
        );
        let s = result.ok()?;
        let at = Instant::now();
        {
            let mut sample = rt.sample.lock().expect("sample");
            if periodic {
                sample.record_enforcement_storage(at, s);
            } else {
                sample.observe_storage(at, s);
            }
        }
        self.flag_over_allowance(route, s);
        let uuid = route.app_uuid.clone();
        let stamp = crate::db::now_string();
        if let Err(e) = self
            .db
            .run(move |c| {
                c.execute(
                    "INSERT INTO storage_samples(app_uuid, measured_at,data,releases,logs)
             SELECT app_uuid,?2,?3,?4,?5 FROM apps WHERE app_uuid=?1
             ON CONFLICT(app_uuid) DO UPDATE SET measured_at=excluded.measured_at,
             data=excluded.data,releases=excluded.releases,logs=excluded.logs",
                    rusqlite::params![uuid, stamp, s.data, s.releases, s.logs],
                )
            })
            .await
        {
            eprintln!("app {id}: saving storage sample: {e}");
        }
        Some(s)
    }

    pub fn stored_storage(&self, id: &str) -> Option<Storage> {
        let rt = self.existing_runtime(id)?;
        rt.sample.lock().expect("sample").storage.map(|(_, s)| s)
    }

    /// The contract's `AppResources` from the latest samples.
    pub fn resources_json(&self, row: &crate::db::AppRow, allowance: Option<u64>) -> Value {
        let id = &row.id;
        let Some(rt) = self.existing_runtime(id) else {
            return Value::Null;
        };
        let (sample_rss, sample_cpu, storage) = {
            let s = rt.sample.lock().expect("sample");
            (s.rss_bytes, reported_cpu(&s), s.storage.map(|(_, s)| s))
        };
        let running = rt.runtime_name() == "running";
        let inflight = rt.inflight.load(Ordering::Acquire);
        let ordinary = rt.ordinary_inflight.load(Ordering::Acquire);
        let uptime = rt
            .started
            .lock()
            .expect("started")
            .filter(|_| running)
            .map(|t| t.elapsed().as_secs());
        let last_activity = rt.touched.load(Ordering::Acquire).then(|| {
            let ago = rt.last.lock().expect("last activity").elapsed();
            crate::db::fmt(crate::db::now() - ago)
        });
        // D36: scheduled-job discovery and the next planned wake. With the
        // host setting `scheduled_jobs_may_sleep` off, a known-scheduled
        // on-demand app is kept awake rather than woken, so its reason says
        // so instead of implying a planned wake (`next_wake_at` is then null).
        // The list is polled every five seconds. Use the primary key for each
        // row, with an ID lookup only if a concurrent route change raced the read.
        let routes = self.route_snapshot();
        let route = routes
            .get(&row.hostname)
            .filter(|r| r.id == row.id)
            .or_else(|| routes.values().find(|r| r.id == row.id));
        let next_wake = route.and_then(|r| self.next_wake(r));
        let memory_limit = route.and_then(|r| r.memory_limit);
        let cron = {
            let c = rt.cron.lock().expect("cron");
            let active = route.and_then(|r| r.active_version.clone());
            match c
                .discovery
                .as_ref()
                .filter(|d| Some(&d.version) == active.as_ref())
            {
                Some(d) => {
                    let reason = d.status.reason().map(str::to_owned).or_else(|| {
                        (!self.scheduled_jobs_may_sleep()
                            && d.status == crate::cron::Status::Scheduled
                            && route
                                .is_some_and(|r| r.mode == Mode::OnDemand))
                        .then(|| {
                            "scheduled-job sleep is off in host settings; kept awake so PocketBase can run its jobs"
                                .to_string()
                        })
                    });
                    // D40: the wake monitor's latest record, scheduled apps only
                    // (the fallback/unknown/none states are not due-tracked).
                    let last_wake = (d.status == crate::cron::Status::Scheduled)
                        .then(|| c.wake.as_ref().filter(|w| w.version == d.version))
                        .flatten()
                        .map(|w| {
                            json!({
                                "due_at": crate::db::fmt(w.due),
                                "ready_at": w.ready_at.map(crate::db::fmt),
                                "lead_seconds": w.lead_seconds(),
                                "outcome": w.outcome.as_str(),
                                "execution": w.execution.as_str(),
                            })
                        });
                    json!({
                        "status": d.status.as_str(),
                        "reason": reason,
                        "jobs": d.jobs,
                        "running": c.running,
                        "last_wake": last_wake,
                    })
                }
                None => json!({
                    "status": "unknown",
                    "reason": "no worker of the active release has reported its jobs yet; they are discovered on the next start",
                    "jobs": [],
                    "running": 0,
                    "last_wake": Value::Null,
                }),
            }
        };
        let mut out = json!({
            "rss_bytes": if running { json!(sample_rss) } else { Value::Null },
            "cpu_percent": if running { json!(sample_cpu) } else { Value::Null },
            "uptime_seconds": uptime,
            "last_activity_at": last_activity,
            "http_inflight": ordinary,
            "sse_streams": inflight.saturating_sub(ordinary),
            "next_wake_at": next_wake.map(crate::db::fmt),
            "scheduled_jobs": cron,
            "memory_limit_bytes": memory_limit,
            "storage_allowance_bytes": allowance,
            "storage_over_allowance": storage
                .zip(allowance)
                .is_some_and(|(s, a)| s.total() > a),
        });
        if let Some(s) = storage {
            out["storage_bytes"] = json!({"data": s.data, "releases": s.releases, "logs": s.logs});
        }
        out
    }

    /// Host free space, workers and limits (D33). No history.
    pub fn host_status_json(&self, apps: usize) -> Value {
        let (free, total) = crate::activation::fs_space(&self.paths.data).unwrap_or((0, 0));
        let floor = self.storage_floor.load(Ordering::Acquire);
        let max_workers = self.capacity.max.load(Ordering::Acquire);
        json!({
            "free_bytes": free,
            "total_bytes": total,
            "storage_floor_bytes": floor,
            "below_floor": free < floor,
            "active_workers": self.capacity.active.load(Ordering::Acquire),
            // D54: null when no cap is configured (counter sentinel 0).
            "max_active_workers": (max_workers != 0).then_some(max_workers),
            "suggested_max_active_workers": memory_total().map(suggested_workers),
            "memory_total_bytes": memory_total(),
            "apps": apps,
            "limits": limits_json(max_workers != 0),
            "capabilities": capabilities_json(self.net.resolvers.len(), self.scheduled_jobs_may_sleep(), &self.isolation),
        })
    }

    /// One pass of the sampling framework (D33). Cheap: `/proc` reads for running workers,
    /// plus at most the due storage walks.
    pub async fn sample_resources(self: &std::sync::Arc<Self>, tick: u64) {
        let routes = self.route_snapshot();
        let mut due_storage = Vec::new();
        for route in crate::platform::app_routes(&routes) {
            let rt = &route.runtime;
            if let Ok(mut slot) = rt.worker.try_lock()
                && let Some(w) = slot.as_ref()
                && let Some(pid) = w.child.id()
            {
                let sampled = read_proc(pid);
                // D37: reactive memory limit on sampled RSS (never while an operation owns the worker).
                if let (Some((rss, _)), Some(limit)) = (sampled, route.memory_limit)
                    && rss > limit
                    && let Ok(_op) = rt.op_lock.try_lock()
                    && let Some(w) = slot.take()
                {
                    self.terminate_for_limit(
                        rt,
                        w,
                        "memory",
                        format!("worker RSS {rss} bytes exceeds the memory limit of {limit} bytes (reactive, sampled every {} s): terminated; a wake is allowed after the cooldown", WORKER_SAMPLE_EVERY.as_secs()),
                        json!({"rss_bytes": rss, "limit_bytes": limit}),
                    )
                    .await;
                    continue;
                }
                let mut s = rt.sample.lock().expect("sample");
                if let Some((rss, ticks)) = sampled {
                    s.rss_bytes = Some(rss);
                    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
                    if let Some((prev, at)) = s.prev_ticks {
                        let dt = at.elapsed().as_secs_f64();
                        if dt > 0.0 {
                            let instant =
                                ((ticks.saturating_sub(prev)) as f64 / hz / dt * 100.0).max(0.0);
                            s.record_cpu(instant, dt, Instant::now());
                        }
                    }
                    s.prev_ticks = Some((ticks, Instant::now()));
                }
            } else if rt.worker.try_lock().is_ok() {
                let mut s = rt.sample.lock().expect("sample");
                s.rss_bytes = None;
                s.reset_cpu();
            }
            let mut sample = rt.sample.lock().expect("sample");
            let interval = if route.allowance.is_some() {
                STORAGE_SAMPLE_EVERY
            } else {
                Duration::from_secs(3600)
            };
            let due = sample.storage_enforcement_due(Instant::now(), interval)
                && (tick as usize + route.id.len()).is_multiple_of(4);
            if due {
                let trigger = if sample.storage_enforced_at.is_none() {
                    "startup"
                } else if route.allowance.is_some() {
                    "enforcement"
                } else {
                    "hourly"
                };
                sample.pending_scan = None;
                due_storage.push((route.clone(), trigger, true));
            } else if let Some(trigger) = sample.pending_scan.take() {
                due_storage.push((route.clone(), trigger, false));
            }
        }
        for (route, trigger, enforce) in due_storage {
            if !self
                .existing_runtime(&route.id)
                .is_some_and(|rt| std::sync::Arc::ptr_eq(&rt, &route.runtime))
            {
                continue;
            }
            let Some(s) = self.walk_storage(&route, trigger, enforce).await else {
                if !enforce {
                    self.queue_storage(&route.id, trigger);
                }
                continue;
            };
            if enforce
                && let Some(allowance) = route.allowance
                && s.total() > allowance
            {
                self.enforce_allowance(&route, s, allowance).await;
            }
        }
        self.check_host_floor();
    }

    /// D37: a running worker over its storage allowance is terminated (reactive, sampled every
    /// minute) behind the D30 cooldown; a dormant app is only flagged, so a wake after the
    /// cooldown still lets the owner clean up.
    async fn enforce_allowance(&self, route: &AppRoute, s: Storage, allowance: u64) {
        let rt = &route.runtime;
        let Ok(_op) = rt.op_lock.try_lock() else {
            return;
        };
        let Ok(mut slot) = rt.worker.try_lock() else {
            return;
        };
        let Some(w) = slot.take() else { return };
        self.terminate_for_limit(
            rt,
            w,
            "storage",
            format!("storage {} bytes exceeds the allowance of {allowance} bytes (reactive, sampled every {} s): terminated; a wake is allowed after the cooldown", s.total(), STORAGE_SAMPLE_EVERY.as_secs()),
            json!({"total_bytes": s.total(), "allowance_bytes": allowance}),
        )
        .await;
    }

    /// Reactive limit (D32): flag and log an app over its allowance (D37 terminates).
    fn flag_over_allowance(&self, route: &AppRoute, s: Storage) {
        let Some(allowance) = route.allowance else {
            return;
        };
        if s.total() <= allowance {
            return;
        }
        let mut sample = route.runtime.sample.lock().expect("sample");
        if sample
            .over_allowance_logged
            .is_some_and(|t| t.elapsed() < OVER_ALLOWANCE_LOG_EVERY)
        {
            return;
        }
        sample.over_allowance_logged = Some(Instant::now());
        drop(sample);
        self.log_event(
            &route.id,
            Event::StorageAllowanceExceeded,
            Level::Warn,
            format!(
                "storage {} bytes exceeds the allowance of {allowance} bytes (reactive)",
                s.total()
            ),
            json!({"total_bytes": s.total(), "allowance_bytes": allowance, "data": s.data, "releases": s.releases, "logs": s.logs}),
        );
    }

    fn check_host_floor(&self) {
        let floor = self.storage_floor.load(Ordering::Acquire);
        let Ok((free, _)) = crate::activation::fs_space(&self.paths.data) else {
            return;
        };
        let below = free < floor;
        let was = self.below_floor.swap(below, Ordering::AcqRel);
        if below && !was {
            eprintln!(
                "event {}: free space {free} bytes is below the floor of {floor} bytes",
                Event::StorageFloorCrossed.as_str()
            );
            self.hostlog.event(
                crate::hostlog::STORAGE_FLOOR_CROSSED,
                crate::logs::Level::Warn,
                format!("free space {free} bytes is below the floor of {floor} bytes"),
                json!({"free_bytes": free, "floor_bytes": floor}),
            );
            // D41: the host low-storage kind (no app; toggles do not apply).
            if let Some(n) = crate::notify::Notification::from_event(
                None,
                Event::StorageFloorCrossed,
                "",
                &json!({"free_bytes": free, "floor_bytes": floor}),
            ) {
                self.notify.enqueue(n);
            }
        }
    }
}

/// D38: the capability matrix as served (`GET /host/status`).
pub fn capabilities_json(
    resolvers: usize,
    scheduled_jobs_may_sleep: bool,
    isolation: &crate::isolation::Isolation,
) -> Value {
    let cron_wake = if scheduled_jobs_may_sleep {
        json!({
            "mode": "best-effort",
            "reason": "PocketBase runs the jobs. Host setting scheduled_jobs_may_sleep on: jobs registered by startup hook code are discovered from the worker, an on-demand app may sleep between runs and is woken 30 s before a job is due (UTC) and kept up while it runs; once the due window has ended (due + 20 s) and no job is running, that worker is stopped without waiting for its idle timeout, while a request in the meantime keeps the ordinary idle timeout. A job registered or changed later keeps the app awake while it is registered. Discovery happens on each start of a release. A report-only wake monitor records each due minute's readiness outcome in scheduled_jobs.last_wake and logs late/missed dues; it never starts, stops or pins a worker.",
        })
    } else {
        json!({
            "mode": "kept-awake",
            "reason": "PocketBase runs the jobs. Host setting scheduled_jobs_may_sleep off (the default): an on-demand app with jobs discovered from its running worker is kept awake instead of sleeping, so PocketBase can run them, while an app with no discovered jobs sleeps normally. Schedules that cannot be reliably detected (unknown discovery, a hook-name collision, an unobservable timezone/interval change) are not pinned: set PLATFORM_MODE=always-on for those. Discovery happens on each start of a release; there is no catch-up for missed runs. A report-only wake monitor records each due minute's readiness outcome in scheduled_jobs.last_wake and logs late/missed dues; it never starts, stops or pins a worker.",
        })
    };
    json!({
        "egress": {
            "mode": "public-only",
            "reason": format!("per app, PLATFORM_EGRESS (default off: the socket broker denies outbound network connections. On: a seccomp connect broker in the gateway allows TCP to public IPv4/IPv6 addresses and DNS (TCP/UDP port 53) to the {resolvers} resolver(s) in /etc/resolv.conf; loopback, private, CGNAT, link-local, metadata, multicast and reserved addresses are refused unless PLATFORM_LAN_EGRESS is on too. No per-host or sibling filtering. Startup always requires the broker's ready signal within the start deadline; if the broker exits later the app is health degraded, outbound fails closed and the worker is not restarted."),
        },
        // D38/D66: the opt-in LAN extension, honest about what it does and does not reach.
        "lan_egress": {
            "mode": "opt-in-per-app",
            "reason": "per app, PLATFORM_LAN_EGRESS (default off), and only effective while PLATFORM_EGRESS is on: it is a destination extension, never a way to enable networking. On: the same connector broker also allows TCP to RFC 1918 (10/8, 172.16/12, 192.168/16) and IPv6 unique-local (fc00::/7) addresses, IPv4-mapped forms included, on any port. Still refused: loopback (the management API and sibling workers), link-local, cloud metadata (including the unique-local fd00:ec2::/64), CGNAT, documentation and other reserved ranges, and this container's own interface addresses (the platform's listeners live there). No destination allowlist, port filter, custom DNS or service discovery. The decision is made on the address the worker connects to, at connect time, so a rebinding name cannot reach a refused destination. Changing it restarts a running worker once, which drops established connections; revoking it takes effect for every later connect.",
        },
        "isolation": isolation.status_json(),
        "cron_wake": cron_wake,
        "resource_limits": {
            "mode": "reactive",
            "reason": "no cgroup delegation in ordinary Docker: memory (PLATFORM_MEMORY_LIMIT) and storage allowance are sampled and the worker terminated behind the cooldown; memory also has a kernel RLIMIT_DATA backstop. CPU is observed only.",
        },
    })
}

/// D124: the memory the platform may use: the container's limit, or the machine's when none is
/// set or the limit is larger (cgroup v2, then v1).
fn memory_total() -> Option<u64> {
    let machine = std::fs::read_to_string("/proc/meminfo").ok().and_then(|t| {
        let kb = t.lines().find_map(|l| l.strip_prefix("MemTotal:"))?;
        Some(kb.trim().strip_suffix(" kB")?.parse::<u64>().ok()? * 1024)
    });
    let container = [
        "/sys/fs/cgroup/memory.max",
        "/sys/fs/cgroup/memory/memory.limit_in_bytes",
    ]
    .iter()
    .find_map(|p| std::fs::read_to_string(p).ok()?.trim().parse::<u64>().ok());
    machine.into_iter().chain(container).min()
}

/// D124: 512 MiB for the gateway, 256 MiB for each app awake. Advice only, never enforced.
fn suggested_workers(memory: u64) -> u64 {
    const MIB: u64 = 1024 * 1024;
    (memory.saturating_sub(512 * MIB) / (256 * MIB)).clamp(1, 256)
}

/// D33/D37: every limit with its honest kind. `capped` is false when the
/// operator has configured no worker cap (D54): then no platform limit is
/// enforced on workers, so the entry says so instead of claiming `hard`.
pub fn limits_json(capped: bool) -> Value {
    let worker_cap = if capped {
        json!({"name": "max_active_workers", "kind": "hard", "note": "admission: idle eviction, else 503 capacity"})
    } else {
        json!({"name": "max_active_workers", "kind": "unsupported", "note": "no cap configured: no platform-imposed worker limit; container and host resources still constrain workers. If a cap is set and saturated, a scheduled wake can miss its run (no replay)"})
    };
    json!([
        worker_cap,
        {"name": "concurrent_requests", "kind": "hard", "note": "admission: 128 per app, up to 1,024 per host; a request waits up to 5 s for a slot, else 503 capacity"},
        {"name": "exec_timeout", "kind": "hard", "note": "the app must start answering within it and not pause longer while sending; does not stop app code"},
        {"name": "open_files", "kind": "hard", "note": "kernel RLIMIT_NOFILE 1,024 per worker"},
        {"name": "threads", "kind": "hard", "note": "kernel RLIMIT_NPROC 256 per app; a worker that needs more stops (cooldown)"},
        {"name": "file_size", "kind": "hard", "note": "kernel RLIMIT_FSIZE 64 GiB per file; a backstop, not a quota"},
        {"name": "storage_allowance", "kind": "hard-at-upload-reactive-otherwise", "note": "uploads and imports are refused; app writes are sampled every 60 s and a running worker over it is terminated (cooldown)"},
        {"name": "storage_floor", "kind": "hard-at-upload-reactive-otherwise", "note": "uploads and portability writes are refused below it (with extraction headroom); activation checks it before starting"},
        {"name": "memory", "kind": "reactive", "note": "PLATFORM_MEMORY_LIMIT: RSS sampled every 2 s, a worker above it is terminated (cooldown); kernel RLIMIT_DATA backstop at the limit + 256 MiB; GOMEMLIMIT 90 %"},
        {"name": "oom_preference", "kind": "hard", "note": "kernel oom_score_adj 800 per worker: under container memory pressure a worker is killed before the gateway"},
        {"name": "cpu", "kind": "unsupported", "note": "sampled percentage only; GOMAXPROCS 2 bounds parallelism"},
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_suggested_worker_cap_follows_the_memory_available() {
        const GIB: u64 = 1024 * 1024 * 1024;
        assert_eq!(suggested_workers(3 * GIB), 10, "the Compose default");
        assert_eq!(suggested_workers(GIB / 4), 1);
        assert_eq!(
            suggested_workers(1024 * GIB),
            256,
            "the largest cap accepted"
        );
        assert!(memory_total().is_some_and(|m| m > GIB / 4));
    }

    /// Fake clock: instants are supplied explicitly, so no sleeping and no
    /// live targets. An observation just before the deadline must not defer
    /// enforcement; only the sampler's own sample re-arms the timer.
    #[test]
    fn storage_observations_never_rearm_enforcement() {
        let t0 = Instant::now();
        let at = |secs: u64| t0 + Duration::from_secs(secs);
        let small = Storage {
            data: 10,
            releases: 0,
            logs: 0,
        };
        let mut sample = ResourceSample::default();
        // Never enforced: due immediately.
        assert!(sample.storage_enforcement_due(t0, STORAGE_SAMPLE_EVERY));
        sample.record_enforcement_storage(t0, small);
        assert!(!sample.storage_enforcement_due(at(59), STORAGE_SAMPLE_EVERY));
        // Live observation at +59 s updates the reported value...
        sample.observe_storage(at(59), Storage { data: 20, ..small });
        assert_eq!(sample.storage.map(|(_, s)| s.data), Some(20));
        // ...but enforcement is still due at +60 s from the enforcement sample.
        assert!(sample.storage_enforcement_due(at(60), STORAGE_SAMPLE_EVERY));
        // The sampler's own sample re-arms only from its own time.
        sample.record_enforcement_storage(at(60), small);
        assert!(!sample.storage_enforcement_due(at(119), STORAGE_SAMPLE_EVERY));
        assert!(sample.storage_enforcement_due(at(120), STORAGE_SAMPLE_EVERY));
    }

    /// D155: the reported percentage is a moving average over the recent
    /// samples, not the last 2 s window, and a fresh worker starts clean.
    #[test]
    fn cpu_is_smoothed_over_the_recent_samples() {
        let t0 = Instant::now();
        let at = |secs: u64| t0 + Duration::from_secs(secs);
        let mut sample = ResourceSample::default();
        assert_eq!(reported_cpu(&sample), None);
        // One busy window: reported as-is until a second sample exists.
        sample.record_cpu(40.0, 2.0, at(0));
        assert_eq!(reported_cpu(&sample), Some(40.0));
        // Idle windows pull the average down gradually, not instantly.
        sample.record_cpu(0.0, 2.0, at(2));
        let after_one_idle = reported_cpu(&sample).unwrap();
        assert!(
            after_one_idle > 37.0 && after_one_idle < 40.0,
            "one idle 2 s window barely moves a 30 s average: {after_one_idle}"
        );
        for i in 3..=60 {
            sample.record_cpu(0.0, 2.0, at(i));
        }
        let settled = reported_cpu(&sample).unwrap();
        assert!(
            settled < 10.0,
            "sustained idle decays the average: {settled}"
        );
        // A late tick is weighted by its own elapsed time: one 30 s jump is
        // half the weight, not the same weight as a 2 s tick.
        let mut late = ResourceSample::default();
        late.record_cpu(100.0, 2.0, at(0));
        late.record_cpu(0.0, 30.0, at(30));
        assert!((reported_cpu(&late).unwrap() - 50.0).abs() < 0.001);
        // A restart starts from scratch.
        sample.reset_cpu();
        assert_eq!(reported_cpu(&sample), None);
        assert_eq!(sample.prev_ticks, None);
    }
}
