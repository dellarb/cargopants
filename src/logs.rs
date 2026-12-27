//! Retained, bounded, redacted app logs (D31, I14).
//!
//! One writer thread owns every file under `apps/<id>/logs/`. Producers (the worker pipe
//! readers and the lifecycle code) only ever `try_send` into a bounded queue, so a slow
//! disk or a slow API reader can never block a worker's output pipe. Readers (the
//! `GET /logs` handler) read segment files directly and tolerate a partial last line.

use crate::lifecycle::{redact, scrub};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, SyncSender},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub const MAX_LINE: usize = 8 * 1024;
pub const DEFAULT_MAX_BYTES: u64 = 20 * 1024 * 1024;
pub const MIN_MAX_BYTES: u64 = 1024 * 1024;
pub const MAX_MAX_BYTES: u64 = 10 * 1024 * 1024 * 1024;
pub const DEFAULT_MAX_AGE_DAYS: u64 = 14;
const SEGMENT_CAP: u64 = 1024 * 1024;
const QUEUE: usize = 8192;
/// How long a drop run must stop growing before it is summarised: one line per run.
const DROP_SETTLE: Duration = Duration::from_millis(250);
/// Sustained and burst output admitted per worker (D31).
const RATE_BYTES_PER_SEC: f64 = 1024.0 * 1024.0;
const BURST_BYTES: f64 = 2.0 * 1024.0 * 1024.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    App,
    Lifecycle,
}
impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::App => "app",
            Source::Lifecycle => "lifecycle",
        }
    }
    pub fn parse(s: &str) -> Option<Source> {
        match s {
            "app" => Some(Source::App),
            "lifecycle" => Some(Source::Lifecycle),
            _ => None,
        }
    }
}

#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, serde::Serialize, serde::Deserialize,
)]
pub enum Level {
    Debug,
    Info,
    Warn,
    Error,
}
impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Debug => "debug",
            Level::Info => "info",
            Level::Warn => "warn",
            Level::Error => "error",
        }
    }
    pub fn parse(s: &str) -> Option<Level> {
        match s {
            "debug" => Some(Level::Debug),
            "info" => Some(Level::Info),
            "warn" => Some(Level::Warn),
            "error" => Some(Level::Error),
            _ => None,
        }
    }
}

pub struct Entry {
    pub micros: u64,
    pub source: Source,
    pub level: Option<Level>,
    pub message: String,
    pub fields: Option<Value>,
}

pub fn now_micros() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}

pub fn micros_to_rfc3339(micros: u64) -> String {
    use time::format_description::well_known::Rfc3339;
    time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(micros) * 1000)
        .ok()
        .and_then(|t| t.format(&Rfc3339).ok())
        .unwrap_or_default()
}

pub fn rfc3339_to_micros(s: &str) -> Option<u64> {
    use time::format_description::well_known::Rfc3339;
    let t = time::OffsetDateTime::parse(s, &Rfc3339).ok()?;
    u64::try_from(t.unix_timestamp_nanos() / 1000).ok()
}

enum Msg {
    Entry(String, Entry),
    /// A worker's `app.output_dropped` summary: the writer composes the lifecycle entry.
    Drop(String, u64, u64),
    /// Delete every segment, then record `logs_cleared`.
    Clear(String, Option<String>, SyncSender<io::Result<()>>),
    Retire(String, SyncSender<io::Result<()>>),
    /// A barrier: answers with the backlog still queued behind it.
    Flush(mpsc::SyncSender<u64>),
    /// Apply age and size retention to every app directory.
    Sweep,
}

impl Msg {
    /// Only messages that carry log data make the queue busy; barriers and sweeps do not.
    fn is_counted(&self) -> bool {
        matches!(self, Msg::Entry(..) | Msg::Drop(..) | Msg::Clear(..))
    }
}

/// Result of a flush barrier: whether the writer also had nothing queued.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Flushed {
    Drained,
    Busy,
}

pub struct Limits {
    pub max_bytes: AtomicU64,
    pub max_age_days: AtomicU64,
}

pub struct LogStore {
    tx: SyncSender<Msg>,
    pub limits: Arc<Limits>,
    root: PathBuf,
    /// Entries refused because the queue was full (the disk could not keep up).
    pub queue_dropped: AtomicU64,
    /// Drop reports producers must not lose: a worker's sink hands them here as well as to
    /// the queue, so a flood is still accounted for when the queue itself is saturated.
    pending: Arc<Mutex<Vec<(String, u64, u64)>>>,
    /// Messages queued and not yet read by the writer ("is a flood still arriving?").
    backlog: Arc<AtomicU64>,
}

impl LogStore {
    /// `root` is the `apps/` directory.
    pub fn new(root: PathBuf, max_bytes: u64, max_age_days: u64) -> LogStore {
        Self::with_clear_event(
            root,
            max_bytes,
            max_age_days,
            crate::events::Event::LogsCleared.as_str(),
        )
    }

