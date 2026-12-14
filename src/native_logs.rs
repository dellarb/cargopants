//! PocketBase's own request/app log (D74).
//!
//! PocketBase writes its native log into the `_logs` table of the app's `pb_data/auxiliary.db`
//! (`id, level, message, data, created`). The platform never writes, checkpoints, vacuums or
//! prunes it: PocketBase owns the table, its `logs.maxDays`/`logs.minLevel` settings and its
//! cleanup job. This module only *reads* it, for the host-only `GET .../pocketbase-logs`
//! endpoint and the dashboard's second log sub-tab.
//!
//! Reading is read-only (`mode=ro`) and therefore safe against a running worker and against one
//! that died leaving a hot WAL: the spike on the pinned 0.43.1 recorded concurrent reads during
//! live traffic with no error and no lag, and read the rows a crashed worker had left in its
//! WAL. A reader never starts, wakes or stops a worker, so a dormant, disabled or crashed app's
//! retained log is still readable.
//!
//! **Every read runs as the app, never as the gateway.** Opening a WAL database creates its
//! `-wal` and `-shm` side files if they are missing, owned by whoever opened it. Once a worker
//! has exited, SQLite removes them; a read made between the close and its own cleanup — as the
//! gateway, with `DAC_OVERRIDE` — could leave them owned by the gateway, and the app's next
//! write then failed with `SQLITE_CANTOPEN` (a real failure on ARM64, where SQLite's unlink path
//! differs by host). So the query itself runs under the app's uid/gid through the platform's own
//! launcher (`launcher.c`, `native-log` mode), which is where every worker already gets its
//! identity from. This thread only prepares the request and renders the answer, so no SQLite
//! connection is ever opened here in the gateway's process. The launcher prints the raw rows;
//! the bounds, decoding and redaction below are unchanged.
//!
//! Rows are redacted and cut on the way out, exactly like the platform log's ingest (D31):
//! PocketBase's `data` payload carries request metadata (paths, remote IPs, user agents) and
//! error details, and its `message` may echo a value the app logged.

