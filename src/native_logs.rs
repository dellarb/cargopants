//! PocketBase's own request/app log (D74).
//!
//! PocketBase writes its native log into the `_logs` table of the app's `pb_data/auxiliary.db`
//! (`id, level, message, data, created`). The platform never writes, checkpoints, vacuums or
//! prunes it: PocketBase owns the table, its `logs.maxDays`/`logs.minLevel` settings and its
//! cleanup job. This module only *reads* it, for the host-only `GET .../pocketbase-logs`
//! endpoint and the dashboard's second log sub-tab.
//!
//! The read runs in a short-lived child of the gateway binary (`gateway native-log-read`),
//! started through the launcher as the app's own uid/gid (D82): opening a WAL database creates
//! its `-wal`/`-shm` side files, and those must belong to the app, never to the gateway. The
//! child returns one bounded JSON answer on stdout; redaction and page shaping happen here in
//! the gateway, which keeps nothing.
//!
//! Reading is read-only (`mode=ro`) and therefore safe against a running worker and against one
//! that died leaving a hot WAL: the spike on the pinned 0.43.1 recorded concurrent reads during
//! live traffic with no error and no lag, and read the rows a crashed worker had left in its
//! WAL. A reader never starts, wakes or stops a worker, so a dormant, disabled or crashed app's
//! retained log is still readable.
//!
//! Rows are redacted and cut on the way out, exactly like the platform log's ingest (D31):
//! PocketBase's `data` payload carries request metadata (paths, remote IPs, user agents) and
//! error details, and its `message` may echo a value the app logged.

use crate::logs::{Level, micros_to_rfc3339};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

/// One entry's message and each rendered field value are cut here (`… [truncated]`), matching
/// the platform log's line cap. A `data` payload is small in practice, but nothing stops a
/// release from logging a large object.
pub const MAX_TEXT: usize = 8 * 1024;
/// How long SQLite may wait for a lock before the query is reported as busy.
const BUSY_TIMEOUT: Duration = Duration::from_millis(2_000);
/// A page can never return more rows than this, whatever `limit` asks for.
pub const MAX_LIMIT: usize = 1000;
/// The database is app-controlled (the worker owns `pb_data`), so every read is bounded before
/// anything is parsed: `message` is read at most this many raw bytes, `data` is only parsed when
/// it is at most `MAX_DATA` bytes, and a page stops growing past `MAX_RESPONSE` rendered bytes
/// (the rest is one cursor away). A single row over `MAX_ROW` fails the page closed.
const RAW_MESSAGE: usize = 4 * MAX_TEXT;
pub const MAX_DATA: usize = 64 * 1024;
pub const MAX_RESPONSE: usize = 1024 * 1024;
const MAX_ROW: i32 = 16 * 1024 * 1024;
/// Cut-off for key/value fields read only for their shape (`id`, `created`).
const RAW_KEY: usize = 64;
/// `logs.maxDays` is read from PocketBase's settings JSON, itself app-controlled.
const MAX_SETTINGS: usize = 256 * 1024;
/// A query is interrupted after this long, whatever the database makes it do.
const DEADLINE: Duration = Duration::from_secs(5);
const META_DEADLINE: Duration = Duration::from_secs(1);
/// The child's whole run, and the most output of it the gateway will read.
const RUN_DEADLINE: Duration = Duration::from_secs(10);
/// D91: a whole-database integrity check may read a large file.
const CHECK_DEADLINE: Duration = Duration::from_secs(120);
const MAX_OUTPUT: u64 = 16 * 1024 * 1024;
/// The child stops adding rows once its serialized answer passes this; the page then ends with a
/// cursor, like any other page (rendered text is at most a quarter of the raw read).
const MAX_RAW: usize = 4 * MAX_RESPONSE;
/// At most this many native-log reads run at once, across all apps.
const MAX_CONCURRENT: usize = 4;

static ACTIVE: AtomicUsize = AtomicUsize::new(0);

/// One of the `MAX_CONCURRENT` read slots; released on drop, including when the request that
/// asked for it is gone and the blocking read finishes alone.
pub struct Slot(());

impl Slot {
    pub fn try_acquire() -> Option<Slot> {
        if ACTIVE.fetch_add(1, Ordering::AcqRel) >= MAX_CONCURRENT {
            ACTIVE.fetch_sub(1, Ordering::AcqRel);
            return None;
        }
        Some(Slot(()))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::AcqRel);
    }
}

/// One row of `_logs`, already rendered for the API.
pub struct Entry {
    pub time: String,
    pub level: Option<Level>,
    pub message: String,
    pub data: Value,
    /// The keyset cursor: `(created, id)` of this row, opaque to callers.
    pub cursor: String,
}

/// One page of PocketBase's own log, newest first, read as the app by `reader`. A missing
/// database or table is an empty page: an app that has never started has no native log yet,
/// which is not an error.
pub fn query(reader: &Reader, q: &Query, secrets: &[String]) -> Result<Page, QueryError> {
    render(reader.run(q)?, q, secrets)
}

pub struct Page {
    pub entries: Vec<Entry>,
    pub next: Option<String>,
    pub max_days: Option<i64>,
    pub oldest: Option<String>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum QueryError {
    /// The database is locked or unreadable right now; the caller may narrow the query.
    Busy,
    Bad,
}

impl std::fmt::Display for QueryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            QueryError::Busy => "the PocketBase log database is busy",
            QueryError::Bad => "the PocketBase log database is not readable",
        })
    }
}