    /// As `new`, naming the event a clear records (the host log uses `host.logs_cleared`).
    pub fn with_clear_event(
        root: PathBuf,
        max_bytes: u64,
        max_age_days: u64,
        clear_event: &'static str,
    ) -> LogStore {
        let limits = Arc::new(Limits {
            max_bytes: AtomicU64::new(max_bytes),
            max_age_days: AtomicU64::new(max_age_days),
        });
        let pending = Arc::new(Mutex::new(Vec::new()));
        let backlog = Arc::new(AtomicU64::new(0));
        let (tx, rx) = mpsc::sync_channel::<Msg>(QUEUE);
        let mut writer = Writer {
            root: root.clone(),
            limits: limits.clone(),
            apps: HashMap::new(),
            pending: pending.clone(),
            backlog: backlog.clone(),
            coalesced: HashMap::new(),
            clear_event,
        };
        std::thread::Builder::new()
            .name("log-writer".into())
            .spawn(move || {
                let backlog = writer.backlog.clone();
                while let Ok(msg) = rx.recv() {
                    if msg.is_counted() {
                        backlog.fetch_sub(1, Ordering::AcqRel);
                    }
                    let flush = writer.handle(msg);
                    // A wake with nothing queued behind it ends any drop run: write its summary,
                    // and the summaries held back while the queue was full.
                    if backlog.load(Ordering::Acquire) == 0 {
                        writer.flush_coalesced();
                        for (app, lines, bytes) in writer.take_queued_drops() {
                            writer.write_drop(&app, lines, bytes);
                        }
                    }
                    if let Some(done) = flush {
                        let _ = done.send(backlog.load(Ordering::Acquire));
                    }
                }
                // The writer is going away: keep the last run's summary.
                writer.flush_coalesced();
            })
            .expect("log writer thread");
        LogStore {
            tx,
            limits,
            root,
            queue_dropped: AtomicU64::new(0),
            pending,
            backlog,
        }
    }

    /// A worker's rate-limit summary. Producers call this with their bucket lock released, so
    /// it may take the queue lock; it never waits on the disk or on a reader.
    pub fn drop_report(&self, app: &str, lines: u64, bytes: u64) {
        if self.try_queue(Msg::Drop(app.to_string(), lines, bytes)) {
            return;
        }
        // The queue is full (the worker is outpacing the disk): keep the summary out of band so
        // it is still written once the queue drains.
        let mut pending = self.pending.lock().expect("pending drops");
        if pending.len() < 256 {
            pending.push((app.to_string(), lines, bytes));
        }
    }

    /// Never blocks. Returns false when the queue was full and the entry was dropped.
    pub fn push(&self, app: &str, entry: Entry) -> bool {
        if self.try_queue(Msg::Entry(app.to_string(), entry)) {
            return true;
        }
        self.queue_dropped.fetch_add(1, Ordering::Relaxed);
        false
    }

    /// Hand a message to the writer without blocking. Only counted messages (entries and drop
    /// reports) make the queue "busy"; control messages leave the count alone.
    fn try_queue(&self, msg: Msg) -> bool {
        let counted = msg.is_counted();
        if counted {
            self.backlog.fetch_add(1, Ordering::AcqRel);
        }
        if self.tx.try_send(msg).is_ok() {
            return true;
        }
        if counted {
            self.backlog.fetch_sub(1, Ordering::AcqRel);
        }
        false
    }

    pub fn lifecycle(&self, app: &str, level: Level, message: String, fields: Value) {
        self.push(
            app,
            Entry {
                micros: now_micros(),
                source: Source::Lifecycle,
                level: Some(level),
                message,
                fields: Some(fields),
            },
        );
    }

    pub fn set_limits(&self, max_bytes: u64, max_age_days: u64) {
        self.limits.max_bytes.store(max_bytes, Ordering::Release);
        self.limits
            .max_age_days
            .store(max_age_days, Ordering::Release);
        self.try_queue(Msg::Sweep);
    }

    pub fn sweep(&self) {
        self.try_queue(Msg::Sweep);
    }

    /// Wait (bounded) until everything queued so far is on disk. Returns whether the writer had
    /// nothing left to do (a flood is not still arriving).
    pub fn flush_blocking(&self) -> Flushed {
        let (done, wait) = mpsc::sync_channel(1);
        // The barrier is served last and is not counted, so the backlog it observes excludes it.
        if self.tx.send(Msg::Flush(done)).is_err() {
            return Flushed::Busy;
        }
        match wait.recv_timeout(Duration::from_secs(3)) {
            Ok(0) => Flushed::Drained,
            _ => Flushed::Busy,
        }
    }

    fn control(&self, make: impl FnOnce(SyncSender<io::Result<()>>) -> Msg) -> io::Result<()> {
        let (done, wait) = mpsc::sync_channel(1);
        let msg = make(done);
        let counted = msg.is_counted();
        if counted {
            self.backlog.fetch_add(1, Ordering::AcqRel);
        }
        if self.tx.try_send(msg).is_err() {
            if counted {
                self.backlog.fetch_sub(1, Ordering::AcqRel);
            }
            return Err(io::Error::other("log writer unavailable"));
        }
        wait.recv_timeout(Duration::from_secs(5))
            .map_err(io::Error::other)?
    }

    pub fn clear_blocking(&self, app: &str, key_id: Option<&str>) -> io::Result<()> {
        self.control(|done| Msg::Clear(app.into(), key_id.map(str::to_string), done))
    }

    pub fn retire_blocking(&self, app: &str) -> io::Result<()> {
        self.control(|done| Msg::Retire(app.into(), done))
    }

    pub fn logs_dir(&self, app: &str) -> PathBuf {
        self.root.join(app).join("logs")
    }

    /// One page, newest first (D31).
    pub fn query_blocking(&self, app: &str, q: &Query) -> (Vec<Value>, Option<String>) {
        // A drop run that is still settling is written before the page is read, so a reader
        // right after a flood sees its summary. Once the queue has drained this quiet moment
        // lets the writer settle the run (it only settles when it wakes); a reader that arrives
        // while a flood is still running never waits for it.
        let drained = self.flush_blocking() == Flushed::Drained;
        if drained {
            std::thread::sleep(DROP_SETTLE + Duration::from_millis(50));
            self.flush_blocking();
        }
        read_page(
            &self.logs_dir(app),
            q,
            now_micros(),
            self.limits.max_age_days.load(Ordering::Acquire),
        )
    }
}

