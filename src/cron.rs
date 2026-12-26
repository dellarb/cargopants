//! Scheduled-job wake (D36). PocketBase owns and runs every job; the platform only learns the
//! schedules from the running worker and, when the host setting allows scheduled sleep,
//! wakes an on-demand app shortly before a job is due and keeps it awake while a job runs;
//! otherwise a known-scheduled app is kept awake throughout. There is no job engine and no
//! source parsing.
//!
//! Discovery: an image-owned hook (copied next to the release's `pb_hooks` in the per-app,
//! platform-owned stock-shaped worker root, D47) writes PocketBase's own `$app.cron().jobs()` list into the
//! worker's temp directory on the first request a new worker serves (the gateway's readiness
//! check), and again every minute while it runs. It also wraps each app job so a run leaves a
//! `run-*` marker while it executes. Expressions are evaluated here with PocketBase's own
//! grammar and semantics (`tools/cron`, v0.43.1) in UTC, the worker's and PocketBase's default.
//!
//! An app may move PocketBase's ticker to another zone (`$app.cron().setTimezone`). PocketBase
//! has no way to read it back, so wakes cannot be planned for such a release (D141).

use serde::Deserialize;
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use time::{OffsetDateTime, Time};

/// Wake this long before a due minute (a cold start is ~50 ms; migrations may take longer).
pub const WAKE_LEAD: Duration = Duration::from_secs(30);
/// Keep the app awake this long after the due minute so a job can start and leave its marker
/// (PocketBase's ticker fires at second 0; the marker is written as the job starts).
pub const WAKE_HOLD: Duration = Duration::from_secs(20);
/// Name of the platform's own reporting job, never woken for.
pub const REPORT_JOB: &str = "__platform_cron_report__";
/// Directory under the worker's temp dir that the hook writes.
pub const REPORT_DIR: &str = ".platform-cron";
/// The image-owned hook files (copied into the composed `pb_hooks`).
pub const HOOK_FILES: [&str; 2] = ["_platform_cron.pb.js", "_platform_cron.js"];
const MAX_REPORT_BYTES: u64 = 256 * 1024;

/// One parsed PocketBase cron expression: bit sets of allowed values.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Schedule {
    minutes: u64,
    hours: u64,
    days: u64,
    months: u64,
    weekdays: u64,
}

/// PocketBase's macros (`tools/cron/schedule.go`).
fn macro_expr(expr: &str) -> Option<&'static str> {
    Some(match expr {
        "@yearly" | "@annually" => "0 0 1 1 *",
        "@monthly" => "0 0 1 * *",
        "@weekly" => "0 0 * * 0",
        "@daily" | "@midnight" => "0 0 * * *",
        "@hourly" => "0 * * * *",
        _ => return None,
    })
}

/// Go's `strconv.Atoi` for the inputs a cron segment can hold (optional sign, digits).
fn atoi(s: &str) -> Option<i64> {
    let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn segment(seg: &str, min: i64, max: i64) -> Option<u64> {
    let mut slots = 0u64;
    for part in seg.split(',') {
        let step_parts: Vec<&str> = part.split('/').collect();
        let step = match step_parts.len() {
            1 => 1,
            2 => {
                let s = atoi(step_parts[1])?;
                if s < 1 || s > max {
                    return None;
                }
                s
            }
            _ => return None,
        };
        let (lo, hi) = if step_parts[0] == "*" {
            (min, max)
        } else {
            let range: Vec<&str> = step_parts[0].split('-').collect();
            match range.len() {
                1 => {
                    if step != 1 {
                        return None;
                    }
                    let v = atoi(range[0])?;
                    if v < min || v > max {
                        return None;
                    }
                    (v, v)
                }
                2 => {
                    let lo = atoi(range[0])?;
                    if lo < min || lo > max {
                        return None;
                    }
                    let hi = atoi(range[1])?;
                    if hi < lo || hi > max {
                        return None;
                    }
                    (lo, hi)
                }
                _ => return None,
            }
        };
        let mut i = lo;
        while i <= hi {
            slots |= 1 << i;
            i += step;
        }
    }
    Some(slots)
}

impl Schedule {
    /// The expressions PocketBase accepts, with the same meaning; `None` otherwise.
    pub fn parse(expr: &str) -> Option<Schedule> {
        let expr = macro_expr(expr).unwrap_or(expr);
        let s: Vec<&str> = expr.split(' ').collect();
        if s.len() != 5 {
            return None;
        }
        Some(Schedule {
            minutes: segment(s[0], 0, 59)?,
            hours: segment(s[1], 0, 23)?,
            days: segment(s[2], 1, 31)?,
            months: segment(s[3], 1, 12)?,
            weekdays: segment(s[4], 0, 6)?,
        })
    }

    /// PocketBase's `IsDue`: every field must match (day-of-month AND day-of-week).
    pub fn is_due(&self, t: OffsetDateTime) -> bool {
        self.minutes & (1 << t.minute()) != 0
            && self.hours & (1 << t.hour()) != 0
            && self.days & (1 << t.day()) != 0
            && self.weekdays & (1 << t.weekday().number_days_from_sunday()) != 0
            && self.months & (1 << u8::from(t.month())) != 0
    }

    /// The first due minute at or after `from` (UTC, whole minutes), within about five years.
    pub fn next_due(&self, from: OffsetDateTime) -> Option<OffsetDateTime> {
        let from = from.to_offset(time::UtcOffset::UTC);
        let mut day = from.date();
        let first_minute = from.time().hour() as u32 * 60
            + from.time().minute() as u32
            + u32::from(from.time().second() > 0 || from.time().nanosecond() > 0);
        for d in 0..(366 * 5) {
            let probe = day.midnight().assume_utc();
            let date_ok = self.days & (1 << day.day()) != 0
                && self.months & (1 << u8::from(day.month())) != 0
                && self.weekdays & (1 << probe.weekday().number_days_from_sunday()) != 0;
            if date_ok {
                let start = if d == 0 { first_minute } else { 0 };
                for m in start..(24 * 60) {
                    let (h, min) = ((m / 60) as u8, (m % 60) as u8);
                    if self.hours & (1 << h) != 0 && self.minutes & (1 << min) != 0 {
                        let t = Time::from_hms(h, min, 0).ok()?;
                        return Some(day.with_time(t).assume_utc());
                    }
                }
            }
            day = day.next_day()?;
        }
        None
    }
}

/// A job as PocketBase reports it (`Job.MarshalJSON`: id + expression).
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, serde::Serialize)]
pub struct Job {
    pub id: String,
    pub expression: String,
}