/// Filters for one page. Times are `created` bounds in the same wire form PocketBase stores
/// (`YYYY-MM-DD HH:MM:SS.sssZ`), which sorts lexicographically.
#[derive(Default, Serialize, Deserialize)]
pub struct Query {
    pub since: Option<String>,
    pub until: Option<String>,
    pub level: Option<Level>,
    pub limit: usize,
    /// `(created, id)` from an earlier page's `next_cursor`.
    pub before: Option<(String, String)>,
    /// D91: not a log page: check that `data.db` of this directory is a consistent database.
    #[serde(default)]
    pub check: bool,
}

/// PocketBase records the slog level as an integer (`slog.Level*`); a hand-written row may hold
/// something else, which is reported as unknown rather than guessed.
fn level_of(raw: i64) -> Option<Level> {
    Some(match raw {
        i64::MIN..=-3 => Level::Debug,
        -2..=2 => Level::Info,
        3..=6 => Level::Warn,
        _ => Level::Error,
    })
}

/// The `level` a PocketBase integer maps to, for the `level=` filter (at least that severity).
fn level_floor(level: Level) -> i64 {
    match level {
        Level::Debug => i64::MIN,
        Level::Info => -2,
        Level::Warn => 3,
        Level::Error => 7,
    }
}

const TRUNCATED: &str = " … [truncated]";

/// `force` marks text that was already cut before it got here (a bounded raw read).
fn cut(text: &str, force: bool) -> String {
    if text.len() <= MAX_TEXT {
        return if force {
            format!("{text}{TRUNCATED}")
        } else {
            text.to_string()
        };
    }
    let mut end = MAX_TEXT;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{TRUNCATED}", &text[..end])
}

fn clean_str(s: &str, secrets: &[String]) -> String {
    cut(&crate::lifecycle::redact_secrets(s, secrets), false)
}

/// Redact the app's secret values and cut every string in a value, in place. Object keys are
/// text the app chose, so they go through the same redaction as values.
fn clean(value: &mut Value, secrets: &[String]) {
    match value {
        Value::String(s) => *s = clean_str(s, secrets),
        Value::Array(items) => items.iter_mut().for_each(|v| clean(v, secrets)),
        Value::Object(map) => {
            for (k, mut v) in std::mem::take(map) {
                clean(&mut v, secrets);
                map.entry(clean_str(&k, secrets)).or_insert(v);
            }
        }
        _ => {}
    }
}

/// A bounded raw read of a message. A cut raw read drops a tail as long as the longest secret
/// (or an installer/key token) before redacting, so a secret straddling the cut never shows as
/// a fragment.
fn render_message(raw: &str, cut_raw: bool, secrets: &[String]) -> String {
    let mut keep = raw.len();
    if cut_raw {
        let guard = secrets
            .iter()
            .map(String::len)
            .max()
            .unwrap_or(0)
            .clamp(256, RAW_MESSAGE / 2);
        keep = keep.saturating_sub(guard);
        while !raw.is_char_boundary(keep) {
            keep -= 1;
        }
    }
    cut(
        &crate::lifecycle::redact_secrets(&raw[..keep], secrets),
        cut_raw,
    )
}

fn lossy(raw: Option<Vec<u8>>) -> String {
    raw.map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default()
}

/// The `data` payload as an object: oversized, malformed or non-object content never fails the
/// page.
fn render_data(raw: Option<&str>, total: i64, secrets: &[String]) -> Value {
    let Some(raw) = raw else { return json!({}) };
    if i64::try_from(MAX_DATA).is_ok_and(|m| total > m) {
        return json!({ "omitted": format!("data field of {total} bytes is larger than {MAX_DATA}") });
    }
    let mut data = serde_json::from_str::<Value>(raw).unwrap_or_else(|_| json!({}));
    if !data.is_object() {
        data = json!({ "value": data });
    }
    clean(&mut data, secrets);
    data
}

/// Opens one of the app's SQLite files read-only and treats its contents as hostile. The
/// worker owns `pb_data`, so a path component may be swapped for a symlink or hard link
/// aimed at another app's or the platform's files: the directory and the file (and its WAL
/// side files) must be real, unlinked-elsewhere regular entries, and SQLite is told not to
/// follow a link either. `Ok(None)` is a file that does not exist yet.
fn open_ro(
    pb_data: &Path,
    name: &str,
    deadline: Duration,
) -> Result<Option<Connection>, QueryError> {
    use rusqlite::{config::DbConfig, limits::Limit};
    use std::os::unix::fs::MetadataExt;
    let kind = |p: &Path| match std::fs::symlink_metadata(p) {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(QueryError::Bad),
    };
    match kind(pb_data)? {
        Some(m) if m.file_type().is_dir() => {}
        None => return Ok(None),
        Some(_) => return Err(QueryError::Bad),
    }
    let path = pb_data.join(name);
    match kind(&path)? {
        Some(m) if m.file_type().is_file() && m.nlink() == 1 => {}
        None => return Ok(None),
        Some(_) => return Err(QueryError::Bad),
    }
    for side in ["-wal", "-shm"] {
        let side = pb_data.join(format!("{name}{side}"));
        if kind(&side)?.is_some_and(|m| !m.file_type().is_file()) {
            return Err(QueryError::Bad);
        }
    }
    let mut conn = Connection::open_with_flags(
        &path,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(|_| QueryError::Busy)?;
    let _ = conn.busy_timeout(BUSY_TIMEOUT.min(deadline));
    // Hostile schema content (views, triggers, unsafe functions) is not trusted, and a row or
    // value past `MAX_ROW` is refused by SQLite itself.
    let _ = conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true);
    let _ = conn.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false);
    let _ = conn.set_limit(Limit::SQLITE_LIMIT_LENGTH, MAX_ROW);
    let _ = conn.pragma_update(None, "query_only", true);
    let until = Instant::now() + deadline;
    conn.progress_handler(1000, Some(move || Instant::now() >= until))
        .map_err(|_| QueryError::Busy)?;
    Ok(Some(conn))
}

