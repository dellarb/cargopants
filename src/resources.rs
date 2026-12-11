//! Live resources and storage (D32, D33): the latest sample only, never a history.
//! One sampling loop (driven by the reconciler tick) reads `/proc/<pid>` of running
//! workers every few seconds and walks app directories for storage once a minute.

use crate::{events::Event, logs::Level, platform::*};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::MetadataExt,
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

/// Sum of regular-file sizes below `dir`; symlinks are never followed.
pub fn walk_bytes(dir: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let Ok(m) = fs::symlink_metadata(e.path()) else {
                continue;
            };
            if m.is_dir() {
                stack.push(e.path());
            } else if m.is_file() {
                total = total.saturating_add(m.size());
            }
        }
    }
    total
}

pub fn app_storage(app_dir: &Path) -> Storage {
    Storage {
        data: walk_bytes(&app_dir.join("pb_data")) + walk_bytes(&app_dir.join("tmp")),
        releases: walk_bytes(&app_dir.join("releases")),
        logs: walk_bytes(&app_dir.join("logs")),
    }
}

impl Platform {
    /// Re-walk one app's directories now (blocking work off the async threads).
    pub async fn refresh_storage(&self, id: &str) -> Option<Storage> {
        let rt = self.existing_runtime(id)?;
        let dir = self.app_dir(id);
        let s = tokio::task::spawn_blocking(move || app_storage(&dir))
            .await
            .ok()?;
        rt.sample.lock().expect("sample").storage = Some((Instant::now(), s));
        if let Some(route) = self.route_snapshot().values().find(|r| r.id == id) {
            self.flag_over_allowance(route, s);
        }
        Some(s)
    }

    pub fn stored_storage(&self, id: &str) -> Option<Storage> {
        let rt = self.existing_runtime(id)?;
        rt.sample.lock().expect("sample").storage.map(|(_, s)| s)
    }

    /// The contract's `AppResources` from the latest samples.
    pub fn resources_json(&self, id: &str, allowance: Option<u64>) -> Value {
        let Some(rt) = self.existing_runtime(id) else {
            return Value::Null;
        };
        let (sample_rss, sample_cpu, storage) = {
            let s = rt.sample.lock().expect("sample");
            (s.rss_bytes, s.cpu_percent, s.storage.map(|(_, s)| s))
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
        let mut out = json!({
            "rss_bytes": if running { json!(sample_rss) } else { Value::Null },
            "cpu_percent": if running { json!(sample_cpu) } else { Value::Null },
            "uptime_seconds": uptime,
            "last_activity_at": last_activity,
            "http_inflight": ordinary,
            "sse_streams": inflight.saturating_sub(ordinary),
            "next_wake_at": Value::Null,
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
        let free = crate::activation::free_bytes(&self.paths.data).unwrap_or(0);
        let total = fs_total_bytes(&self.paths.data).unwrap_or(0);
        let floor = self.storage_floor.load(Ordering::Acquire);
        json!({
            "free_bytes": free,
            "total_bytes": total,
            "storage_floor_bytes": floor,
            "below_floor": free < floor,
            "active_workers": self.capacity.active.load(Ordering::Acquire),
            "max_active_workers": self.capacity.max.load(Ordering::Acquire),
            "apps": apps,
            "limits": limits_json(),
            "capabilities": {
                "egress": {"mode": "unsupported", "reason": "Phase 4: workers cannot open outbound connections"},
                "cron_wake": {"mode": "unsupported", "reason": "Phase 4: use always-on for scheduled jobs"},
                "resource_limits": {"mode": "reactive", "reason": "memory and CPU are observed, not limited; storage is limited at uploads and flagged when exceeded"},
            },
        })
    }

    /// One pass of the sampling framework (D33). Cheap: `/proc` reads for running workers,
    /// plus at most the due storage walks.
    pub async fn sample_resources(self: &std::sync::Arc<Self>, tick: u64) {
        let routes = self.route_snapshot();
        let mut due_storage = Vec::new();
        for route in routes.values() {
            let rt = &route.runtime;
            if let Ok(slot) = rt.worker.try_lock()
                && let Some(w) = slot.as_ref()
                && let Some(pid) = w.child.id()
            {
                let sampled = read_proc(pid);
                let mut s = rt.sample.lock().expect("sample");
                if let Some((rss, ticks)) = sampled {
                    s.rss_bytes = Some(rss);
                    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
                    if let Some((prev, at)) = s.prev_ticks {
                        let dt = at.elapsed().as_secs_f64();
                        if dt > 0.0 {
                            s.cpu_percent = Some(
                                ((ticks.saturating_sub(prev)) as f64 / hz / dt * 100.0).max(0.0),
                            );
                        }
                    }
                    s.prev_ticks = Some((ticks, Instant::now()));
                }
            } else if rt.worker.try_lock().is_ok() {
                let mut s = rt.sample.lock().expect("sample");
                s.rss_bytes = None;
                s.cpu_percent = None;
                s.prev_ticks = None;
            }
            let stale = rt
                .sample
                .lock()
                .expect("sample")
                .storage
                .is_none_or(|(at, _)| at.elapsed() >= STORAGE_SAMPLE_EVERY);
            // Stagger first samples across ticks so a start with many apps does not walk them all at once.
            if stale && (tick as usize + route.id.len()).is_multiple_of(4) {
                due_storage.push(route.clone());
            }
        }
        for route in due_storage {
            self.refresh_storage(&route.id).await;
        }
        self.check_host_floor();
    }

    /// Reactive limit (D32): flag and log an app over its allowance; terminate nothing.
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
                "storage {} bytes exceeds the allowance of {allowance} bytes (reactive: nothing was stopped)",
                s.total()
            ),
            json!({"total_bytes": s.total(), "allowance_bytes": allowance, "data": s.data, "releases": s.releases, "logs": s.logs}),
        );
    }