// ------------------------------------------------------------------ writer thread

struct Seg {
    first: u64,
    size: u64,
    path: PathBuf,
}

struct AppLog {
    dir: PathBuf,
    segs: Vec<Seg>,
    file: Option<File>,
    total: u64,
    last_n: u64,
}

struct Writer {
    root: PathBuf,
    limits: Arc<Limits>,
    apps: HashMap<String, AppLog>,
    pending: Arc<Mutex<Vec<(String, u64, u64)>>>,
    /// Messages queued and not yet read: while it is non-zero a flood is still arriving.
    backlog: Arc<AtomicU64>,
    /// Drop runs seen but not yet written, per app: lines, bytes, and when the run was last
    /// extended. One summary is written per run, never one per report.
    coalesced: HashMap<String, (u64, u64, Instant)>,
    /// The `fields.event` of the entry a clear leaves behind.
    clear_event: &'static str,
}

fn seg_name(first: u64) -> String {
    format!("seg-{first:020}.jsonl")
}
fn parse_seg_name(name: &str) -> Option<u64> {
    let n = name.strip_prefix("seg-")?.strip_suffix(".jsonl")?;
    (n.len() == 20).then(|| n.parse().ok()).flatten()
}

fn last_line_n(path: &Path) -> Option<u64> {
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let start = len.saturating_sub(64 * 1024);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut tail = String::new();
    f.read_to_string(&mut tail).ok()?;
    tail.lines()
        .rev()
        .find_map(|l| serde_json::from_str::<Value>(l).ok())
        .and_then(|v| v["n"].as_u64())
}

impl AppLog {
    fn load(dir: PathBuf) -> Option<AppLog> {
        if !dir.is_dir() {
            return None;
        }
        let mut segs = Vec::new();
        for e in fs::read_dir(&dir).ok()? {
            let e = e.ok()?;
            let name = e.file_name().to_string_lossy().into_owned();
            if let Some(first) = parse_seg_name(&name) {
                let size = e.metadata().map(|m| m.len()).unwrap_or(0);
                segs.push(Seg {
                    first,
                    size,
                    path: e.path(),
                });
            }
        }
        segs.sort_by_key(|s| s.first);
        let total = segs.iter().map(|s| s.size).sum();
        let last_n = segs
            .last()
            .map(|s| last_line_n(&s.path).unwrap_or(s.first))
            .unwrap_or(0);
        Some(AppLog {
            dir,
            segs,
            file: None,
            total,
            last_n,
        })
    }

    fn drop_oldest(&mut self) -> bool {
        if self.segs.is_empty() {
            return false;
        }
        if let Err(e) = fs::remove_file(&self.segs[0].path)
            && e.kind() != io::ErrorKind::NotFound
        {
            return false;
        }
        let s = self.segs.remove(0);
        self.total = self.total.saturating_sub(s.size);
        if self.segs.is_empty() {
            self.file = None;
        }
        true
    }
}

fn seg_limit(max_bytes: u64) -> u64 {
    SEGMENT_CAP.min(max_bytes / 4).max(4096)
}

impl Writer {
    fn handle(&mut self, msg: Msg) -> Option<SyncSender<u64>> {
        match msg {
            Msg::Entry(app, e) => {
                let _ = self.write(&app, e);
            }
            Msg::Drop(app, lines, bytes) => self.coalesce_drop(&app, lines, bytes),
            Msg::Clear(app, key, done) => {
                let _ = done.send(self.clear(&app, key.as_deref()));
            }
            Msg::Retire(app, done) => {
                self.apps.remove(&app);
                self.coalesced.remove(&app);
                self.pending
                    .lock()
                    .expect("pending drops")
                    .retain(|(id, _, _)| id != &app);
                let _ = done.send(Ok(()));
            }
            Msg::Flush(done) => return Some(done),
            Msg::Sweep => self.sweep(),
        }
        None
    }

    fn take_pending(&self) -> Vec<(String, u64, u64)> {
        let mut p = self.pending.lock().expect("pending drops");
        if p.is_empty() {
            Vec::new()
        } else {
            std::mem::take(&mut *p)
        }
    }

    /// One summary per drop run: a report extends the run already pending for that app; it is
    /// written once the queue has drained and the run has stopped growing for a moment.
    fn coalesce_drop(&mut self, app: &str, lines: u64, bytes: u64) {
        let now = Instant::now();
        let entry = self.coalesced.entry(app.to_string()).or_insert((0, 0, now));
        entry.0 = entry.0.saturating_add(lines);
        entry.1 = entry.1.saturating_add(bytes);
        entry.2 = now;
    }

    /// Write settled summaries once the queue has drained (the run ended).
    fn flush_coalesced(&mut self) {
        if self.backlog.load(Ordering::Acquire) > 0 {
            return;
        }
        let mut ready: Vec<(String, u64, u64)> = Vec::new();
        self.coalesced.retain(|app, (lines, bytes, last)| {
            if last.elapsed() < DROP_SETTLE {
                return true;
            }
            ready.push((app.clone(), *lines, *bytes));
            false
        });
        ready.sort();
        for (app, lines, bytes) in ready {
            self.write_drop(&app, lines, bytes);
        }
    }

    /// Summaries refused while the queue was full are written once entries can be accepted.
    fn take_queued_drops(&mut self) -> Vec<(String, u64, u64)> {
        if self.backlog.load(Ordering::Acquire) > 0 {
            return Vec::new();
        }
        self.take_pending()
    }