use crate::logs::{Level, micros_to_rfc3339};
use serde_json::{Value, json};
use std::{
    os::unix::process::CommandExt,
    path::Path,
    process::{Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

/// One entry's message and each rendered field value are cut here (`… [truncated]`), matching
/// the platform log's line cap. A `data` payload is small in practice, but nothing stops a
/// release from logging a large object.
pub const MAX_TEXT: usize = 8 * 1024;
/// A page can never return more rows than this, whatever `limit` asks for.
pub const MAX_LIMIT: usize = 1000;
/// The database is app-controlled (the worker owns `pb_data`), so every read is bounded before
/// anything is parsed: `message` is read at most this many raw bytes, `data` is only parsed when
/// it is at most `MAX_DATA` bytes, and a page stops growing past `MAX_RESPONSE` rendered bytes
/// (the rest is one cursor away). The launcher refuses a row or value over 16 MiB (SQLite's own
/// limit), which fails the page closed.
const RAW_MESSAGE: usize = 4 * MAX_TEXT;
pub const MAX_DATA: usize = 64 * 1024;
pub const MAX_RESPONSE: usize = 1024 * 1024;
/// The longest value SQLite will materialise from the app's database.
pub const MAX_ROW: u32 = 16 * 1024 * 1024;
/// `logs.maxDays` is read from PocketBase's settings JSON, itself app-controlled.
const MAX_SETTINGS: usize = 256 * 1024;
/// How long the launcher gets to start, read and answer, before it is killed.
const RUN_DEADLINE: Duration = Duration::from_secs(10);
/// The launcher's answer for one page is bounded (one row per `MAX_LIMIT`, each cut as below),
/// so anything past this is not an answer this module produced.
const MAX_OUTPUT: u64 = 64 * 1024 * 1024;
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

/// One page of PocketBase's own log for the app's `pb_data` directory, newest first. A missing
/// database or table is an empty page: an app that has never started has no native log yet,
/// which is not an error. `reader` is the app's own filesystem identity ([`Reader`]), so the
/// open that creates the WAL side files runs as the app.
pub fn query(reader: &Reader, q: &Query, secrets: &[String]) -> Result<Page, QueryError> {
    let rows = reader.rows(&Request::from_query(q))?;
    let limit = q.limit.clamp(1, MAX_LIMIT);
    let mut entries = Vec::new();
    let (mut size, mut more) = (0usize, false);
    for row in rows {
        if entries.len() == limit {
            break;
        }
        let message = render_message(row.message, row.message_bytes, secrets);
        let data = render_data(row.data, row.data_bytes, secrets);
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
    let oldest = reader.oldest()?;
    Ok(Page {
        entries,
        next: next.flatten(),
        oldest: oldest.map(|created| micros_to_rfc3339(pocketbase_micros(&created))),
        max_days: reader.max_days(),
    })
}

/// One page plus the retention hint the UI states (D74): PocketBase's own oldest retained row,
/// and its `logs.maxDays` when the app's settings were readable.
pub struct Page {
    pub entries: Vec<Entry>,
    pub next: Option<String>,
    pub oldest: Option<String>,
    pub max_days: Option<i64>,
}

#[derive(Debug, PartialEq, Eq)]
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
#[derive(Default)]
pub struct Query {
    pub since: Option<String>,
    pub until: Option<String>,
    pub level: Option<Level>,
    pub limit: usize,
    /// `(created, id)` from an earlier page's `next_cursor`.
    pub before: Option<(String, String)>,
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
fn render_message(mut raw: Vec<u8>, total: i64, secrets: &[String]) -> String {
    let cut_raw = i64::try_from(raw.len()).is_ok_and(|n| n < total);
    if cut_raw {
        let guard = secrets
            .iter()
            .map(String::len)
            .max()
            .unwrap_or(0)
            .clamp(256, RAW_MESSAGE / 2);
        raw.truncate(raw.len().saturating_sub(guard));
    }
    let text = String::from_utf8_lossy(&raw);
    cut(&crate::lifecycle::redact_secrets(&text, secrets), cut_raw)
}

/// The `data` payload as an object: oversized, malformed or non-object content never fails the
/// page.
fn render_data(raw: Option<Vec<u8>>, total: i64, secrets: &[String]) -> Value {
    let Some(raw) = raw else { return json!({}) };
    if i64::try_from(MAX_DATA).is_ok_and(|m| total > m) {
        return json!({ "omitted": format!("data field of {total} bytes is larger than {MAX_DATA}") });
    }
    let mut data = serde_json::from_slice::<Value>(&raw).unwrap_or_else(|_| json!({}));
    if !data.is_object() {
        data = json!({ "value": data });
    }
    clean(&mut data, secrets);
    data
}

/// Where the launcher reads from: the app's identity and the executables to run as it.
#[derive(Clone)]
pub struct Reader {
    id: u32,
    pb_data: std::path::PathBuf,
    paths: crate::platform::Paths,
    /// The gateway's own isolation decision, so the read gets exactly the worker's second
    /// layer when that layer is on. It is never needed for the identity: the launcher's
    /// identity check is its own, and it fails closed.
    landlock: bool,
}

impl Reader {
    /// `None` until the app has an identity (its worker could not run either).
    pub fn new(
        app_id: Option<u32>,
        pb_data: &Path,
        paths: crate::platform::Paths,
        landlock: bool,
    ) -> Option<Reader> {
        app_id
            .filter(|id| crate::isolation::is_app_id(*id))
            .map(|id| Reader {
                id,
                pb_data: pb_data.to_path_buf(),
                paths,
                landlock,
            })
    }

    /// Run the launcher's `native-log` mode as the app's uid/gid:
    /// `launcher native-log <pocketbase> <pb_data> (rows|settings) <landlock>`, with the request
    /// on stdin and the answer on stdout. This is the same pre-exec identity switch every worker start uses, so
    /// the app can only ever be handed a process that is exactly its own identity (the launcher
    /// verifies it and exits 125 otherwise) and that reads only its own `pb_data`.
    fn run(&self, request: &Request, settings: bool) -> Result<Answer, QueryError> {
        let landlock = self.landlock;
        let mut command = Command::new(&self.paths.launcher);
        command
            .arg("native-log")
            .arg(&self.paths.pocketbase)
            .arg(&self.pb_data)
            .arg(if settings { "settings" } else { "rows" })
            .arg(if landlock { "on" } else { "off" });
        let id = self.id;
        unsafe {
            command.pre_exec(move || crate::isolation::become_app(id));
        }
        command
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().map_err(|_| QueryError::Busy)?;
        if let Some(mut stdin) = child.stdin.take() {
            let body = request.encode();
            std::thread::spawn(move || {
                use std::io::Write;
                let _ = stdin.write_all(&body);
            });
        }
        let output = wait_bounded(child, RUN_DEADLINE).ok_or(QueryError::Busy)?;
        match output.status.code() {
            Some(0) => Answer::parse(&output.stdout),
            // The launcher's own refusal (its identity check, a refused path, a malformed
            // request) exits 125: the read is unreadable, never retried and never widened. Its
            // one-line reason goes to the container's stderr, never to the API.
            Some(125) => {
                let why = String::from_utf8_lossy(&output.stderr);
                eprintln!(
                    "native log read as identity {}: launcher refused: {}",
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

    fn rows(&self, request: &Request) -> Result<Vec<Row>, QueryError> {
        match self.run(request, false)? {
            Answer::Rows(rows) => Ok(rows),
            Answer::Oldest(_) | Answer::Settings(..) => Err(QueryError::Bad),
        }
    }

    /// `logs.maxDays` from the app's PocketBase settings (`data.db`), for the UI's retention
    /// note. Missing, oversized or unreadable settings mean `None`, so the note never claims
    /// more than is known.
    fn max_days(&self) -> Option<i64> {
        let empty = Request {
            level: i64::MIN,
            limit: -1,
            ..Default::default()
        };
        match self.run(&empty, true).ok()? {
            Answer::Settings(raw, total) => {
                let raw = raw?;
                if usize::try_from(total).ok().is_none_or(|t| t > MAX_SETTINGS) {
                    return None;
                }
                let settings: Value = serde_json::from_slice(&raw).ok()?;
                settings["logs"]["maxDays"].as_i64()
            }
            _ => None,
        }
    }

    fn oldest(&self) -> Result<Option<String>, QueryError> {
        let request = Request {
            level: i64::MIN,
            limit: -1,
            ..Default::default()
        };
        match self.run(&request, false)? {
            Answer::Oldest(oldest) => Ok(oldest),
            Answer::Rows(_) | Answer::Settings(..) => Err(QueryError::Bad),
        }
    }
}

/// Wait for the launcher while draining its output, then kill it if it outlives the deadline.
/// The readers are bounded too: a process that never exits still cannot grow the buffer past
/// `MAX_OUTPUT`, at which point it is killed as well.
fn wait_bounded(mut child: std::process::Child, within: Duration) -> Option<std::process::Output> {
    use std::io::Read;
    let deadline = Instant::now() + within;
    let (out, err) = (child.stdout.take()?, child.stderr.take()?);
    let drain = |mut pipe: Box<dyn Read + Send>, cap: u64| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.by_ref().take(cap).read_to_end(&mut buf);
            // Anything past the cap is not an answer this module produced: read to the end so
            // the child never blocks on a full pipe, but keep only the bound.
            let _ = std::io::copy(&mut pipe, &mut std::io::sink());
            buf
        })
    };
    let out = drain(Box::new(out), MAX_OUTPUT);
    let err = drain(Box::new(err), 64 * 1024);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(2)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    Some(std::process::Output {
        status,
        stdout: out.join().ok()?,
        stderr: err.join().ok()?,
    })
}

/// The bound values of the launcher's fixed statement (`native-log` in `launcher/launcher.c`).
/// Order and kinds are fixed there: text, text, integer, text, integer.
#[derive(Default)]
struct Request {
    since: String,
    until: String,
    /// The `level >=` floor; `i64::MIN` is "any level".
    level: i64,
    /// The keyset cursor's `created`, empty when there is none.
    before: String,
    /// 1..=`MAX_LIMIT` for a page; `-1` asks only for the oldest retained `created`.
    limit: i64,
}

impl Request {
    fn from_query(q: &Query) -> Request {
        Request {
            since: q.since.clone().unwrap_or_default(),
            until: q.until.clone().unwrap_or_default(),
            level: q.level.map_or(i64::MIN, level_floor),
            before: q
                .before
                .as_ref()
                .map(|(created, _)| created.clone())
                .unwrap_or_default(),
            limit: q.limit.clamp(1, MAX_LIMIT) as i64,
        }
    }

    /// NUL-terminated `KIND\nVALUE` entries; an empty text value binds SQL NULL.
    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for (kind, value) in [
            ("s", self.since.clone()),
            ("s", self.until.clone()),
            ("i", self.level.to_string()),
            ("s", self.before.clone()),
            ("i", self.limit.to_string()),
        ] {
            out.extend_from_slice(kind.as_bytes());
            out.push(b'\n');
            out.extend_from_slice(value.as_bytes());
            out.push(0);
        }
        out
    }
}

/// One raw row of `_logs` as the launcher read it. Every blob is the bounded raw prefix plus
/// its full byte length, exactly as the gateway's own query used to select it.
struct Row {
    id: String,
    level: Option<i64>,
    message: Vec<u8>,
    message_bytes: i64,
    data: Option<Vec<u8>>,
    data_bytes: i64,
    created: String,
}

enum Answer {
    Rows(Vec<Row>),
    Oldest(Option<String>),
    /// The app's `_params.settings` value, with its full byte length.
    Settings(Option<Vec<u8>>, i64),
}

fn text(v: &Value) -> String {
    v.as_str().map(str::to_string).unwrap_or_default()
}

fn bytes(v: &Value) -> Vec<u8> {
    v.as_str()
        .map(|s| s.as_bytes().to_vec())
        .unwrap_or_default()
}

impl Answer {
    fn parse(out: &[u8]) -> Result<Answer, QueryError> {
        let value: Value = serde_json::from_slice(out).map_err(|_| QueryError::Bad)?;
        if value.get("error").is_some() {
            return Err(QueryError::Busy);
        }
        if let Some(settings) = value.get("settings") {
            let total = value
                .get("settings_bytes")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            return Ok(Answer::Settings(
                (!settings.is_null()).then(|| bytes(settings)),
                total,
            ));
        }
        if let Some(oldest) = value.get("oldest") {
            return Ok(Answer::Oldest((!oldest.is_null()).then(|| text(oldest))));
        }
        let rows = value
            .get("rows")
            .and_then(Value::as_array)
            .ok_or(QueryError::Bad)?;
        let mut parsed = Vec::with_capacity(rows.len());
        for row in rows {
            let f = row
                .as_array()
                .filter(|f| f.len() == 7)
                .ok_or(QueryError::Bad)?;
            parsed.push(Row {
                id: text(&f[0]),
                level: f[1].as_i64(),
                message: bytes(&f[2]),
                message_bytes: f[3].as_i64().unwrap_or(0),
                data: (!f[4].is_null()).then(|| bytes(&f[4])),
                data_bytes: f[5].as_i64().unwrap_or(0),
                created: text(&f[6]),
            });
        }
        Ok(Answer::Rows(parsed))
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_launcher_checks_cover_every_bound_this_module_sends() {
        // The launcher's statement and its request parser are the other half of these bounds;
        // the two must agree or a page would silently be read differently (D74).
        let src = include_str!("../launcher/launcher.c");
        assert!(src.contains(&format!("define NL_MAX_ROWS {MAX_LIMIT}")));
        assert!(src.contains(&format!("define NL_RAW_MESSAGE {}", RAW_MESSAGE)));
        assert!(src.contains(&format!("define NL_MAX_DATA {MAX_DATA}")));
        assert!(src.contains(&format!("define NL_MAX_SETTINGS {MAX_SETTINGS}")));
        assert!(src.contains(&format!("define NL_ROW_LIMIT {}", MAX_ROW)));
        assert!(src.contains("native-log"));
        assert!(src.contains("SQLITE_OPEN_READONLY"));
        assert!(src.contains("SQLITE_OPEN_NOFOLLOW"));
        // No app-controlled value reaches the statement text: the request carries values only.
        assert!(src.contains("nl_bind("));
    }

    #[test]
    fn a_request_encodes_five_values_that_round_trip_the_query() {
        let q = Query {
            since: Some("2026-12-13 19:00:00.000Z".into()),
            until: Some("2026-12-13 20:00:00.000Z".into()),
            level: Some(Level::Warn),
            limit: 7,
            before: Some(("2026-12-13 19:30:00.000Z".into(), "r1".into())),
        };
        let request = Request::from_query(&q);
        let encoded = request.encode();
        let entries: Vec<&[u8]> = encoded
            .split(|b| *b == 0)
            .filter(|s| !s.is_empty())
            .collect();
        assert_eq!(
            entries,
            [
                b"s\n2026-12-13 19:00:00.000Z".as_slice(),
                b"s\n2026-12-13 20:00:00.000Z",
                b"i\n3",
                b"s\n2026-12-13 19:30:00.000Z",
                b"i\n7",
            ]
        );
        // No filter is an empty text value (NULL) and "any level"; the cursor's id is not sent.
        let plain = Request::from_query(&Query {
            limit: 200,
            ..Default::default()
        });
        let encoded = plain.encode();
        let entries: Vec<&[u8]> = encoded
            .split(|b| *b == 0)
            .filter(|s| !s.is_empty())
            .collect();
        assert_eq!(
            entries,
            [
                b"s\n",
                b"s\n",
                format!("i\n{}", i64::MIN).as_bytes(),
                b"s\n",
                b"i\n200"
            ]
        );
    }

    #[test]
    fn the_launchers_answer_is_parsed_or_refused() {
        let ok = br#"{"rows":[["r1",0,"hi",5,"{\"a\":1}",7,"2026-12-13 19:00:01.000Z"]]}"#;
        let Answer::Rows(rows) = Answer::parse(ok).unwrap() else {
            panic!()
        };
        assert_eq!(
            (
                rows[0].id.as_str(),
                rows[0].level,
                rows[0].message.as_slice()
            ),
            ("r1", Some(0), b"hi".as_slice())
        );
        assert_eq!(
            (rows[0].data.clone().unwrap(), rows[0].data_bytes),
            (b"{\"a\":1}".to_vec(), 7)
        );
        // An error the launcher reported (a locked or unreadable database) is busy, not empty.
        assert_eq!(
            Answer::parse(br#"{"error":5}"#).err(),
            Some(QueryError::Busy)
        );
        assert_eq!(
            Answer::parse(br#"{"error":9}"#).err(),
            Some(QueryError::Busy)
        );
        // Truncated or foreign output is refused, never read as a short page.
        assert_eq!(Answer::parse(br#"{"rows":[["#).err(), Some(QueryError::Bad));
        assert_eq!(Answer::parse(b"[]").err(), Some(QueryError::Bad));
        assert_eq!(
            Answer::parse(br#"{"rows":[["a"]]}"#).err(),
            Some(QueryError::Bad)
        );
        // Retention probes.
        assert!(matches!(
            Answer::parse(br#"{"oldest":null}"#).unwrap(),
            Answer::Oldest(None)
        ));
        assert!(
            matches!(Answer::parse(br#"{"oldest":"z"}"#).unwrap(), Answer::Oldest(Some(o)) if o == "z")
        );
        assert!(matches!(
            Answer::parse(br#"{"settings":null,"settings_bytes":0}"#).unwrap(),
            Answer::Settings(None, 0)
        ));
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
}