    fn check_host_floor(&self) {
        let floor = self.storage_floor.load(Ordering::Acquire);
        let Ok(free) = crate::activation::free_bytes(&self.paths.data) else {
            return;
        };
        let below = free < floor;
        let was = self.below_floor.swap(below, Ordering::AcqRel);
        if below && !was {
            eprintln!(
                "event {}: free space {free} bytes is below the floor of {floor} bytes",
                Event::StorageFloorCrossed.as_str()
            );
        }
    }
}

fn fs_total_bytes(path: &Path) -> std::io::Result<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(std::io::Error::other)?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(s.f_blocks.saturating_mul(s.f_frsize))
}

/// D33: every limit with its honest kind.
pub fn limits_json() -> Value {
    json!([
        {"name": "max_active_workers", "kind": "hard", "note": "admission: idle eviction, else 503 capacity"},
        {"name": "concurrent_requests", "kind": "hard", "note": "admission: 16 per app, 128 per host, else 503 capacity"},
        {"name": "exec_timeout", "kind": "hard", "note": "gateway response deadline; does not stop app code"},
        {"name": "open_files", "kind": "hard", "note": "kernel RLIMIT_NOFILE 512 per worker"},
        {"name": "file_size", "kind": "hard", "note": "kernel RLIMIT_FSIZE 2 GiB per file; a backstop, not a quota"},
        {"name": "storage_allowance", "kind": "hard-at-upload-reactive-otherwise", "note": "uploads are refused; app writes are only sampled and flagged"},
        {"name": "storage_floor", "kind": "hard-at-upload-reactive-otherwise", "note": "uploads and activation are refused below it; otherwise only reported"},
        {"name": "memory", "kind": "unsupported", "note": "RSS is observed; PLATFORM_MEMORY_LIMIT is not available"},
        {"name": "cpu", "kind": "unsupported", "note": "sampled percentage only"},
    ])
}
