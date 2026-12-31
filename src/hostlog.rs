//! The host log (D120): retained, bounded host-level events, mirrored to stdout as JSON lines.
//!
//! It is a second `LogStore` (same segment format, redaction, retention and paging as an
//! app's log, D31) with one pseudo-app, [`HOST_ID`], rooted outside `apps/`. Every entry is
//! also written to the process's stdout as one JSON object per line, so `docker logs` and any
//! Docker logging driver (`json-file`, `syslog`, `journald`, ...) receive it. The platform
//! itself speaks no syslog protocol.
//!
//! Producers never block: the store queues, and a failure to write stdout is ignored.
//! Credentials, tokens and key material are never logged; key and session ids are.

use crate::{
    events::Event,
    logs::{Entry, Level, LogStore, Source, micros_to_rfc3339, now_micros},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{self, Write},
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// The pseudo-app id the host log is kept under (its own root, so no app id can collide).
pub const HOST_ID: &str = "host";
/// A noisy event (failed logins) is written at most once per this window, with a count of the
/// occurrences it stands for.
const THROTTLE: Duration = Duration::from_secs(60);

pub const STARTED: &str = "host.started";
pub const STOPPING: &str = "host.stopping";
pub const STOPPED: &str = "host.stopped";
pub const LOGIN_SUCCEEDED: &str = "host.login_succeeded";
pub const LOGIN_FAILED: &str = "host.login_failed";
pub const LOGOUT: &str = "host.logout";
pub const KEY_CREATED: &str = "host.key_created";
pub const KEY_ROTATED: &str = "host.key_rotated";
pub const KEY_CLAIMED: &str = "host.key_claimed";
pub const KEY_REVOKED: &str = "host.key_revoked";
pub const SETTINGS_CHANGED: &str = "host.settings_changed";
pub const APP_CREATED: &str = "host.app_created";
pub const APP_UPDATED: &str = "host.app_updated";
pub const APP_DELETED: &str = "host.app_deleted";
pub const APP_LOGS_CLEARED: &str = "host.app_logs_cleared";
pub const LOGS_CLEARED: &str = "host.logs_cleared";
pub const STORAGE_SCAN: &str = "host.storage_scan";
pub const STORAGE_FLOOR_CROSSED: &str = "host.storage_floor_crossed";
pub const PREVIEW_STARTED: &str = "host.preview_started";
pub const PREVIEW_STOPPED: &str = "host.preview_stopped";
pub const PREVIEW_FAILED: &str = "host.preview_failed";

/// Every name the host log can carry (D120 documents each; a test holds the two together).
pub const EVENTS: [&str; 35] = [
    STARTED,
    STOPPING,
    STOPPED,
    LOGIN_SUCCEEDED,
    LOGIN_FAILED,
    LOGOUT,
    KEY_CREATED,
    KEY_ROTATED,
    KEY_CLAIMED,
    KEY_REVOKED,
    SETTINGS_CHANGED,
    APP_CREATED,
    APP_UPDATED,
    APP_DELETED,
    APP_LOGS_CLEARED,
    LOGS_CLEARED,
    STORAGE_SCAN,
    STORAGE_FLOOR_CROSSED,
    "host.app_started",
    "host.app_stopped",
    "host.app_start_failed",
    "host.app_crashed",
    "host.app_evicted",
    "host.app_restarted",
    "host.app_mode_changed",
    "host.app_activated",
    "host.app_activation_failed",
    "host.app_resource_limit_exceeded",
    "host.app_storage_allowance_exceeded",
    "host.app_cron_wake_failed",
    "host.app_cron_wake_missed",
    "host.app_backup_failed",
    PREVIEW_STARTED,
    PREVIEW_STOPPED,
    PREVIEW_FAILED,
];

/// The host-log name an app event is mirrored under, or `None` for the noisy ones
/// (cooldowns, dropped output, late cron wakes, per-connection egress blocks).
pub fn mirror_name(event: Event) -> Option<&'static str> {
    Some(match event {
        Event::WorkerStarted => "host.app_started",
        Event::WorkerStopped => "host.app_stopped",
        Event::StartFailed => "host.app_start_failed",
        Event::Crashed => "host.app_crashed",
        Event::Evicted => "host.app_evicted",
        Event::Restarted => "host.app_restarted",
        Event::ModeChanged => "host.app_mode_changed",
        Event::Activated => "host.app_activated",
        Event::ActivationFailed => "host.app_activation_failed",
        Event::ResourceLimitExceeded => "host.app_resource_limit_exceeded",
        Event::StorageAllowanceExceeded => "host.app_storage_allowance_exceeded",
        Event::CronWakeFailed => "host.app_cron_wake_failed",
        Event::CronWakeMissed => "host.app_cron_wake_missed",
        Event::BackupFailed => "host.app_backup_failed",
        Event::StorageFloorCrossed => STORAGE_FLOOR_CROSSED,
        Event::CooldownStarted
        | Event::LogsCleared
        | Event::OutputDropped
        | Event::CronWakeLate
        | Event::EgressBlocked
        | Event::EgressBrokerFailed => return None,
    })
}