/// What the child reads: raw bounded rows (lossy UTF-8) and the retention metadata.
#[derive(Default, Serialize, Deserialize)]
pub struct Raw {
    rows: Vec<RawRow>,
    /// The child stopped at `MAX_RAW`; more rows exist.
    truncated: bool,
    max_days: Option<i64>,
    oldest: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct RawRow {
    id: String,
    level: Option<i64>,
    message: String,
    /// The raw read stopped short of the whole message.
    message_cut: bool,
    data: Option<String>,
    data_bytes: i64,
    created: String,
}

/// The whole read, run in the child as the app: one page of raw rows plus the retention
/// metadata. Metadata that cannot be read is `None`, never an error.
pub fn read(pb_data: &Path, q: &Query) -> Result<Raw, QueryError> {
    let (rows, truncated) = read_rows(pb_data, q)?;
    Ok(Raw {
        rows,
        truncated,
        max_days: max_days(pb_data),
        oldest: oldest_at(pb_data),
    })
}

fn read_rows(pb_data: &Path, q: &Query) -> Result<(Vec<RawRow>, bool), QueryError> {
    let Some(conn) = open_ro(pb_data, "auxiliary.db", DEADLINE)? else {
        return Ok((Vec::new(), false));
    };
    // An unreadable file (not a database, corrupt, locked) is an error, not an empty log.
    let has_table = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='_logs'",
            [],
            |_| Ok(()),
        )
        .optional()
        .map_err(|_| QueryError::Busy)?;
    if has_table.is_none() {
        return Ok((Vec::new(), false));
    }
    let limit = q.limit.clamp(1, MAX_LIMIT);
    // Every text field is read as a bounded raw prefix plus its byte length, before anything is
    // decoded or parsed.
    let mut sql = format!(
        "SELECT substr(CAST(id AS BLOB),1,{RAW_KEY}), level, \
         substr(CAST(message AS BLOB),1,{RAW_MESSAGE}), length(CAST(message AS BLOB)), \
         substr(CAST(data AS BLOB),1,{MAX_DATA}), length(CAST(data AS BLOB)), \
         substr(CAST(created AS BLOB),1,{RAW_KEY}) FROM _logs WHERE 1=1"
    );
    let mut args: Vec<rusqlite::types::Value> = Vec::new();
    if let Some(since) = &q.since {
        sql.push_str(" AND created >= ?");
        args.push(since.clone().into());
    }
    if let Some(until) = &q.until {
        sql.push_str(" AND created < ?");
        args.push(until.clone().into());
    }
    if let Some(level) = q.level {
        sql.push_str(" AND level >= ?");
        args.push(level_floor(level).into());
    }
    if let Some((created, id)) = &q.before {
        // Keyset paging on the same tuple the page is ordered by.
        sql.push_str(" AND (created < ? OR (created = ? AND id < ?))");
        args.push(created.clone().into());
        args.push(created.clone().into());
        args.push(id.clone().into());
    }
    // One extra row tells us whether another page exists without a second query.
    sql.push_str(" ORDER BY created DESC, id DESC LIMIT ?");
    args.push((limit as i64 + 1).into());

    let mut stmt = conn.prepare(&sql).map_err(|_| QueryError::Bad)?;
    let mut rows = stmt
        .query(rusqlite::params_from_iter(args))
        .map_err(|_| QueryError::Busy)?;
    let (mut out, mut size, mut truncated) = (Vec::new(), 0usize, false);
    while let Some(row) = rows.next().map_err(|_| QueryError::Busy)? {
        if out.len() == limit {
            break;
        }
        let bad = |_| QueryError::Bad;
        let message = row
            .get::<_, Option<Vec<u8>>>(2)
            .map_err(bad)?
            .unwrap_or_default();
        let total = row.get::<_, Option<i64>>(3).map_err(bad)?.unwrap_or(0);
        let row = RawRow {
            id: lossy(row.get(0).map_err(bad)?),
            level: match row.get_ref(1).map_err(bad)? {
                rusqlite::types::ValueRef::Integer(n) => Some(n),
                _ => None,
            },
            message_cut: i64::try_from(message.len()).is_ok_and(|n| n < total),
            message: lossy(Some(message)),
            data: row
                .get::<_, Option<Vec<u8>>>(4)
                .map_err(bad)?
                .map(|b| String::from_utf8_lossy(&b).into_owned()),
            data_bytes: row.get::<_, Option<i64>>(5).map_err(bad)?.unwrap_or(0),
            created: lossy(row.get(6).map_err(bad)?),
        };
        size += serde_json::to_vec(&row).map_or(0, |v| v.len());
        if !out.is_empty() && size > MAX_RAW {
            truncated = true;
            break;
        }
        out.push(row);
    }
    Ok((out, truncated))
}