#[derive(Deserialize)]
struct Report {
    v: u32,
    jobs: Vec<Job>,
}

/// PocketBase's internal maintenance jobs (`__pb…`) and the platform's reporter never wake an
/// app; they run whenever it is awake.
pub fn is_app_job(id: &str) -> bool {
    !id.starts_with("__pb") && id != REPORT_JOB
}

/// What one look at a worker's report directory found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Observed {
    /// Jobs registered by the time the worker served its first request.
    pub first: Option<Vec<Job>>,
    /// Jobs registered at the last periodic report.
    pub latest: Option<Vec<Job>>,
    /// Jobs currently running (markers).
    pub running: usize,
}

/// Read a small regular file the worker may have written, never following a symlink.
fn read_report(path: &Path) -> Option<Vec<Job>> {
    use std::{io::Read, os::unix::fs::OpenOptionsExt};
    let f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let meta = f.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_REPORT_BYTES {
        return None;
    }
    let mut text = String::new();
    f.take(MAX_REPORT_BYTES).read_to_string(&mut text).ok()?;
    let r: Report = serde_json::from_str(&text).ok()?;
    (r.v == 1).then_some(r.jobs)
}

/// Look at `<worker tmp>/.platform-cron` (app-writable: bounded, no symlinks followed).
pub fn observe(worker_tmp: &Path) -> Observed {
    let dir = worker_tmp.join(REPORT_DIR);
    let Ok(meta) = fs::symlink_metadata(&dir) else {
        return Observed::default();
    };
    if !meta.is_dir() {
        return Observed::default();
    }
    let running = fs::read_dir(&dir)
        .map(|rd| {
            rd.flatten()
                .take(10_000)
                .filter(|e| e.file_name().to_string_lossy().starts_with("run-"))
                .count()
        })
        .unwrap_or(0);
    Observed {
        first: read_report(&dir.join("first.json")),
        latest: read_report(&dir.join("report.json")),
        running,
    }
}

/// Remove what a previous worker left (called before every start; no worker is running).
pub fn reset(worker_tmp: &Path) {
    let dir = worker_tmp.join(REPORT_DIR);
    if fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
        let _ = crate::release::remove_tree(&dir);
    } else {
        let _ = fs::remove_file(&dir);
    }
}