    /// The worker exceeded its output rate (D31): record one summary for the dropped run.
    fn write_drop(&mut self, app: &str, lines: u64, bytes: u64) {
        let _ = self.write(
            app,
            Entry {
                micros: now_micros(),
                source: Source::Lifecycle,
                level: Some(Level::Warn),
                message: format!(
                    "worker output exceeded the log rate limit: {lines} lines dropped"
                ),
                fields: Some(json!({
                    "event": crate::events::Event::OutputDropped.as_str(),
                    "lines": lines,
                    "bytes": bytes,
                })),
            },
        );
    }

    fn state(&mut self, app: &str) -> Option<&mut AppLog> {
        let gone = self.apps.get(app).is_some_and(|s| !s.dir.is_dir());
        if gone {
            self.apps.remove(app);
        }
        if !self.apps.contains_key(app) {
            let log = AppLog::load(self.root.join(app).join("logs"))?;
            self.apps.insert(app.to_string(), log);
        }
        self.apps.get_mut(app)
    }

    fn write(&mut self, app: &str, e: Entry) -> io::Result<()> {
        let max_bytes = self.limits.max_bytes.load(Ordering::Acquire);
        let max_age = self.limits.max_age_days.load(Ordering::Acquire);
        let Some(log) = self.state(app) else {
            return Err(io::Error::other("log directory unavailable"));
        };
        let n = e.micros.max(log.last_n + 1);
        let mut obj = json!({"n": n, "s": e.source.as_str(), "m": e.message});
        if let Some(l) = e.level {
            obj["l"] = json!(l.as_str());
        }
        if let Some(f) = e.fields {
            obj["f"] = f;
        }
        let mut line = obj.to_string();
        line.push('\n');
        let len = line.len() as u64;
        let limit = seg_limit(max_bytes);
        let active_full = log.segs.last().is_none_or(|s| s.size + len > limit);
        if log.file.is_none() || active_full {
            log.file = None;
            prune_age(log, max_age);
            // Make room before the new segment exists, so the directory never exceeds the bound.
            while log.total + limit > max_bytes {
                if !log.drop_oldest() {
                    return Err(io::Error::other("log retention failed"));
                }
            }
            let path = log.dir.join(seg_name(n));
            match OpenOptions::new().create_new(true).append(true).open(&path) {
                Ok(f) => {
                    log.file = Some(f);
                    log.segs.push(Seg {
                        first: n,
                        size: 0,
                        path,
                    });
                }
                Err(e) => return Err(e),
            }
        }
        let file = log.file.as_mut().expect("active segment");
        if let Err(e) = file.write_all(line.as_bytes()) {
            // Disk full or removed: forget the handle; the next entry retries a new segment.
            log.file = None;
            return Err(e);
        }
        log.last_n = n;
        log.total += len;
        if let Some(s) = log.segs.last_mut() {
            s.size += len;
        }
        Ok(())
    }

    fn clear(&mut self, app: &str, key: Option<&str>) -> io::Result<()> {
        let log = self
            .state(app)
            .ok_or_else(|| io::Error::other("log directory unavailable"))?;
        log.file = None;
        while !log.segs.is_empty() {
            if !log.drop_oldest() {
                return Err(io::Error::other("log removal failed"));
            }
        }
        let mut fields = json!({"event": self.clear_event});
        if let Some(k) = key {
            fields["key_id"] = json!(k);
        }
        self.write(
            app,
            Entry {
                micros: now_micros(),
                source: Source::Lifecycle,
                level: Some(Level::Info),
                message: "logs cleared".into(),
                fields: Some(fields),
            },
        )
    }

    fn sweep(&mut self) {
        let max_bytes = self.limits.max_bytes.load(Ordering::Acquire);
        let max_age = self.limits.max_age_days.load(Ordering::Acquire);
        let Ok(rd) = fs::read_dir(&self.root) else {
            return;
        };
        let names: Vec<String> = rd
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| !n.starts_with('.'))
            .collect();
        for app in names {
            let Some(log) = self.state(&app) else {
                continue;
            };
            prune_age(log, max_age);
            while log.total > max_bytes && log.drop_oldest() {}
        }
    }
}

fn prune_age(log: &mut AppLog, max_age_days: u64) {
    let Some(cutoff) = SystemTime::now().checked_sub(Duration::from_secs(max_age_days * 86400))
    else {
        return;
    };
    while let Some(s) = log.segs.first() {
        let old = fs::metadata(&s.path)
            .and_then(|m| m.modified())
            .is_ok_and(|t| t < cutoff);
        if !old || !log.drop_oldest() {
            break;
        }
    }
}

// ------------------------------------------------------------------ reading

#[derive(Default)]
pub struct Query {
    pub since: Option<u64>,
    pub until: Option<u64>,
    pub level: Option<Level>,
    pub source: Option<Source>,
    pub limit: usize,
    pub before: Option<u64>,
}