/// The gateway side: redact, cut and shape a raw read into a page, then drop it.
fn render(raw: Raw, q: &Query, secrets: &[String]) -> Result<Page, QueryError> {
    let limit = q.limit.clamp(1, MAX_LIMIT);
    let (mut entries, mut size, mut more) = (Vec::new(), 0usize, raw.truncated);
    for row in &raw.rows {
        if entries.len() == limit {
            break;
        }
        let message = render_message(&row.message, row.message_cut, secrets);
        let data = render_data(row.data.as_deref(), row.data_bytes, secrets);
        size += message.len() + data.to_string().len();
        if !entries.is_empty() && size > MAX_RESPONSE {
            more = true;
            break;
        }
        entries.push(Entry {
            time: micros_to_rfc3339(pocketbase_micros(&row.created)),
            level: row.level.and_then(level_of),
            message,
            data,
            cursor: encode_cursor(&row.created, &row.id),
        });
    }
    let next = (more || entries.len() == limit).then(|| entries.last().map(|e| e.cursor.clone()));
    Ok(Page {
        entries,
        next: next.flatten(),
        max_days: raw.max_days,
        oldest: raw.oldest,
    })
}

/// Where the child runs: the app's identity and the executables to run as it.
pub struct Reader {
    id: u32,
    pb_data: PathBuf,
    launcher: PathBuf,
    gateway: PathBuf,
    /// The gateway's own isolation decision, so the child gets exactly the worker's second
    /// layer when that layer is on.
    landlock: bool,
}

impl Reader {
    /// `None` until the app has an identity (its worker could not run either).
    pub fn new(
        app_id: Option<u32>,
        pb_data: &Path,
        launcher: &Path,
        gateway: &Path,
        landlock: bool,
    ) -> Option<Reader> {
        app_id
            .filter(|id| crate::isolation::is_app_id(*id))
            .map(|id| Reader {
                id,
                pb_data: pb_data.to_path_buf(),
                launcher: launcher.to_path_buf(),
                gateway: gateway.to_path_buf(),
                landlock,
            })
    }

    /// `launcher native-log <gateway> <pb_data> <landlock> <query>` as the app's uid/gid (the same
    /// pre-exec switch every worker start uses; the launcher verifies it and hardens the
    /// process), which execs `gateway native-log-read <pb_data> <query>`. One JSON answer comes
    /// back on stdout.
    fn run(&self, q: &Query) -> Result<Raw, QueryError> {
        let stdout = self.exec(q)?;
        serde_json::from_slice::<Result<Raw, QueryError>>(&stdout).map_err(|_| QueryError::Bad)?
    }

    /// D91: whether `data.db` in this directory passes `PRAGMA integrity_check`, decided by the
    /// child as the app's identity, so a hostile database is parsed by an unprivileged process
    /// with the worker's hardening and not by the gateway (which holds `DAC_OVERRIDE`).
    pub fn integrity(&self) -> Result<(), String> {
        let q = Query {
            check: true,
            ..Query::default()
        };
        let stdout = self
            .exec(&q)
            .map_err(|_| "the database could not be checked".to_string())?;
        match serde_json::from_slice::<Result<(), String>>(&stdout) {
            Ok(verdict) => verdict,
            Err(_) => Err("the database could not be checked".to_string()),
        }
    }

    fn exec(&self, q: &Query) -> Result<Vec<u8>, QueryError> {
        // The query is a short JSON text of bound values (the launcher caps it at 4 KiB).
        let body = serde_json::to_string(q).map_err(|_| QueryError::Bad)?;
        if body.len() >= 4096 {
            return Err(QueryError::Bad);
        }
        let mut command = Command::new(&self.launcher);
        command
            .arg("native-log")
            .arg(&self.gateway)
            .arg(&self.pb_data)
            .arg(if self.landlock { "on" } else { "off" })
            .arg(body);
        let id = self.id;
        unsafe {
            command.pre_exec(move || crate::isolation::become_app(id));
        }
        command
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = command.spawn().map_err(|_| QueryError::Busy)?;
        let (status, stdout, stderr) = wait_bounded(
            child,
            if q.check {
                CHECK_DEADLINE
            } else {
                RUN_DEADLINE
            },
        )
        .ok_or(QueryError::Busy)?;
        match status.code() {
            Some(0) => Ok(stdout),
            // The launcher's or the child's own refusal (identity, a refused path): never
            // retried and never widened. Its one-line reason goes to stderr, not the API.
            Some(125) => {
                let why = String::from_utf8_lossy(&stderr);
                eprintln!(
                    "native log read as identity {}: refused: {}",
                    self.id,
                    crate::lifecycle::redact(why.trim())
                        .chars()
                        .take(200)
                        .collect::<String>()
                );
                Err(QueryError::Bad)
            }
            _ => Err(QueryError::Busy),
        }
    }
}

/// Collect the child's output (bounded) and exit status, killing it if it outlives the deadline
/// or floods its output.
fn wait_bounded(
    mut child: std::process::Child,
    deadline: Duration,
) -> Option<(std::process::ExitStatus, Vec<u8>, Vec<u8>)> {
    use std::io::Read;
    let (mut out, err) = (child.stdout.take()?, child.stderr.take()?);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut o, mut e) = (Vec::new(), Vec::new());
        let _ = out.by_ref().take(MAX_OUTPUT).read_to_end(&mut o);
        let _ = err.take(4096).read_to_end(&mut e);
        let _ = tx.send((o, e));
    });
    let read = rx
        .recv_timeout(deadline)
        .ok()
        .filter(|(o, _)| (o.len() as u64) < MAX_OUTPUT);
    let Some((o, e)) = read else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };
    Some((child.wait().ok()?, o, e))
}