pub struct HostLog {
    store: Arc<LogStore>,
    /// Per throttled event name: when it last passed and how many were held back since.
    throttled: Mutex<HashMap<&'static str, (Instant, u64)>>,
}

impl HostLog {
    /// `root` is the host log's own directory (outside `apps/`); it is created if absent.
    pub fn new(root: &Path, max_bytes: u64, max_age_days: u64) -> io::Result<HostLog> {
        std::fs::create_dir_all(root.join(HOST_ID).join("logs"))?;
        Ok(HostLog {
            store: Arc::new(LogStore::with_clear_event(
                root.to_path_buf(),
                max_bytes,
                max_age_days,
                LOGS_CLEARED,
            )),
            throttled: Mutex::new(HashMap::new()),
        })
    }

    pub fn store(&self) -> &Arc<LogStore> {
        &self.store
    }

    /// Record one host event (and mirror it to stdout). Never blocks.
    pub fn event(
        &self,
        name: &'static str,
        level: Level,
        message: impl Into<String>,
        fields: Value,
    ) {
        debug_assert!(EVENTS.contains(&name), "undocumented host event {name}");
        let message = message.into();
        let mut fields = if fields.is_object() {
            fields
        } else {
            json!({})
        };
        fields["event"] = name.into();
        let micros = now_micros();
        mirror_stdout(micros, level, &message, &fields);
        self.store.push(
            HOST_ID,
            Entry {
                micros,
                source: Source::Lifecycle,
                level: Some(level),
                message,
                fields: Some(fields),
            },
        );
    }

    /// As `event`, for something an unauthenticated caller can repeat at will: at most one entry
    /// per window, carrying `suppressed`, the number it stands in for.
    pub fn event_throttled(
        &self,
        name: &'static str,
        level: Level,
        message: impl Into<String>,
        mut fields: Value,
    ) {
        let suppressed = {
            let mut map = self.throttled.lock().expect("host log throttle");
            let slot = map.entry(name).or_insert((Instant::now() - THROTTLE, 0));
            if slot.0.elapsed() < THROTTLE {
                slot.1 += 1;
                return;
            }
            let held = slot.1;
            *slot = (Instant::now(), 0);
            held
        };
        if suppressed > 0 {
            fields["suppressed"] = suppressed.into();
        }
        self.event(name, level, message, fields);
    }

    /// An app lifecycle entry, mirrored by `Platform::log_event` (D55's reason rides along).
    pub fn mirror_app(&self, app: &str, event: Event, level: Level, message: &str, fields: &Value) {
        let Some(name) = mirror_name(event) else {
            return;
        };
        let mut f = fields.clone();
        if app.is_empty() {
            return self.event(name, level, message, f);
        }
        f["app_id"] = app.into();
        self.event(name, level, format!("{app}: {message}"), f);
    }

    /// Wait (bounded) until what is queued is on disk; used before the process exits.
    pub fn flush(&self) {
        self.store.flush_blocking();
    }
}

/// One JSON object per line on stdout: `{"time","level","event","message","fields"}`.
fn mirror_stdout(micros: u64, level: Level, message: &str, fields: &Value) {
    let line = json!({
        "time": micros_to_rfc3339(micros),
        "level": level.as_str(),
        "event": fields["event"],
        "message": message,
        "fields": fields,
    });
    // `println!` would panic on a closed stdout; a missing reader must never take the host down.
    let _ = writeln!(io::stdout().lock(), "{line}");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The names are a published contract: D120 lists exactly these.
    #[test]
    fn host_event_names_are_unique_and_documented() {
        let decisions = include_str!("../docs/internals/contract-decisions.md");
        let mut seen = std::collections::HashSet::new();
        for name in EVENTS {
            assert!(seen.insert(name), "duplicate {name}");
            assert!(
                decisions.contains(&format!("`{name}`")),
                "{name} is not documented in D120"
            );
        }
    }

    #[test]
    fn every_mirrored_app_event_is_a_known_host_event() {
        for e in Event::ALL {
            if let Some(name) = mirror_name(e) {
                assert!(EVENTS.contains(&name), "{name} missing from EVENTS");
            }
        }
    }

    #[test]
    fn a_throttled_event_is_written_once_per_window_and_counts_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let log = HostLog::new(dir.path(), 1024 * 1024, 14).unwrap();
        for _ in 0..5 {
            log.event_throttled(LOGIN_FAILED, Level::Warn, "failed", json!({}));
        }
        log.event(STARTED, Level::Info, "started", json!({"version": "x"}));
        let (entries, _) = log.store().query_blocking(
            HOST_ID,
            &crate::logs::Query {
                since: None,
                until: None,
                level: None,
                source: None,
                limit: 50,
                before: None,
            },
        );
        let names: Vec<&str> = entries
            .iter()
            .filter_map(|e| e["fields"]["event"].as_str())
            .collect();
        assert_eq!(names, vec![STARTED, LOGIN_FAILED]);
        assert_eq!(
            log.throttled.lock().unwrap()[LOGIN_FAILED].1,
            4,
            "four repeats were held back"
        );
    }
}