fn read_page(dir: &Path, q: &Query, now: u64, max_age_days: u64) -> (Vec<Value>, Option<String>) {
    let floor = now.saturating_sub(max_age_days.saturating_mul(86400 * 1_000_000));
    let mut segs: Vec<(u64, PathBuf)> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let first = parse_seg_name(&e.file_name().to_string_lossy())?;
            Some((first, e.path()))
        })
        .collect();
    segs.sort_by_key(|(first, _)| std::cmp::Reverse(*first));
    let mut out: Vec<Value> = Vec::new();
    let mut more = false;
    let mut upper = u64::MAX;
    'segments: for (first, path) in &segs {
        // Entries of this segment lie in [first, upper): skip or stop without reading it.
        if q.since.is_some_and(|s| upper <= s) {
            break;
        }
        let skip = q.until.is_some_and(|u| *first >= u) || q.before.is_some_and(|b| *first >= b);
        upper = *first;
        if skip {
            continue;
        }
        let Ok(text) = fs::read_to_string(path) else {
            continue;
        };
        for line in text.lines().rev() {
            let Ok(v) = serde_json::from_str::<Value>(line) else {
                continue; // a partial last line while the writer is appending
            };
            let Some(n) = v["n"].as_u64() else { continue };
            if n < floor || q.since.is_some_and(|s| n < s) {
                break 'segments; // newest first: everything older is out of range
            }
            if q.until.is_some_and(|u| n >= u) || q.before.is_some_and(|b| n >= b) {
                continue;
            }
            if q.source.is_some_and(|s| v["s"] != s.as_str()) {
                continue;
            }
            if let Some(min) = q.level {
                match v["l"].as_str().and_then(Level::parse) {
                    Some(l) if l >= min => {}
                    _ => continue,
                }
            }
            if out.len() == q.limit {
                more = true;
                break 'segments;
            }
            let mut e = json!({
                "time": micros_to_rfc3339(n),
                "source": v["s"],
                "message": v["m"],
            });
            e["level"] = v.get("l").cloned().unwrap_or(Value::Null);
            if let Some(f) = v.get("f") {
                e["fields"] = f.clone();
            }
            e["_n"] = json!(n);
            out.push(e);
        }
    }
    let next = more
        .then(|| out.last().and_then(|e| e["_n"].as_u64()))
        .flatten()
        .map(|n| n.to_string());
    for e in &mut out {
        e.as_object_mut().expect("entry").remove("_n");
    }
    (out, next)
}

// ------------------------------------------------------------------ ingestion

/// Severity from a leading token (`INFO`, `WARN`, `[ERROR]`, …) or a JSON `level` field.
pub fn detect_level(text: &str) -> Option<Level> {
    let t = text.trim_start();
    let name = |s: &str| match s {
        "DEBUG" | "debug" => Some(Level::Debug),
        "INFO" | "info" => Some(Level::Info),
        "WARN" | "WARNING" | "warn" | "warning" => Some(Level::Warn),
        "ERROR" | "error" => Some(Level::Error),
        _ => None,
    };
    if t.starts_with('{') {
        let v: Value = serde_json::from_str(t).ok()?;
        return v["level"]
            .as_str()
            .and_then(|l| name(&l.to_ascii_lowercase()));
    }
    t.split_whitespace()
        .take(4)
        .find_map(|tok| name(tok.trim_matches(|c: char| !c.is_ascii_alphanumeric())))
}

struct Bucket {
    tokens: f64,
    last: Instant,
    dropped_lines: u64,
    dropped_bytes: u64,
    /// When the current drop run was first reported (not when the sink was created).
    reported: Option<Instant>,
}

/// Per-worker ingestion point: redaction, level detection, flood control. Cheap to clone.
#[derive(Clone)]
pub struct LineSink {
    store: Arc<LogStore>,
    app: String,
    secrets: Arc<Vec<Vec<u8>>>,
    bucket: Arc<Mutex<Bucket>>,
    /// The bucket's clock. Production reads `Instant::now`; tests may freeze
    /// it so refill during a flood is exactly zero however long the loop
    /// takes under load (the admitted-bytes assertion is then about the
    /// burst, not about wall-clock speed).
    clock: Arc<dyn Fn() -> Instant + Send + Sync>,
}

impl LineSink {
    pub fn new(store: Arc<LogStore>, app: &str, secrets: &[String]) -> LineSink {
        LineSink::with_clock(store, app, secrets, Arc::new(Instant::now))
    }

    fn with_clock(
        store: Arc<LogStore>,
        app: &str,
        secrets: &[String],
        clock: Arc<dyn Fn() -> Instant + Send + Sync>,
    ) -> LineSink {
        let now = clock();
        LineSink {
            store,
            app: app.to_string(),
            secrets: Arc::new(
                secrets
                    .iter()
                    .filter(|s| !s.is_empty())
                    .map(|s| s.as_bytes().to_vec())
                    .collect(),
            ),
            bucket: Arc::new(Mutex::new(Bucket {
                tokens: BURST_BYTES,
                last: now,
                dropped_lines: 0,
                dropped_bytes: 0,
                reported: None,
            })),
            clock,
        }
    }

    /// One raw output line without its newline, already cut to `MAX_LINE`.
    pub fn line(&self, raw: &[u8], truncated: bool) {
        let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
        if raw.is_empty() {
            return;
        }
        let secrets: Vec<&[u8]> = self.secrets.iter().map(Vec::as_slice).collect();
        let mut message = redact(&scrub(raw, &secrets, false, false));
        if truncated {
            message.push_str(" … [truncated]");
        }
        let cost = raw.len() as f64 + 1.0;
        let accounted = (raw.len() as u64).min(MAX_LINE as u64);
        let (report, admitted) = {
            let mut b = self.bucket.lock().expect("log bucket");
            let now = (self.clock)();
            let refill = now.duration_since(b.last).as_secs_f64() * RATE_BYTES_PER_SEC;
            b.tokens = (b.tokens + refill).min(BURST_BYTES);
            b.last = now;
            if b.tokens < cost {
                let first = b.reported.is_none();
                b.dropped_lines += 1;
                b.dropped_bytes = b.dropped_bytes.saturating_add(accounted);
                // The first dropped line of a run is reported as it happens, so a flood is
                // accounted for even if the pipe never goes quiet; the rest of the run is
                // summarised at most once a second.
                (self.take_report(&mut b, first), false)
            } else {
                b.tokens -= cost;
                (self.take_report(&mut b, false), true)
            }
        };
        if let Some(r) = report {
            self.emit_drop(r);
        }
        if !admitted {
            return;
        }
        let level = detect_level(&message);
        self.store.push(
            &self.app,
            Entry {
                micros: now_micros(),
                source: Source::App,
                level,
                message,
                fields: None,
            },
        );
    }