/// `gateway native-log-read <pb_data> <query>`: the child. It exists only to be run by the launcher as
/// an app identity, and refuses to run as anything else — root, the gateway's own user, or a
/// process that could still gain privileges — before it opens a file. Returns the exit code.
pub fn child_main(args: &[String]) -> i32 {
    let refuse = |why: &str| {
        eprintln!("native-log-read: {why}");
        125
    };
    let [dir, query] = args else {
        return refuse("usage: native-log-read PB_DATA QUERY");
    };
    let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
    let (ruid, rgid) = unsafe { (libc::getuid(), libc::getgid()) };
    let no_new_privs = unsafe { libc::prctl(libc::PR_GET_NO_NEW_PRIVS, 0, 0, 0, 0) } == 1;
    if uid != ruid
        || gid != rgid
        || uid != gid
        || !crate::isolation::is_app_id(uid)
        || !no_new_privs
    {
        return refuse("must run as an app identity through the launcher");
    }
    if !Path::new(dir).is_absolute() {
        return refuse("path must be absolute");
    }
    let Ok(q) = serde_json::from_str::<Query>(query) else {
        return refuse("malformed query");
    };
    if q.check {
        let verdict = data_db_verdict(Path::new(dir));
        println!("{}", serde_json::to_string(&verdict).unwrap_or_default());
        return 0;
    }
    println!(
        "{}",
        serde_json::to_string(&read(Path::new(dir), &q)).unwrap_or_default()
    );
    0
}

/// D91: `PRAGMA integrity_check` of `<dir>/data.db`, opened read-only and immutable (no side
/// files). The text of a refusal is bounded and carries no path.
pub fn data_db_verdict(dir: &Path) -> Result<(), String> {
    let short = |e: &dyn std::fmt::Display| {
        format!("the archive's PocketBase data has no usable data.db: {e}")
    };
    let uri = format!("file:{}?immutable=1", dir.join("data.db").display());
    let conn = Connection::open_with_flags(
        &uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )
    .map_err(|e| short(&e))?;
    let verdict: String = conn
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .map_err(|e| short(&e))?;
    if verdict != "ok" {
        return Err(format!(
            "the archive's PocketBase data is not consistent: {}",
            verdict.chars().take(200).collect::<String>()
        ));
    }
    Ok(())
}

/// `2026-12-13 19:01:52.131Z` (PocketBase's `created`) to microseconds since the epoch. The
/// format is fixed by PocketBase's schema default, so it is parsed by hand; the RFC 3339 form
/// is accepted too, so a row written by a different release still has a real timestamp.
fn pocketbase_micros(created: &str) -> u64 {
    let n = |s: &str| -> Option<i64> { s.parse::<i64>().ok() };
    let stored = || -> Option<i64> {
        let b = created.as_bytes();
        // YYYY-MM-DD HH:MM:SS.sssZ
        if !created.is_ascii() || b.len() != 24 || b[4] != b'-' || b[7] != b'-' || b[10] != b' ' {
            return None;
        }
        if b[13] != b':' || b[16] != b':' || b[19] != b'.' || b[23] != b'Z' {
            return None;
        }
        let (y, mo, d) = (n(&created[0..4])?, n(&created[5..7])?, n(&created[8..10])?);
        let (h, mi, sec) = (
            n(&created[11..13])?,
            n(&created[14..16])?,
            n(&created[17..19])?,
        );
        let millis = n(&created[20..23])?;
        let date = time::Date::from_calendar_date(
            y as i32,
            time::Month::try_from(u8::try_from(mo).ok()?).ok()?,
            u8::try_from(d).ok()?,
        );
        let time = time::Time::from_hms_milli(h as u8, mi as u8, sec as u8, millis as u16);
        let dt = time::PrimitiveDateTime::new(date.ok()?, time.ok()?);
        Some(dt.assume_utc().unix_timestamp_nanos() as i64 / 1_000)
    };
    let micros = stored().or_else(|| {
        use time::format_description::well_known::Rfc3339;
        time::OffsetDateTime::parse(created, &Rfc3339)
            .ok()
            .and_then(|t| i64::try_from(t.unix_timestamp_nanos() / 1_000).ok())
    });
    micros.and_then(|v| u64::try_from(v).ok()).unwrap_or(0)
}

/// An opaque cursor: the two keyset columns, base64url-encoded JSON so a caller cannot
/// hand-craft a filter past the query builder.
pub fn encode_cursor(created: &str, id: &str) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json!([created, id]).to_string())
}

pub fn decode_cursor(cursor: &str) -> Option<(String, String)> {
    use base64::Engine;
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(cursor)
        .ok()?;
    let value: Value = serde_json::from_slice(&raw).ok()?;
    let pair = value.as_array()?;
    Some((
        pair.first()?.as_str()?.to_string(),
        pair.get(1)?.as_str()?.to_string(),
    ))
}