/// Per-app discovery outcome, durable in the platform DB (`cron_schedules`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// No worker of the active release has reported yet.
    Unknown(String),
    /// The release registers no app jobs.
    None,
    /// Wakes are planned from these jobs.
    Scheduled,
    /// A registered job was added or changed after startup (a cold start may not register it)
    /// or cannot be evaluated: the app is kept awake while that job is registered.
    Fallback(String),
}
impl Status {
    pub fn as_str(&self) -> &'static str {
        match self {
            Status::Unknown(_) => "unknown",
            Status::None => "none",
            Status::Scheduled => "scheduled",
            Status::Fallback(_) => "always-on-fallback",
        }
    }
    pub fn reason(&self) -> Option<&str> {
        match self {
            Status::Unknown(r) | Status::Fallback(r) => Some(r),
            _ => None,
        }
    }
    pub fn from_db(status: &str, reason: Option<String>) -> Status {
        let r = reason.unwrap_or_default();
        match status {
            "none" => Status::None,
            "scheduled" => Status::Scheduled,
            "fallback" => Status::Fallback(r),
            _ => Status::Unknown(r),
        }
    }
    pub fn db_name(&self) -> &'static str {
        match self {
            Status::Fallback(_) => "fallback",
            Status::Unknown(_) => "unknown",
            Status::None => "none",
            Status::Scheduled => "scheduled",
        }
    }
}

/// The discovered schedule of one app's release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Discovery {
    pub version: String,
    pub jobs: Vec<Job>,
    pub status: Status,
}

impl Discovery {
    /// Classify a worker's reports for `version`: `first` is what it had registered at startup,
    /// `latest` what it has registered now (absent: unchanged). The jobs, and so the planned
    /// wakes, are always the current ones; a removed or replaced startup job is forgotten.
    pub fn from_reports(version: &str, first: &[Job], latest: Option<&[Job]>) -> Discovery {
        let mut jobs: Vec<Job> = latest
            .unwrap_or(first)
            .iter()
            .filter(|j| is_app_job(&j.id))
            .cloned()
            .collect();
        jobs.sort_by(|a, b| a.id.cmp(&b.id));
        let status = if let Some(bad) = jobs
            .iter()
            .find(|j| Schedule::parse(&j.expression).is_none())
        {
            Status::Fallback(format!(
                "job {:?} has an expression the platform cannot evaluate; the app is kept awake while it is registered",
                bad.id
            ))
        } else if let Some(late) = jobs.iter().find(|j| !first.contains(j)) {
            Status::Fallback(format!(
                "job {:?} was registered or changed after startup, so a cold start may not register it; the app is kept awake while it is registered",
                late.id
            ))
        } else if jobs.is_empty() {
            Status::None
        } else {
            Status::Scheduled
        };
        Discovery {
            version: version.into(),
            jobs,
            status,
        }
    }

    /// D141: a release that sets the cron timezone is never planned in UTC: while it has jobs
    /// the app is kept awake and PocketBase runs them in its own zone.
    pub fn pin_timezone(mut self, sets_timezone: bool) -> Discovery {
        if sets_timezone && self.status == Status::Scheduled {
            self.status = Status::Fallback(
                "the release calls setTimezone on the cron scheduler, which PocketBase cannot report back, so wakes cannot be planned; the app is kept awake while it has scheduled jobs".into(),
            );
        }
        self
    }

    /// The earliest due minute at or after `from` among the app jobs.
    pub fn next_due(&self, from: OffsetDateTime) -> Option<OffsetDateTime> {
        if self.status != Status::Scheduled {
            return None;
        }
        self.jobs
            .iter()
            .filter_map(|j| Schedule::parse(&j.expression)?.next_due(from))
            .min()
    }
}

/// D141: whether the release's server-side code names `setTimezone`. A plain text search, not
/// parsing: any mention counts (even a comment, or `"UTC"`), and an unreadable tree counts too,
/// because the mistake that costs a missed job is the other one.
pub fn sets_timezone(release: &Path) -> bool {
    fn scan(dir: &Path) -> std::io::Result<bool> {
        const NEEDLE: &[u8] = b"setTimezone";
        for e in fs::read_dir(dir)? {
            let e = e?;
            let kind = e.file_type()?;
            let found = if kind.is_dir() {
                scan(&e.path())?
            } else {
                kind.is_file()
                    && fs::read(e.path())?
                        .windows(NEEDLE.len())
                        .any(|w| w == NEEDLE)
            };
            if found {
                return Ok(true);
            }
        }
        Ok(false)
    }
    ["pb_hooks", "pb_migrations"]
        .iter()
        .any(|name| match scan(&release.join(name)) {
            Ok(found) => found,
            Err(e) => e.kind() != std::io::ErrorKind::NotFound,
        })
}

/// Scheduled-sleep-off policy (D36): while the host setting
/// `scheduled_jobs_may_sleep` is off, an app whose active release has *known*
/// registered jobs is kept awake so PocketBase can run them. That covers the
/// always-on-fallback (jobs registered/changed after startup, or an
/// expression that cannot be evaluated). Unknown discovery (no report yet,
/// or the release blocks the reporting hook) and a reported `none` are not
/// pinned: they keep normal on-demand sleep, and schedules that cannot be
/// reliably detected belong in explicit `always-on` mode. A schedule stored
/// for another release never counts.
pub fn kept_awake_without_wake(
    discovery: Option<&Discovery>,
    active_version: Option<&str>,
) -> bool {
    discovery.is_some_and(|d| {
        Some(d.version.as_str()) == active_version
            && matches!(d.status, Status::Scheduled | Status::Fallback(_))
    })
}