    /// Take a pending report. `force` bypasses the pacing for the first drop or pipe closure.
    fn take_report(&self, b: &mut Bucket, force: bool) -> Option<(u64, u64)> {
        if b.dropped_lines == 0 {
            return None;
        }
        let now = (self.clock)();
        if !force
            && b.reported
                .is_some_and(|t| now.duration_since(t) < Duration::from_secs(1))
        {
            return None;
        }
        b.reported = Some(now);
        Some((
            std::mem::take(&mut b.dropped_lines),
            std::mem::take(&mut b.dropped_bytes),
        ))
    }

    fn emit_drop(&self, (lines, bytes): (u64, u64)) {
        self.store.drop_report(&self.app, lines, bytes);
    }

    /// The pipe went quiet: report drops still pending. The first dropped line already reported
    /// itself, so this only adds the tail of a run that spanned more than a second.
    pub fn tick(&self) {
        let report = {
            let mut b = self.bucket.lock().expect("log bucket");
            let report = self.take_report(&mut b, false);
            if (self.clock)().duration_since(b.last) >= Duration::from_secs(1) {
                b.reported = None;
            }
            report
        };
        if let Some(r) = report {
            self.emit_drop(r);
        }
    }

    /// The pipe closed: report whatever was dropped since the last report.
    pub fn finish(&self) {
        let report = {
            let mut b = self.bucket.lock().expect("log bucket");
            self.take_report(&mut b, true)
        };
        if let Some(r) = report {
            self.emit_drop(r);
        }
    }
}