/// `logs.maxDays` from the app's PocketBase settings, for the UI's retention note. Missing,
/// oversized or unreadable settings mean PocketBase's own default, so the note never claims
/// more than known.
fn max_days(pb_data: &Path) -> Option<i64> {
    let conn = open_ro(pb_data, "data.db", META_DEADLINE).ok()??;
    let (raw, total): (Vec<u8>, i64) = conn
        .query_row(
            &format!(
                "SELECT substr(CAST(value AS BLOB),1,{MAX_SETTINGS}), length(CAST(value AS BLOB)) \
                 FROM _params WHERE key='settings'"
            ),
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok()?;
    if usize::try_from(total).ok()? > MAX_SETTINGS {
        return None;
    }
    let settings: Value = serde_json::from_slice(&raw).ok()?;
    settings["logs"]["maxDays"].as_i64()
}

/// The oldest row still retained (RFC 3339), so the UI can say how far back PocketBase keeps.
fn oldest_at(pb_data: &Path) -> Option<String> {
    let conn = open_ro(pb_data, "auxiliary.db", META_DEADLINE).ok()??;
    let created: Vec<u8> = conn
        .query_row(
            &format!(
                "SELECT substr(CAST(created AS BLOB),1,{RAW_KEY}) FROM _logs \
                 ORDER BY created ASC LIMIT 1"
            ),
            [],
            |r| r.get(0),
        )
        .ok()?;
    Some(micros_to_rfc3339(pocketbase_micros(
        &String::from_utf8_lossy(&created),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The child's read and the gateway's render, in one process.
    fn query(
        dir: &Path,
        q: &Query,
        secrets: &[String],
    ) -> Result<(Vec<Entry>, Option<String>), QueryError> {
        let page = render(read(dir, q)?, q, secrets)?;
        Ok((page.entries, page.next))
    }

    fn db(dir: &Path) -> Connection {
        let c = Connection::open(dir.join("auxiliary.db")).unwrap();
        c.execute_batch(
            "CREATE TABLE `_logs` (
                `id` TEXT PRIMARY KEY DEFAULT ('r'||lower(hex(randomblob(7)))) NOT NULL,
                `level` INTEGER DEFAULT 0 NOT NULL,
                `message` TEXT DEFAULT '' NOT NULL,
                `data` JSON DEFAULT '{}' NOT NULL,
                `created` TEXT DEFAULT (strftime('%Y-%m-%d %H:%M:%fZ')) NOT NULL
            );",
        )
        .unwrap();
        c
    }

    fn put(c: &Connection, id: &str, level: i64, message: &str, data: &str, created: &str) {
        c.execute(
            "INSERT INTO _logs (id, level, message, data, created) VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![id, level, message, data, created],
        )
        .unwrap();
    }

    #[test]
    fn reads_newest_first_with_opaque_keyset_paging() {
        let d = tempfile::tempdir().unwrap();
        let c = db(d.path());
        for i in 0..10 {
            put(
                &c,
                &format!("r{i:03}"),
                if i % 2 == 0 { 0 } else { 8 },
                &format!("m{i}"),
                "{\"type\":\"request\"}",
                &format!("2026-12-13 19:00:0{i}.000Z"),
            );
        }
        drop(c);

        let mut q = Query {
            limit: 4,
            ..Default::default()
        };
        let (page, next) = query(d.path(), &q, &[]).unwrap();
        assert_eq!(page[0].message, "m9");
        assert_eq!(page.len(), 4);
        let mut seen: Vec<String> = page.iter().map(|e| e.message.clone()).collect();
        // Walk the cursor to the end: every row exactly once, newest first.
        let mut cursor = next;
        while let Some(cur) = cursor {
            q.before = decode_cursor(&cur);
            let (page, next) = query(d.path(), &q, &[]).unwrap();
            seen.extend(page.iter().map(|e| e.message.clone()));
            cursor = next;
        }
        assert_eq!(
            seen,
            ["m9", "m8", "m7", "m6", "m5", "m4", "m3", "m2", "m1", "m0"]
        );
        // A forged cursor is only ever a filter value, never SQL.
        assert!(decode_cursor("not-a-cursor").is_none());
        assert!(decode_cursor("").is_none());
    }

    #[test]
    fn levels_times_and_filters_map_to_the_platform_shape() {
        let d = tempfile::tempdir().unwrap();
        let c = db(d.path());
        put(&c, "a", -4, "dbg", "{}", "2026-12-13 19:00:01.000Z");
        put(&c, "b", 0, "inf", "{}", "2026-12-13 19:00:02.000Z");
        put(&c, "c", 4, "wrn", "{}", "2026-12-13 19:00:03.000Z");
        put(&c, "d", 8, "err", "{}", "2026-12-13 19:00:04.000Z");
        drop(c);

        let (page, _) = query(
            d.path(),
            &Query {
                limit: 10,
                ..Default::default()
            },
            &[],
        )
        .unwrap();
        let levels: Vec<Option<Level>> = page.iter().map(|e| e.level).collect();
        assert_eq!(
            levels,
            [
                Some(Level::Error),
                Some(Level::Warn),
                Some(Level::Info),
                Some(Level::Debug)
            ]
        );
        assert!(
            page[3].time.starts_with("2026-12-13T19:00:01"),
            "{}",
            page[3].time
        );
        // `level` means "at least this severity".
        let warn = Query {
            level: Some(Level::Warn),
            limit: 10,
            ..Default::default()
        };
        let (page, _) = query(d.path(), &warn, &[]).unwrap();
        assert_eq!(page.len(), 2);
        // since inclusive, until exclusive.
        let window = Query {
            since: Some("2026-12-13 19:00:02.000Z".into()),
            until: Some("2026-12-13 19:00:04.000Z".into()),
            limit: 10,
            ..Default::default()
        };
        let (page, _) = query(d.path(), &window, &[]).unwrap();
        let got: Vec<String> = page.iter().map(|e| e.message.clone()).collect();
        assert_eq!(got, ["wrn", "inf"]);
    }

    #[test]
    fn secrets_are_redacted_and_large_values_cut() {
        let d = tempfile::tempdir().unwrap();
        let c = db(d.path());
        put(
            &c,
            "a",
            0,
            "logged hunter2-secret-value",
            "{\"url\":\"/api/x?t=hunter2-secret-value\",\"blob\":\"yyy\"}",
            "2026-12-13 19:00:01.000Z",
        );
        put(
            &c,
            "b",
            0,
            &format!("big {}", "z".repeat(MAX_TEXT * 2)),
            "{}",
            "2026-12-13 19:00:02.000Z",
        );
        drop(c);
        let secrets = ["hunter2-secret-value".to_string()];
        let (page, _) = query(
            d.path(),
            &Query {
                limit: 10,
                ..Default::default()
            },
            &secrets,
        )
        .unwrap();
        assert!(!page[0].message.contains("hunter2"), "{}", page[0].message);
        assert!(page[0].message.ends_with("… [truncated]"));
        assert!(page[0].message.len() < MAX_TEXT + 40);
        assert_eq!(page[1].message, "logged [secret]");
        assert_eq!(page[1].data["url"], "/api/x?t=[secret]");
        assert!(page[1].data["blob"].is_string());
    }

    #[test]
    fn a_missing_database_or_table_is_an_empty_page() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(
            query(
                d.path(),
                &Query {
                    limit: 10,
                    ..Default::default()
                },
                &[]
            )
            .unwrap()
            .0
            .len(),
            0
        );
        // auxiliary.db exists but PocketBase has never written the table.
        Connection::open(d.path().join("auxiliary.db")).unwrap();
        assert_eq!(
            query(
                d.path(),
                &Query {
                    limit: 10,
                    ..Default::default()
                },
                &[]
            )
            .unwrap()
            .0
            .len(),
            0
        );
        // Malformed JSON in data never fails the page.
        let c = db(d.path());
        put(&c, "a", 0, "x", "not json", "2026-12-13 19:00:01.000Z");
        drop(c);
        let (page, _) = query(
            d.path(),
            &Query {
                limit: 10,
                ..Default::default()
            },
            &[],
        )
        .unwrap();
        assert_eq!(page[0].data, json!({}));
    }

    #[test]
    fn a_non_object_data_payload_is_wrapped_not_dropped() {
        let d = tempfile::tempdir().unwrap();
        let c = db(d.path());
        put(
            &c,
            "a",
            0,
            "x",
            "\"just a string\"",
            "2026-12-13 19:00:01.000Z",
        );
        drop(c);

        let (page, _) = query(
            d.path(),
            &Query {
                limit: 10,
                ..Default::default()
            },
            &[],
        )
        .unwrap();
        assert_eq!(page[0].data["value"], "just a string");
    }

    fn all(d: &Path, secrets: &[String]) -> (Vec<Entry>, Option<String>) {
        query(
            d,
            &Query {
                limit: 1000,
                ..Default::default()
            },
            secrets,
        )
        .unwrap()
    }

    #[test]
    fn object_keys_are_redacted_too() {
        let d = tempfile::tempdir().unwrap();
        let c = db(d.path());
        put(
            &c,
            "a",
            0,
            "x",
            "{\"hunter2-secret-value\":{\"nested-hunter2-secret-value\":1},\"ok\":\"v\"}",
            "2026-12-13 19:00:01.000Z",
        );
        drop(c);
        let (page, _) = all(d.path(), &["hunter2-secret-value".to_string()]);
        let text = page[0].data.to_string();
        assert!(!text.contains("hunter2"), "{text}");
        assert!(page[0].data["[secret]"].is_object());
        assert_eq!(page[0].data["ok"], "v");
    }

    #[test]
    fn oversized_fields_are_bounded_before_parsing() {
        let d = tempfile::tempdir().unwrap();
        let c = db(d.path());
        let secret = "s3cr3t-value-0123456789";
        // A secret straddling the raw read boundary must not show as a fragment.
        let at = RAW_MESSAGE - 10;
        let msg = format!("{}{secret}{}", "a".repeat(at), "b".repeat(RAW_MESSAGE));
        put(&c, "a", 0, &msg, "{}", "2026-12-13 19:00:01.000Z");
        let big = format!("{{\"k\":\"{}\"}}", "x".repeat(MAX_DATA));
        put(&c, "b", 0, "m", &big, "2026-12-13 19:00:02.000Z");
        // Deeply nested JSON is refused by the parser, not recursed into.
        let deep = format!("{}{}", "[".repeat(10_000), "]".repeat(10_000));
        put(&c, "c", 0, "m", &deep, "2026-12-13 19:00:03.000Z");
        drop(c);
        let (page, _) = all(d.path(), &[secret.to_string()]);
        assert_eq!(page[0].data, json!({}));
        assert!(page[1].data["omitted"].is_string(), "{}", page[1].data);
        assert!(page[2].message.ends_with("… [truncated]"));
        assert!(!page[2].message.contains("s3cr3t"), "fragment leaked");
        assert!(page[2].message.len() < MAX_TEXT + 40);
    }

    #[test]
    fn a_page_stops_at_the_aggregate_size_and_the_cursor_continues() {
        let d = tempfile::tempdir().unwrap();
        let c = db(d.path());
        for i in 0..200 {
            let data = format!("{{\"k\":\"{}\"}}", "x".repeat(MAX_TEXT - 100));
            put(
                &c,
                &format!("r{i:03}"),
                0,
                &"m".repeat(MAX_TEXT - 100),
                &data,
                &format!("2026-12-13 19:{:02}:{:02}.000Z", i / 60, i % 60),
            );
        }
        drop(c);
        let mut q = Query {
            limit: 1000,
            ..Default::default()
        };
        let (page, next) = query(d.path(), &q, &[]).unwrap();
        assert!(page.len() < 200 && !page.is_empty(), "{}", page.len());
        let bytes: usize = page
            .iter()
            .map(|e| e.message.len() + e.data.to_string().len())
            .sum();
        assert!(bytes <= MAX_RESPONSE + 2 * MAX_TEXT);
        let mut seen = page.len();
        let mut cursor = next;
        while let Some(cur) = cursor {
            q.before = decode_cursor(&cur);
            let (page, next) = query(d.path(), &q, &[]).unwrap();
            seen += page.len();
            cursor = next;
        }
        assert_eq!(seen, 200, "every row exactly once across pages");
    }

    #[test]
    fn malformed_timestamps_levels_and_values_never_fail_the_page() {
        let d = tempfile::tempdir().unwrap();
        let c = db(d.path());
        // Multi-byte text at the fixed length of a timestamp used to split a char boundary.
        put(&c, "a", 0, "m", "{}", "2026-12-13 19:00:0é.00Z\u{e9}");
        put(&c, "b", 0, "m", "{}", "garbage");
        put(&c, "c", 0, "m", "{}", "2026-13-45 99:99:99.000Z");
        c.execute(
            "INSERT INTO _logs (id, level, message, data, created) VALUES ('d', 'loud', x'ff00fe', x'00ff', '2026-12-13 19:00:09.000Z')",
            [],
        )
        .unwrap();
        drop(c);
        let (page, _) = all(d.path(), &[]);
        assert_eq!(page.len(), 4);
        let bad = page.iter().find(|e| e.level.is_none()).unwrap();
        assert_eq!(bad.data, json!({}));
        assert!(page.iter().filter(|e| e.time.starts_with("1970")).count() >= 3);
    }

    #[test]
    fn a_symlinked_or_hard_linked_database_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let c = db(other.path());
        put(&c, "a", 0, "other app", "{}", "2026-12-13 19:00:01.000Z");
        drop(c);
        let link = d.path().join("auxiliary.db");
        std::os::unix::fs::symlink(other.path().join("auxiliary.db"), &link).unwrap();
        let q = Query {
            limit: 10,
            ..Default::default()
        };
        assert_eq!(query(d.path(), &q, &[]).err(), Some(QueryError::Bad));
        assert!(oldest_at(d.path()).is_none());
        std::fs::remove_file(&link).unwrap();
        std::fs::hard_link(other.path().join("auxiliary.db"), &link).unwrap();
        assert_eq!(query(d.path(), &q, &[]).err(), Some(QueryError::Bad));
        // A symlinked pb_data directory itself.
        let parent = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(other.path(), parent.path().join("pb_data")).unwrap();
        assert_eq!(
            query(&parent.path().join("pb_data"), &q, &[]).err(),
            Some(QueryError::Bad)
        );
    }

    #[test]
    fn a_hostile_database_is_not_trusted() {
        let d = tempfile::tempdir().unwrap();
        // Not a database at all.
        std::fs::write(d.path().join("auxiliary.db"), vec![0xAB; 4096]).unwrap();
        let q = Query {
            limit: 10,
            ..Default::default()
        };
        assert!(query(d.path(), &q, &[]).is_err());
        // `_logs` as an endless view: the deadline interrupts it.
        std::fs::remove_file(d.path().join("auxiliary.db")).unwrap();
        let c = Connection::open(d.path().join("auxiliary.db")).unwrap();
        c.execute_batch(
            "CREATE VIEW `_logs` AS WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n) \
             SELECT 'i' AS id, 0 AS level, 'm' AS message, '{}' AS data, 'z' AS created FROM n;",
        )
        .unwrap();
        drop(c);
        // A view is not a table: treated as no native log.
        assert_eq!(query(d.path(), &q, &[]).unwrap().0.len(), 0);
        // Whatever the database makes SQLite do is interrupted at the deadline.
        let conn = open_ro(d.path(), "auxiliary.db", Duration::from_millis(100))
            .unwrap()
            .unwrap();
        let t = Instant::now();
        assert!(
            conn.query_row("SELECT count(*) FROM _logs", [], |r| r.get::<_, i64>(0))
                .is_err()
        );
        assert!(t.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn concurrent_reads_are_capped() {
        let held: Vec<Slot> = (0..MAX_CONCURRENT)
            .filter_map(|_| Slot::try_acquire())
            .collect();
        let full = Slot::try_acquire().is_none();
        drop(held);
        assert!(full);
        assert!(Slot::try_acquire().is_some());
    }

    #[test]
    fn the_childs_answer_round_trips_and_a_stray_run_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let c = db(d.path());
        put(&c, "a", 0, "kept", "{}", "2026-12-13 19:00:01.000Z");
        put(
            &c,
            "b",
            8,
            "bad\u{fffd}",
            "{\"k\":1}",
            "2026-12-13 19:00:02.000Z",
        );
        drop(c);
        let q = Query {
            limit: 10,
            ..Default::default()
        };
        // What the child prints is what the gateway parses.
        let wire = serde_json::to_string(&read(d.path(), &q)).unwrap();
        let raw = serde_json::from_str::<Result<Raw, QueryError>>(&wire)
            .unwrap()
            .unwrap();
        let page = render(raw, &q, &[]).unwrap();
        assert_eq!(page.entries.len(), 2);
        assert_eq!(page.oldest.as_deref(), Some("2026-12-13T19:00:01Z"));
        // Not an app identity behind the launcher (the test runner, or root): refused.
        let dir = d.path().to_string_lossy().into_owned();
        assert_eq!(child_main(&[dir, "{}".into()]), 125);
        assert_eq!(child_main(&[]), 125);
    }
}