/// D40: when one worker generation became startup-ready. Stamped by the
/// launch path at the existing readiness completion point (PocketBase's
/// answer, plus the broker's positive signal with egress on, D39) — the
/// monitor never polls readiness itself. Cleared when that worker exits
/// or stops, so a stamp only ever describes the live generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadyStamp {
    pub generation: usize,
    pub version: String,
    pub at: OffsetDateTime,
}

/// D40: report-only outcome of one due minute for a `scheduled` app. This
/// describes the *worker's readiness* against the due minute only; it
/// never claims a job ran or succeeded (see `WakeExecution`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WakeOutcome {
    #[default]
    Pending,
    /// A live ready stamp at or before the due minute was observed.
    ReadyBeforeDue,
    /// The first live ready stamp landed after the due minute.
    Late,
    /// No live ready stamp by due + `WAKE_HOLD`.
    Missed,
}
impl WakeOutcome {
    pub fn as_str(&self) -> &'static str {
        match self {
            WakeOutcome::Pending => "pending",
            WakeOutcome::ReadyBeforeDue => "ready_before_due",
            WakeOutcome::Late => "late",
            WakeOutcome::Missed => "missed",
        }
    }
    pub fn terminal(&self) -> bool {
        !matches!(self, WakeOutcome::Pending)
    }
}

/// D40: what the run-markers proved about execution, kept separate from
/// the wake outcome. A cleared marker only means the wrapping hook
/// returned or threw — never that the job succeeded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WakeExecution {
    #[default]
    Unobserved,
    ObservedRunning,
    ObservedCleared,
}
impl WakeExecution {
    pub fn as_str(&self) -> &'static str {
        match self {
            WakeExecution::Unobserved => "unobserved",
            WakeExecution::ObservedRunning => "observed_running",
            WakeExecution::ObservedCleared => "observed_marker_cleared",
        }
    }
}

/// D40: the monitor's record for one due minute (the latest only).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WakeRecord {
    pub version: String,
    pub due: OffsetDateTime,
    pub ready_at: Option<OffsetDateTime>,
    pub outcome: WakeOutcome,
    pub execution: WakeExecution,
}
impl WakeRecord {
    pub fn new(version: String, due: OffsetDateTime) -> WakeRecord {
        WakeRecord {
            version,
            due,
            ready_at: None,
            outcome: WakeOutcome::Pending,
            execution: WakeExecution::Unobserved,
        }
    }
    /// Signed whole seconds from readiness to the due minute: positive
    /// when the worker was ready before the job was due. The stamp is the
    /// live generation's, so for a long-lived worker (ready long before any
    /// wake was needed) this is its age at that due minute: each due minute
    /// is armed afresh, so it tracks real uptime and never exceeds it by
    /// more than the hold.
    pub fn lead_seconds(&self) -> Option<i64> {
        self.ready_at.map(|r| (self.due - r).whole_seconds())
    }
}

/// D40: classify one due minute from the live ready stamp (if any) at
/// `now`. A stamp after the due minute is `Late` whenever observed; a
/// stamp at or before it confirms `ReadyBeforeDue` once the due minute
/// is reached; no stamp by due + hold is `Missed`.
pub fn classify_wake(
    due: OffsetDateTime,
    ready_at: Option<OffsetDateTime>,
    now: OffsetDateTime,
    hold: Duration,
) -> WakeOutcome {
    let hold = time::Duration::try_from(hold).expect("hold");
    match ready_at {
        Some(at) if at > due => WakeOutcome::Late,
        Some(_) if now >= due => WakeOutcome::ReadyBeforeDue,
        Some(_) => WakeOutcome::Pending,
        None if now > due + hold => WakeOutcome::Missed,
        None => WakeOutcome::Pending,
    }
}

/// D40: the next execution observation from the current marker count.
pub fn execution_after(prev: WakeExecution, running: usize) -> WakeExecution {
    if running > 0 {
        WakeExecution::ObservedRunning
    } else if prev == WakeExecution::ObservedRunning {
        WakeExecution::ObservedCleared
    } else {
        prev
    }
}

/// Name of the per-app worker root under `apps/<id>/tmp/` (D47).
pub const ROOT_DIR: &str = "app";
/// The release directories linked next to the composed `pb_hooks`, as in a stock deployment.
const LINKED_RELEASE_DIRS: [&str; 2] = ["pb_public", "pb_migrations"];

