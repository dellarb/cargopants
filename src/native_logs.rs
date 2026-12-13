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
//! Rows are redacted and cut on the way out, exactly like the platform log's ingest (D31):
//! PocketBase's `data` payload carries request metadata (paths, remote IPs, user agents) and
//! error details, and its `message` may echo a value the app logged.

use crate::logs::{Level, micros_to_rfc3339};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};

/// One entry's message and each rendered field value are cut here (`… [truncated]`), matching
/// the platform log's line cap. A `data` payload is small in practice, but nothing stops a
/// release from logging a large object.
pub const MAX_TEXT: usize = 8 * 1024;
/// How long SQLite may wait for a lock before the query is reported as busy.
const BUSY_TIMEOUT: Duration = Duration::from_millis(2_000);
/// A page can never return more rows than this, whatever `limit` asks for.
pub const MAX_LIMIT: usize = 1000;

/// One row of `_logs`, already rendered for the API.
pub struct Entry {
    pub time: String,
    pub level: Option<Level>,
    pub message: String,
    pub data: Value,
    /// The keyset cursor: `(created, id)` of this row, opaque to callers.
    pub cursor: String,
}

/// One page of PocketBase's own log for the `pb_data` directory `dir`, newest first. A
/// missing database or table is an empty page: an app that has never started has no native
/// log yet, which is not an error.
pub fn query(
    pb_data: &Path,
    q: &Query,
    secrets: &[String],
) -> Result<(Vec<Entry>, Option<String>), QueryError> {
    query_at(&pb_data.join("auxiliary.db"), q, secrets)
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

fn cut(text: &str) -> String {
    if text.len() <= MAX_TEXT {
        return text.to_string();
    }
    let mut end = MAX_TEXT;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{} … [truncated]", &text[..end])
}

/// Redact the app's secret values and cut every string in a value, in place.
fn clean(value: &mut Value, secrets: &[String]) {
    match value {
        Value::String(s) => {
            *s = cut(&crate::lifecycle::redact_secrets(s, secrets));
        }
        Value::Array(items) => items.iter_mut().for_each(|v| clean(v, secrets)),
        Value::Object(map) => map.values_mut().for_each(|v| clean(v, secrets)),
        _ => {}
    }
}

fn query_at(
    path: &Path,
    q: &Query,
    secrets: &[String],
) -> Result<(Vec<Entry>, Option<String>), QueryError> {
    if !path.is_file() {
        return Ok((Vec::new(), None));
    }
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|_| QueryError::Busy)?;
    let _ = conn.busy_timeout(BUSY_TIMEOUT);
    let has_table: bool = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='_logs'",
            [],
            |_| Ok(true),
        )
        .unwrap_or(false);
    if !has_table {
        return Ok((Vec::new(), None));
    }
    let limit = q.limit.clamp(1, MAX_LIMIT);
    let mut sql = String::from("SELECT id, level, message, data, created FROM _logs WHERE 1=1");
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
    let mut entries = Vec::new();
    while let Some(row) = rows.next().map_err(|_| QueryError::Busy)? {
        let id: String = row.get(0).map_err(|_| QueryError::Bad)?;
        let level: i64 = row.get(1).map_err(|_| QueryError::Bad)?;
        let message: String = row.get(2).map_err(|_| QueryError::Bad)?;
        let data: String = row.get(3).map_err(|_| QueryError::Bad)?;
        let created: String = row.get(4).map_err(|_| QueryError::Bad)?;
        if entries.len() == limit {
            break;
        }
        let mut data = serde_json::from_str::<Value>(&data).unwrap_or_else(|_| json!({}));
        if !data.is_object() {
            data = json!({ "value": data });
        }
        clean(&mut data, secrets);
        entries.push(Entry {
            time: micros_to_rfc3339(pocketbase_micros(&created)),
            level: level_of(level),
            message: cut(&crate::lifecycle::redact_secrets(&message, secrets)),
            data,
            cursor: encode_cursor(&created, &id),
        });
    }
    let next = (entries.len() == limit).then(|| entries.last().map(|e| e.cursor.clone()));
    Ok((entries, next.flatten()))
}

/// `2026-12-13 19:01:52.131Z` (PocketBase's `created`) to microseconds since the epoch. The
/// format is fixed by PocketBase's schema default, so it is parsed by hand; the RFC 3339 form
/// is accepted too, so a row written by a different release still has a real timestamp.
fn pocketbase_micros(created: &str) -> u64 {
    let n = |s: &str| -> Option<i64> { s.parse::<i64>().ok() };
    let stored = || -> Option<i64> {
        let b = created.as_bytes();
        // YYYY-MM-DD HH:MM:SS.sssZ
        if b.len() != 24 || b[4] != b'-' || b[7] != b'-' || b[10] != b' ' {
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

/// `logs.maxDays` from the app's PocketBase settings, for the UI's retention note. Missing or
/// unreadable settings mean PocketBase's own default, so the note never claims more than known.
pub fn max_days(pb_data: &Path) -> Option<i64> {
    let conn = Connection::open_with_flags(
        pb_data.join("data.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    let _ = conn.busy_timeout(Duration::from_millis(500));
    let raw: String = conn
        .query_row("SELECT value FROM _params WHERE key='settings'", [], |r| {
            r.get(0)
        })
        .ok()?;
    let settings: Value = serde_json::from_str(&raw).ok()?;
    settings["logs"]["maxDays"].as_i64()
}

/// The oldest row still retained (RFC 3339), so the UI can say how far back PocketBase keeps.
pub fn oldest_at(pb_data: &Path) -> Option<String> {
    let conn = Connection::open_with_flags(
        pb_data.join("auxiliary.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    let _ = conn.busy_timeout(Duration::from_millis(500));
    let created: String = conn
        .query_row(
            "SELECT created FROM _logs ORDER BY created ASC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .ok()?;
    Some(micros_to_rfc3339(pocketbase_micros(&created)))
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