/// Split a pipe into lines of at most `MAX_LINE` bytes and hand them to the sink.
pub struct LineSplitter {
    line: Vec<u8>,
    skipping: bool,
}
impl LineSplitter {
    pub fn new() -> LineSplitter {
        LineSplitter {
            line: Vec::new(),
            skipping: false,
        }
    }
    pub fn feed(&mut self, bytes: &[u8], sink: &LineSink) {
        for &b in bytes {
            if b == b'\n' {
                self.flush(sink);
            } else if self.line.len() < MAX_LINE {
                self.line.push(b);
            } else {
                self.skipping = true;
            }
        }
    }
    pub fn flush(&mut self, sink: &LineSink) {
        if !self.line.is_empty() {
            sink.line(&self.line, self.skipping);
        }
        self.line.clear();
        self.skipping = false;
    }
}
impl Default for LineSplitter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(max_bytes: u64) -> (tempfile::TempDir, Arc<LogStore>) {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("a1/logs")).unwrap();
        let s = Arc::new(LogStore::new(dir.path().to_path_buf(), max_bytes, 14));
        (dir, s)
    }
    fn entry(msg: &str, level: Option<Level>, source: Source) -> Entry {
        Entry {
            micros: now_micros(),
            source,
            level,
            message: msg.into(),
            fields: None,
        }
    }
    fn page(s: &LogStore, q: Query) -> Vec<String> {
        s.query_blocking("a1", &q)
            .0
            .iter()
            .map(|e| e["message"].as_str().unwrap().to_string())
            .collect()
    }
    fn q(limit: usize) -> Query {
        Query {
            limit,
            ..Default::default()
        }
    }

    #[test]
    fn levels_are_detected_from_leading_tokens_or_json() {
        assert_eq!(detect_level("INFO started"), Some(Level::Info));
        assert_eq!(
            detect_level("2026/12/11 10:00:00 ERROR boom"),
            Some(Level::Error)
        );
        assert_eq!(detect_level("[WARN] x"), Some(Level::Warn));
        assert_eq!(
            detect_level(r#"{"level":"DEBUG","m":1}"#),
            Some(Level::Debug)
        );
        assert_eq!(detect_level("hello world from the app"), None);
        assert_eq!(detect_level("a b c d e INFO"), None);
    }

    #[test]
    fn newest_first_filters_and_cursor_pages() {
        let (_d, s) = store(DEFAULT_MAX_BYTES);
        for i in 0..10 {
            let level = [
                None,
                Some(Level::Info),
                Some(Level::Warn),
                Some(Level::Error),
            ][i % 4];
            let source = if i % 5 == 0 {
                Source::Lifecycle
            } else {
                Source::App
            };
            s.push("a1", entry(&format!("m{i}"), level, source));
        }
        assert_eq!(page(&s, q(3)), ["m9", "m8", "m7"]);
        // Paging with the cursor yields every entry exactly once.
        let mut seen = Vec::new();
        let mut cursor = None;
        loop {
            let mut query = q(4);
            query.before = cursor;
            let (entries, next) = s.query_blocking("a1", &query);
            seen.extend(
                entries
                    .iter()
                    .map(|e| e["message"].as_str().unwrap().to_string()),
            );
            match next {
                Some(c) => cursor = Some(c.parse().unwrap()),
                None => break,
            }
        }
        assert_eq!(
            seen,
            ["m9", "m8", "m7", "m6", "m5", "m4", "m3", "m2", "m1", "m0"]
        );
        // Level is "at least"; unknown levels need no filter.
        let mut warn = q(100);
        warn.level = Some(Level::Warn);
        assert_eq!(page(&s, warn), ["m7", "m6", "m3", "m2"]);
        let mut life = q(100);
        life.source = Some(Source::Lifecycle);
        assert_eq!(page(&s, life), ["m5", "m0"]);
    }

    #[test]
    fn retention_never_exceeds_the_byte_bound_and_keeps_the_newest() {
        let (dir, s) = store(MIN_MAX_BYTES);
        let blob = "x".repeat(2000);
        for i in 0..4000 {
            s.push("a1", entry(&format!("{i} {blob}"), None, Source::App));
            if i % 500 == 499 {
                s.flush_blocking(); // keep the producer below the queue capacity
            }
        }
        s.flush_blocking();
        let total: u64 = fs::read_dir(dir.path().join("a1/logs"))
            .unwrap()
            .flatten()
            .map(|e| e.metadata().unwrap().len())
            .sum();
        assert!(total <= MIN_MAX_BYTES, "retained {total}");
        assert!(
            total > MIN_MAX_BYTES / 4,
            "bound is used, not wasted: {total}"
        );
        let newest = page(&s, q(1));
        assert!(newest[0].starts_with("3999 "), "{}", &newest[0][..10]);
        // The oldest are gone.
        let all = page(&s, q(1000));
        assert!(!all.iter().any(|m| m.starts_with("0 ")));
    }

    #[test]
    fn clear_removes_everything_and_leaves_one_entry() {
        let (_d, s) = store(DEFAULT_MAX_BYTES);
        for i in 0..20 {
            s.push("a1", entry(&format!("m{i}"), None, Source::App));
        }
        s.clear_blocking("a1", Some("k_abc")).unwrap();
        let (entries, next) = s.query_blocking("a1", &q(100));
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["message"], "logs cleared");
        assert_eq!(entries[0]["fields"]["event"], "app.logs_cleared");
        assert_eq!(entries[0]["fields"]["key_id"], "k_abc");
        assert!(next.is_none());
        // Output after the clear is retained normally.
        s.push("a1", entry("after", None, Source::App));
        assert_eq!(page(&s, q(10)), ["after", "logs cleared"]);
    }

    #[test]
    fn age_retention_hides_and_deletes_old_entries() {
        let (dir, s) = store(DEFAULT_MAX_BYTES);
        let old = now_micros() - 20 * 86400 * 1_000_000;
        s.push(
            "a1",
            Entry {
                micros: old,
                ..entry("ancient", None, Source::App)
            },
        );
        s.push("a1", entry("fresh", None, Source::App));
        assert_eq!(
            page(&s, q(10)),
            ["fresh"],
            "queries never return entries past the age"
        );
        // Back-date the segment file: the sweep deletes whole expired segments.
        s.flush_blocking();
        let seg = fs::read_dir(dir.path().join("a1/logs"))
            .unwrap()
            .flatten()
            .next()
            .unwrap()
            .path();
        let past = SystemTime::now() - Duration::from_secs(15 * 86400);
        File::options()
            .write(true)
            .open(&seg)
            .unwrap()
            .set_modified(past)
            .unwrap();
        s.sweep();
        s.flush_blocking();
        assert_eq!(fs::read_dir(dir.path().join("a1/logs")).unwrap().count(), 0);
    }

    #[test]
    fn shrinking_the_bound_prunes_on_the_next_sweep() {
        let (dir, s) = store(DEFAULT_MAX_BYTES);
        let blob = "y".repeat(4000);
        for i in 0..1000 {
            s.push("a1", entry(&format!("{i} {blob}"), None, Source::App));
            if i % 500 == 499 {
                s.flush_blocking();
            }
        }
        s.flush_blocking();
        s.set_limits(MIN_MAX_BYTES, 14);
        s.flush_blocking();
        let total: u64 = fs::read_dir(dir.path().join("a1/logs"))
            .unwrap()
            .flatten()
            .map(|e| e.metadata().unwrap().len())
            .sum();
        assert!(total <= MIN_MAX_BYTES, "{total}");
    }

    #[test]
    fn sink_redacts_secrets_tokens_and_cuts_long_lines() {
        let (_d, s) = store(DEFAULT_MAX_BYTES);
        let sink = LineSink::new(s.clone(), "a1", &["hunter2-secret-value".to_string()]);
        let mut split = LineSplitter::new();
        split.feed(
            b"INFO connecting with hunter2-secret-value now\nvisit /_/#/pbinstall/abc.def-ghi ok\n",
            &sink,
        );
        split.feed(&vec![b'z'; MAX_LINE * 3], &sink);
        split.feed(b"\nlast\n", &sink);
        let got = page(&s, q(10));
        assert_eq!(got.len(), 4);
        assert_eq!(got[3], "INFO connecting with [secret] now");
        assert_eq!(got[2], "visit /_/#/pbinstall/[redacted] ok");
        assert!(
            got[1].ends_with("… [truncated]") && got[1].len() < MAX_LINE + 40,
            "{}",
            got[1].len()
        );
        assert_eq!(got[0], "last");
        let (entries, _) = s.query_blocking("a1", &q(10));
        assert_eq!(entries[3]["level"], "info");
        assert_eq!(entries[2]["level"], Value::Null);
    }

    #[test]
    fn a_flood_is_rate_limited_and_summarised_without_blocking() {
        let (dir, s) = store(DEFAULT_MAX_BYTES);
        // Frozen bucket clock: the loop below admits exactly the burst,
        // however long it takes under load. With the real clock the refill
        // grows with elapsed time, so the admitted-bytes bound would be a
        // timing assertion, not a rate-limit assertion.
        let frozen = Arc::new(Mutex::new(Instant::now()));
        let clock = {
            let frozen = frozen.clone();
            Arc::new(move || *frozen.lock().unwrap())
        };
        let sink = LineSink::with_clock(s.clone(), "a1", &[], clock);
        let started = Instant::now();
        let line = vec![b'f'; 1000];
        for _ in 0..20_000 {
            sink.line(&line, false); // 20 MB of output within moments
        }
        sink.finish();
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "producers never wait"
        );
        s.flush_blocking();
        let drops = || {
            let mut life = q(100);
            life.source = Some(Source::Lifecycle);
            let (entries, _) = s.query_blocking("a1", &life);
            entries
                .into_iter()
                .filter(|e| e["fields"]["event"] == "app.output_dropped")
                .collect::<Vec<_>>()
        };
        let reported = drops();
        assert!(!reported.is_empty());
        let total: u64 = reported
            .iter()
            .map(|e| e["fields"]["lines"].as_u64().unwrap())
            .sum();
        assert!(total > 10_000, "{total}");
        // The first drop is reported as it happens: even without a quiet pipe or a close,
        // the flood is accounted for, and the summaries are bounded.
        assert!(reported.len() <= 3, "{} summaries", reported.len());
        let total_disk: u64 = fs::read_dir(dir.path().join("a1/logs"))
            .unwrap()
            .flatten()
            .map(|e| e.metadata().unwrap().len())
            .sum();
        assert!(
            total_disk < 4 * 1024 * 1024,
            "admitted ≈ the burst, not the flood: {total_disk}"
        );
    }

    #[test]
    fn a_flood_that_never_goes_quiet_still_reports_its_drops() {
        let (_d, s) = store(DEFAULT_MAX_BYTES);
        // Keep the entire burst in one interval. A slow producer can otherwise
        // cross the report boundary on its last line and clear the counter.
        let now = Arc::new(Mutex::new(Instant::now()));
        let clock = {
            let now = now.clone();
            Arc::new(move || *now.lock().unwrap())
        };
        let sink = LineSink::with_clock(s.clone(), "a1", &[], clock);
        let line = vec![b'f'; 1000];
        // The first drop is reported immediately. Simulate the next report interval
        // without quieting or closing the pipe.
        for _ in 0..20_000 {
            sink.line(&line, false);
        }
        {
            let bucket = sink.bucket.lock().unwrap();
            assert!(bucket.reported.is_some());
            assert!(bucket.dropped_lines > 0);
        }
        *now.lock().unwrap() += Duration::from_secs(1);
        sink.line(&line, false);
        s.flush_blocking();
        let mut life = q(100);
        life.source = Some(Source::Lifecycle);
        let (entries, _) = s.query_blocking("a1", &life);
        let lines: u64 = entries
            .iter()
            .filter(|e| e["fields"]["event"] == "app.output_dropped")
            .map(|e| e["fields"]["lines"].as_u64().unwrap())
            .sum();
        assert!(lines > 10_000, "dropped lines are accounted for: {lines}");
        // Whatever the flood admitted is retained and still readable.
        let mut app = q(5);
        app.source = Some(Source::App);
        let (kept, _) = s.query_blocking("a1", &app);
        assert!(!kept.is_empty());
    }

    #[test]
    fn retiring_an_app_closes_the_old_segment_before_id_reuse() {
        let (dir, s) = store(DEFAULT_MAX_BYTES);
        s.push("a1", entry("old", None, Source::App));
        s.retire_blocking("a1").unwrap();
        fs::remove_dir_all(dir.path().join("a1")).unwrap();
        fs::create_dir_all(dir.path().join("a1/logs")).unwrap();
        s.push("a1", entry("new", None, Source::App));
        assert_eq!(s.query_blocking("a1", &q(10)).0[0]["message"], "new");
    }

    #[test]
    fn failed_clear_is_reported_and_retried() {
        let (_dir, s) = store(DEFAULT_MAX_BYTES);
        s.push("a1", entry("old", None, Source::App));
        s.flush_blocking();
        let path = fs::read_dir(s.logs_dir("a1"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(s.clear_blocking("a1", None).is_err());
        assert!(s.clear_blocking("a1", None).is_err());
        fs::remove_dir(&path).unwrap();
        s.clear_blocking("a1", None).unwrap();
    }

    #[test]
    fn a_deleted_app_directory_is_not_recreated() {
        let (dir, s) = store(DEFAULT_MAX_BYTES);
        s.push("a1", entry("one", None, Source::App));
        s.flush_blocking();
        fs::remove_dir_all(dir.path().join("a1")).unwrap();
        s.push("a1", entry("two", None, Source::App));
        s.flush_blocking();
        assert!(!dir.path().join("a1").exists());
    }

    #[test]
    fn sequence_numbers_survive_a_restart_of_the_writer() {
        let (dir, s) = store(DEFAULT_MAX_BYTES);
        for i in 0..5 {
            s.push("a1", entry(&format!("old{i}"), None, Source::App));
        }
        s.flush_blocking();
        drop(s);
        let s = LogStore::new(dir.path().to_path_buf(), DEFAULT_MAX_BYTES, 14);
        s.push("a1", entry("new", None, Source::App));
        let got: Vec<String> = s
            .query_blocking("a1", &q(10))
            .0
            .iter()
            .map(|e| e["message"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(got.first().map(String::as_str), Some("new"));
        assert_eq!(got.len(), 6);
    }
}