/// D47: compose the worker's stock-shaped root at `root` (a platform-owned directory the worker
/// may only read): `pb_hooks/` is a copy of the release's hooks plus the image-owned reporting
/// hook (D36), and `pb_public`, `pb_migrations` and `pb_data` are links to the release's and the
/// app's real directories, so `__hooks + "/../pb_public"` (and the other siblings) resolve as
/// under stock PocketBase. Returns `false` when the release already uses one of the hook file
/// names, in which case nothing is injected and discovery is unavailable for that release.
/// `stamp` (with the link targets) makes repeated starts of the same release cheap.
pub fn compose_root(
    release: &Path,
    data: &Path,
    platform_hooks: &Path,
    root: &Path,
    stamp: &str,
) -> std::io::Result<bool> {
    let release_hooks = release.join("pb_hooks");
    let hooks = root.join("pb_hooks");
    let stamp = format!("{stamp}\n{}\n{}", release.display(), data.display());
    let stamp_file = root.with_extension("stamp");
    let collides = HOOK_FILES
        .iter()
        .any(|f| fs::symlink_metadata(release_hooks.join(f)).is_ok());
    if fs::read_to_string(&stamp_file).is_ok_and(|s| s == stamp)
        && fs::symlink_metadata(&hooks).is_ok_and(|m| m.is_dir())
    {
        return Ok(!collides);
    }
    let _ = fs::remove_file(&stamp_file);
    if fs::symlink_metadata(root).is_ok() {
        crate::release::remove_tree(root)?;
    }
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o755).create(root)?;
    }
    copy_tree(&release_hooks, &hooks)?;
    for name in LINKED_RELEASE_DIRS {
        let target = release.join(name);
        if fs::symlink_metadata(&target).is_ok_and(|m| m.is_dir()) {
            std::os::unix::fs::symlink(&target, root.join(name))?;
        }
    }
    std::os::unix::fs::symlink(data, root.join("pb_data"))?;
    if !collides {
        for f in HOOK_FILES {
            fs::copy(platform_hooks.join(f), hooks.join(f))?;
        }
    }
    fs::write(&stamp_file, stamp)?;
    Ok(!collides)
}

fn copy_tree(src: &Path, dest: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    let mut b = fs::DirBuilder::new();
    b.mode(0o755);
    b.create(dest)?;
    let mut stack: Vec<(PathBuf, PathBuf)> = vec![(src.to_path_buf(), dest.to_path_buf())];
    while let Some((from, to)) = stack.pop() {
        for e in fs::read_dir(&from)? {
            let e = e?;
            let m = fs::symlink_metadata(e.path())?;
            let target = to.join(e.file_name());
            if m.is_dir() {
                b.create(&target)?;
                stack.push((e.path(), target));
            } else if m.is_file() {
                fs::copy(e.path(), &target)?;
            } else {
                // Releases hold only directories and regular files (D7); anything else is refused.
                return Err(std::io::Error::other("unexpected file type in a release"));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> OffsetDateTime {
        OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).unwrap()
    }

    fn due(expr: &str, t: OffsetDateTime) -> bool {
        Schedule::parse(expr).unwrap().is_due(t)
    }

    #[test]
    fn grammar_matches_pocketbase() {
        // Accepted by PocketBase v0.43.1 tools/cron (schedule_test.go cases and Atoi quirks).
        for ok in [
            "* * * * *",
            "*/2 * * * *",
            "1-30/5 * * * *",
            "0,5,10 1-3 * * 1-5",
            "@hourly",
            "@yearly",
            "@annually",
            "@monthly",
            "@weekly",
            "@daily",
            "@midnight",
            "59 23 31 12 6",
            "+5 * * * *",
            "05 * * * *",
            "*/59 * * * *",
            "0 0 1-31/30 * *",
        ] {
            assert!(Schedule::parse(ok).is_some(), "{ok} should parse");
        }
        for bad in [
            "",
            "* * * *",
            "* * * * * *",
            "*  * * * *",
            "60 * * * *",
            "* 24 * * *",
            "* * 0 * *",
            "* * 32 * *",
            "* * * 0 *",
            "* * * 13 *",
            "* * * * 7",
            "5/2 * * * *",
            "*/0 * * * *",
            "*/60 * * * *",
            "1-2-3 * * * *",
            "3-1 * * * *",
            "a * * * *",
            "-1 * * * *",
            "1/2/3 * * * *",
            "@every 5m",
            "@reboot",
            " * * * * *",
        ] {
            assert!(Schedule::parse(bad).is_none(), "{bad:?} should be rejected");
        }
    }

    #[test]
    fn due_requires_every_field_like_pocketbase() {
        // 2026-12-11 is a Friday (weekday 5).
        let t = at("2026-12-11T04:30:00Z");
        assert!(due("30 4 11 12 5", t));
        assert!(due("*/15 * * * *", t));
        assert!(
            !due("30 4 11 12 1", t),
            "day-of-month AND day-of-week, not OR"
        );
        assert!(!due("0 * * * *", t));
        assert!(due("@daily", at("2026-12-12T00:00:00Z")));
    }

    #[test]
    fn next_due_is_the_first_matching_whole_minute() {
        let s = Schedule::parse("*/2 * * * *").unwrap();
        assert_eq!(
            s.next_due(at("2026-12-11T04:30:00Z")),
            Some(at("2026-12-11T04:30:00Z"))
        );
        assert_eq!(
            s.next_due(at("2026-12-11T04:30:01Z")),
            Some(at("2026-12-11T04:32:00Z"))
        );
        let s = Schedule::parse("0 3 * * 0").unwrap();
        assert_eq!(
            s.next_due(at("2026-12-11T04:30:00Z")),
            Some(at("2026-12-13T03:00:00Z"))
        );
        let s = Schedule::parse("0 0 29 2 *").unwrap();
        assert_eq!(
            s.next_due(at("2026-12-11T04:30:00Z")),
            Some(at("2028-02-29T00:00:00Z"))
        );
        // Day 31 in a 30-day month never matches; 31 February never exists.
        assert_eq!(
            Schedule::parse("0 0 31 2 *")
                .unwrap()
                .next_due(at("2026-12-11T04:30:00Z")),
            None
        );
        // Agrees with is_due minute by minute across a day boundary.
        let s = Schedule::parse("17,43 */5 * * 1-5").unwrap();
        let mut t = at("2026-12-11T20:00:00Z");
        let next = s.next_due(t).unwrap();
        while !s.is_due(t) {
            t += time::Duration::minutes(1);
        }
        assert_eq!(next, t);
    }

    #[test]
    fn discovery_classifies_reports() {
        let job = |id: &str, e: &str| Job {
            id: id.into(),
            expression: e.into(),
        };
        let first = vec![
            job("__pbLogsCleanup__", "0 */6 * * *"),
            job(REPORT_JOB, "* * * * *"),
            job("nightly", "0 3 * * *"),
        ];
        let d = Discovery::from_reports("1.0.0", &first, Some(&first));
        assert_eq!(d.status, Status::Scheduled);
        assert_eq!(d.jobs, vec![job("nightly", "0 3 * * *")]);
        assert_eq!(
            d.next_due(at("2026-12-11T04:30:00Z")),
            Some(at("2026-12-12T03:00:00Z"))
        );
        let internal_only = Discovery::from_reports("1.0.0", &first[..2], None);
        assert_eq!(internal_only.status, Status::None);
        assert_eq!(internal_only.next_due(at("2026-12-11T04:30:00Z")), None);
        let mut later = first.clone();
        later.push(job("dynamic", "*/5 * * * *"));
        assert!(matches!(
            Discovery::from_reports("1.0.0", &first, Some(&later)).status,
            Status::Fallback(_)
        ));
        let changed = vec![job("nightly", "0 4 * * *")];
        assert!(matches!(
            Discovery::from_reports("1.0.0", &first, Some(&changed)).status,
            Status::Fallback(_)
        ));
        // A removed startup job is forgotten: no status, no wake.
        let removed = Discovery::from_reports("1.0.0", &first, Some(&first[..2]));
        assert_eq!(
            (removed.status.clone(), removed.jobs.len()),
            (Status::None, 0)
        );
        assert_eq!(removed.next_due(at("2026-12-11T04:30:00Z")), None);
        // A runtime job holds the app only while it is registered.
        assert_eq!(
            Discovery::from_reports("1.0.0", &first, Some(&first)).status,
            Status::Scheduled
        );
        let drained = Discovery::from_reports("1.0.0", &first[..2], Some(&first[..2]));
        assert_eq!(drained.status, Status::None);
        // Of two startup jobs, only the remaining one plans wakes.
        let mut two = first.clone();
        two.push(job("hourly", "0 * * * *"));
        let one = Discovery::from_reports("1.0.0", &two, Some(&first));
        assert_eq!(one.status, Status::Scheduled);
        assert_eq!(
            one.next_due(at("2026-12-11T04:30:00Z")),
            Some(at("2026-12-12T03:00:00Z"))
        );
    }

    #[test]
    fn a_release_that_sets_the_cron_timezone_is_never_planned_in_utc() {
        let dir = tempfile::tempdir().unwrap();
        let release = dir.path();
        fs::create_dir_all(release.join("pb_hooks/lib")).unwrap();
        fs::write(release.join("pb_hooks/a.pb.js"), "new Timezone('UTC')").unwrap();
        assert!(
            !sets_timezone(release),
            "formatting in a zone is not setting it"
        );
        fs::write(
            release.join("pb_hooks/lib/z.js"),
            "$app.cron().setTimezone(zone);",
        )
        .unwrap();
        assert!(sets_timezone(release));
        fs::remove_file(release.join("pb_hooks/lib/z.js")).unwrap();
        fs::write(release.join("pb_migrations"), "not a directory").unwrap();
        assert!(sets_timezone(release), "unreadable counts as set");

        let job = [Job {
            id: "nightly".into(),
            expression: "0 3 * * *".into(),
        }];
        let d = Discovery::from_reports("1", &job, None);
        assert_eq!(d.clone().pin_timezone(false), d);
        let pinned = d.pin_timezone(true);
        assert!(matches!(pinned.status, Status::Fallback(_)));
        // Either side of both Australian DST changes: no UTC wake is ever planned.
        for t in ["2026-10-03T15:59:00Z", "2027-04-03T16:00:00Z"] {
            assert_eq!(pinned.next_due(at(t)), None);
        }
        let none = Discovery::from_reports("1", &[], None).pin_timezone(true);
        assert_eq!(none.status, Status::None, "no jobs, ordinary sleep");
    }

    #[test]
    fn the_gated_off_policy_keeps_only_known_schedules_awake() {
        let job = || Job {
            id: "nightly".into(),
            expression: "0 3 * * *".into(),
        };
        let disc = |status| Discovery {
            version: "1.0.0".into(),
            jobs: vec![job()],
            status,
        };
        // Known schedules and the existing fallback stay awake...
        assert!(kept_awake_without_wake(
            Some(&disc(Status::Scheduled)),
            Some("1.0.0")
        ));
        assert!(kept_awake_without_wake(
            Some(&disc(Status::Fallback("late".into()))),
            Some("1.0.0")
        ));
        // ...but nothing else is pinned, so ordinary apps are not held awake
        // indefinitely on the strength of an absent or unusable report.
        assert!(!kept_awake_without_wake(
            Some(&disc(Status::None)),
            Some("1.0.0")
        ));
        assert!(!kept_awake_without_wake(
            Some(&disc(Status::Unknown("no report".into()))),
            Some("1.0.0")
        ));
        assert!(!kept_awake_without_wake(None, Some("1.0.0")));
        assert!(!kept_awake_without_wake(
            Some(&disc(Status::Scheduled)),
            Some("2.0.0")
        ));
        assert!(!kept_awake_without_wake(
            Some(&disc(Status::Scheduled)),
            None
        ));
    }

    #[test]
    fn wake_monitor_classifies_ready_stamps_against_the_due_minute() {
        let due = at("2026-12-11T03:00:00Z");
        let hold = Duration::from_secs(20);
        let ready = |s: &str| Some(at(s));
        // Ready before the window, judged before and at the due minute.
        assert_eq!(
            classify_wake(
                due,
                ready("2026-12-11T02:59:00Z"),
                at("2026-12-11T02:59:30Z"),
                hold
            ),
            WakeOutcome::Pending
        );
        assert_eq!(
            classify_wake(due, ready("2026-12-11T02:59:00Z"), due, hold),
            WakeOutcome::ReadyBeforeDue
        );
        // Ready exactly at the due minute counts as ready; 1 ms after is late.
        assert_eq!(
            classify_wake(due, ready("2026-12-11T03:00:00Z"), due, hold),
            WakeOutcome::ReadyBeforeDue
        );
        assert_eq!(
            classify_wake(
                due,
                Some(at("2026-12-11T03:00:00Z") + time::Duration::milliseconds(1)),
                at("2026-12-11T03:00:01Z"),
                hold
            ),
            WakeOutcome::Late
        );
        // No stamp: pending through the hold, missed after it.
        assert_eq!(
            classify_wake(due, None, at("2026-12-11T03:00:20Z"), hold),
            WakeOutcome::Pending
        );
        assert_eq!(
            classify_wake(due, None, at("2026-12-11T03:00:21Z"), hold),
            WakeOutcome::Missed
        );
        // A stamp that arrives after the hold still classifies by its own time.
        assert_eq!(
            classify_wake(
                due,
                ready("2026-12-11T03:05:00Z"),
                at("2026-12-11T03:05:00Z"),
                hold
            ),
            WakeOutcome::Late
        );
        // Lead is signed seconds from readiness to due.
        let mut rec = WakeRecord::new("1".into(), due);
        assert_eq!(rec.lead_seconds(), None);
        rec.ready_at = ready("2026-12-11T02:59:30Z");
        assert_eq!(rec.lead_seconds(), Some(30));
        rec.ready_at = ready("2026-12-11T03:00:10Z");
        assert_eq!(rec.lead_seconds(), Some(-10));
    }

    #[test]
    fn wake_monitor_execution_never_claims_completion() {
        assert_eq!(
            execution_after(WakeExecution::Unobserved, 0),
            WakeExecution::Unobserved
        );
        assert_eq!(
            execution_after(WakeExecution::Unobserved, 1),
            WakeExecution::ObservedRunning
        );
        assert_eq!(
            execution_after(WakeExecution::ObservedRunning, 2),
            WakeExecution::ObservedRunning
        );
        assert_eq!(
            execution_after(WakeExecution::ObservedRunning, 0),
            WakeExecution::ObservedCleared
        );
        assert_eq!(
            execution_after(WakeExecution::ObservedCleared, 0),
            WakeExecution::ObservedCleared
        );
    }

    #[test]
    fn reports_are_bounded_and_never_follow_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let tmp = dir.path();
        assert_eq!(observe(tmp), Observed::default());
        let rd = tmp.join(REPORT_DIR);
        fs::create_dir(&rd).unwrap();
        fs::write(
            rd.join("first.json"),
            r#"{"v":1,"phase":"first","jobs":[{"id":"a","expression":"* * * * *"}]}"#,
        )
        .unwrap();
        fs::write(rd.join("run-abc"), "{}").unwrap();
        std::os::unix::fs::symlink("/etc/passwd", rd.join("report.json")).unwrap();
        let o = observe(tmp);
        assert_eq!(o.first.as_ref().map(Vec::len), Some(1));
        assert_eq!(o.latest, None, "a symlinked report is ignored");
        assert_eq!(o.running, 1);
        fs::remove_file(rd.join("report.json")).unwrap();
        fs::write(
            rd.join("report.json"),
            vec![b' '; (MAX_REPORT_BYTES + 1) as usize],
        )
        .unwrap();
        assert_eq!(observe(tmp).latest, None, "oversized report is ignored");
        reset(tmp);
        assert!(!rd.exists());
    }

    #[test]
    fn composed_root_is_stock_shaped_and_refuses_a_name_collision() {
        let dir = tempfile::tempdir().unwrap();
        let (release, data, plat, root) = (
            dir.path().join("releases/1.0.0"),
            dir.path().join("pb_data"),
            dir.path().join("plat"),
            dir.path().join("tmp").join(ROOT_DIR),
        );
        let rel = release.join("pb_hooks");
        fs::create_dir_all(rel.join("lib")).unwrap();
        fs::create_dir_all(release.join("pb_public/admin")).unwrap();
        fs::write(release.join("pb_public/admin/index.html"), "spa").unwrap();
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(root.parent().unwrap()).unwrap();
        fs::write(rel.join("main.pb.js"), "// app").unwrap();
        fs::write(rel.join("lib/util.js"), "// lib").unwrap();
        fs::create_dir(&plat).unwrap();
        for f in HOOK_FILES {
            fs::write(plat.join(f), "// platform").unwrap();
        }
        assert!(compose_root(&release, &data, &plat, &root, "v1").unwrap());
        let hooks = root.join("pb_hooks");
        assert!(hooks.join("lib/util.js").is_file() && hooks.join(HOOK_FILES[0]).is_file());
        // Stock siblings: the path an app computes from its hooks dir reaches the real files.
        assert_eq!(
            fs::read_to_string(hooks.join("../pb_public/admin/index.html")).unwrap(),
            "spa"
        );
        assert_eq!(fs::read_link(root.join("pb_data")).unwrap(), data);
        assert!(
            fs::symlink_metadata(root.join("pb_migrations")).is_err(),
            "only directories the release has are linked"
        );
        // Same stamp: reused as is.
        fs::write(hooks.join("marker"), "").unwrap();
        assert!(compose_root(&release, &data, &plat, &root, "v1").unwrap());
        assert!(hooks.join("marker").exists());
        // New stamp with a colliding release file: rebuilt, nothing injected; links never
        // followed on removal.
        fs::write(rel.join(HOOK_FILES[0]), "// the app's own").unwrap();
        assert!(!compose_root(&release, &data, &plat, &root, "v2").unwrap());
        assert!(!hooks.join("marker").exists());
        assert!(release.join("pb_public/admin/index.html").is_file());
        assert_eq!(
            fs::read_to_string(hooks.join(HOOK_FILES[0])).unwrap(),
            "// the app's own"
        );
        assert!(!hooks.join(HOOK_FILES[1]).exists());
        // A moved data directory is a different composition even under the same stamp.
        let moved = dir.path().join("pb_data2");
        fs::create_dir(&moved).unwrap();
        compose_root(&release, &moved, &plat, &root, "v2").unwrap();
        assert_eq!(fs::read_link(root.join("pb_data")).unwrap(), moved);
    }
}
