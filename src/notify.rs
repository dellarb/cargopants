//! Host notifications (D41): sealed host settings, event mapping,
//! and bounded, non-blocking delivery to webhook/ntfy, Telegram and SMTP.
//!
//! Producers (`Platform::log_event`, the host-floor edge) only ever
//! `try_send` into a bounded queue. A single consumer task filters by each
//! connector's own subscribed kinds (D57) and the per-app `PLATFORM_NOTIFY`
//! toggle, applies a
//! per-(channel, kind, app) cooldown, and delivers under a small semaphore
//! with bounded retries (D48), no persistent queue, and no
//! error path that logs through `log_event` (recursion, I16). Failures are
//! logged to stderr with sanitized reasons and, for app events, as a
//! `notification.delivery_failed` lifecycle entry.

use crate::{
    crypto::Crypto,
    db::{self, Db},
    error::ApiError,
    events::Event,
    logs::{Level, LogStore},
    platform::Platform,
};
use anyhow::Result;
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    net::IpAddr,
    sync::{
        Arc, RwLock as StdRwLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{Mutex, Semaphore, mpsc};

pub const QUEUE: usize = 256;
const CONCURRENCY: usize = 4;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(10);
const TEST_TIMEOUT: Duration = Duration::from_secs(15);
const COOLDOWN: Duration = Duration::from_secs(600);
/// D48: bounded retries for background delivery only — at most two extra
/// attempts, each still under `ATTEMPT_TIMEOUT` and the shared semaphore,
/// with short backoff between them. The operator test endpoint stays
/// single-attempt (D41). HTTP retries can duplicate webhook effects
/// if the receiver acted before returning an error.
const RETRY_BACKOFFS: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(4)];

/// The backoff chain a delivery uses. A value rather than the constant so the
/// integration tests can substitute a short chain through the same seam as
/// `Transport` without changing the production schedule: the retry *count*
/// (the cap `RETRY_BACKOFFS.len()` enforces) and the retryable classification
/// are what the tests prove, and they stay the same; only the real sleep is
/// shortened. Production always uses `RETRY_BACKOFFS`.
fn backoffs() -> &'static [Duration] {
    BACKOFFS.get_or_init(|| RETRY_BACKOFFS.to_vec()).as_slice()
}

/// Test seam: install a shorter backoff chain for this process (the
/// `set_transport` equivalent for the retry schedule). Ignored when called
/// after the first delivery has read the chain.
#[doc(hidden)]
pub fn test_set_retry_backoffs(chain: &[Duration]) -> bool {
    BACKOFFS.set(chain.to_vec()).is_ok()
}

static BACKOFFS: std::sync::OnceLock<Vec<Duration>> = std::sync::OnceLock::new();
const MAX_MESSAGE_CHARS: usize = 2000;
const MAX_WEBHOOK_BODY: usize = 16 * 1024;
const MAX_SMTP_DATA: usize = 32 * 1024;
const MAX_CONFIG_BYTES: usize = 64 * 1024;
pub const DEFAULT_TELEGRAM_API_BASE: &str = "https://api.telegram.org";
const AAD: &[u8] = b"host-notifications-v1";

// ------------------------------------------------------------------ kinds

/// The subscribable kinds (the contract's `events` enum, spec §6). The
/// first five are the original D41 problem kinds, in their original order,
/// so a stored selection keeps its meaning and order; the D56 granular
/// kinds follow and are opt-in (absent from a stored selection means off).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    ResourceBreach,
    ActivationFailed,
    Crash,
    RecoveryFailed,
    LowStorage,
    WorkerStarted,
    WorkerStopped,
    WorkerRestarted,
    ScheduledWake,
    ScheduledWakeLate,
    ScheduledWakeMissed,
    ScheduledWakeFailed,
    AppCreated,
    AppUpdated,
    AppDeployed,
    AppDeleted,
    KeyCreated,
    KeyRevoked,
    BackupFailed,
}

impl Category {
    pub const ALL: [Category; 19] = [
        Category::ResourceBreach,
        Category::ActivationFailed,
        Category::Crash,
        Category::RecoveryFailed,
        Category::LowStorage,
        Category::WorkerStarted,
        Category::WorkerStopped,
        Category::WorkerRestarted,
        Category::ScheduledWake,
        Category::ScheduledWakeLate,
        Category::ScheduledWakeMissed,
        Category::ScheduledWakeFailed,
        Category::AppCreated,
        Category::AppUpdated,
        Category::AppDeployed,
        Category::AppDeleted,
        Category::KeyCreated,
        Category::KeyRevoked,
        Category::BackupFailed,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Category::ResourceBreach => "resource_breach",
            Category::ActivationFailed => "activation_failed",
            Category::Crash => "crash",
            Category::RecoveryFailed => "recovery_failed",
            Category::LowStorage => "low_storage",
            Category::WorkerStarted => "worker_started",
            Category::WorkerStopped => "worker_stopped",
            Category::WorkerRestarted => "worker_restarted",
            Category::ScheduledWake => "scheduled_wake",
            Category::ScheduledWakeLate => "scheduled_wake_late",
            Category::ScheduledWakeMissed => "scheduled_wake_missed",
            Category::ScheduledWakeFailed => "scheduled_wake_failed",
            Category::AppCreated => "app_created",
            Category::AppUpdated => "app_updated",
            Category::AppDeployed => "app_deployed",
            Category::AppDeleted => "app_deleted",
            Category::KeyCreated => "key_created",
            Category::KeyRevoked => "key_revoked",
            Category::BackupFailed => "backup_failed",
        }
    }

    pub fn parse(s: &str) -> Option<Category> {
        Category::ALL.into_iter().find(|c| c.as_str() == s)
    }

    /// D73: the plain-language label shown in a Telegram title.
    pub fn label(self) -> &'static str {
        match self {
            Category::ResourceBreach => "Resource limit",
            Category::ActivationFailed => "Deployment failed",
            Category::Crash => "Crash",
            Category::RecoveryFailed => "Recovery failed",
            Category::LowStorage => "Low disk space",
            Category::WorkerStarted => "Worker started",
            Category::WorkerStopped => "Worker stopped",
            Category::WorkerRestarted => "Worker restarted",
            Category::ScheduledWake => "Scheduled wake",
            Category::ScheduledWakeLate => "Scheduled wake late",
            Category::ScheduledWakeMissed => "Scheduled wake missed",
            Category::ScheduledWakeFailed => "Scheduled wake failed",
            Category::AppCreated => "App created",
            Category::AppUpdated => "App updated",
            Category::AppDeployed => "App deployed",
            Category::AppDeleted => "App deleted",
            Category::KeyCreated => "Key created",
            Category::KeyRevoked => "Key revoked",
            Category::BackupFailed => "Backup failed",
        }
    }

    /// D73: the severity emoji prefixed to a Telegram title.
    pub fn emoji(self) -> &'static str {
        match self {
            Category::ResourceBreach
            | Category::ActivationFailed
            | Category::Crash
            | Category::LowStorage
            | Category::BackupFailed => "🔴",
            Category::RecoveryFailed => "🟣",
            Category::WorkerStarted | Category::AppDeployed => "🟢",
            Category::WorkerStopped => "⚪",
            Category::WorkerRestarted => "🔄",
            Category::ScheduledWake => "⏰",
            Category::ScheduledWakeLate
            | Category::ScheduledWakeMissed
            | Category::ScheduledWakeFailed => "🟠",
            Category::AppCreated => "✨",
            Category::AppUpdated => "✏️",
            Category::AppDeleted => "🗑️",
            Category::KeyCreated => "🔑",
            Category::KeyRevoked => "🔒",
        }
    }
}

/// D41/D56 mapping from the internal D34 events to a subscribable kind.
/// Anything not listed here is logged only and never delivered.
///
/// D56 precedence: a successful start whose D55 reason is `cron_wake` or
/// `cron_keep_awake` is a routine scheduled wake, not a plain
/// `worker_started` — one log entry yields at most one notification, so
/// selecting both never duplicates the same start. A scheduled wake says
/// only that the platform started (or kept) the worker for scheduled
/// jobs; it is not proof any PocketBase job ran (D36/D40).
pub fn category_of(event: Event, fields: &Value) -> Option<Category> {
    match event {
        Event::ResourceLimitExceeded | Event::StorageAllowanceExceeded => {
            Some(Category::ResourceBreach)
        }
        Event::ActivationFailed => Some(
            if fields.get("outcome").and_then(Value::as_str) == Some("revert_failed") {
                Category::RecoveryFailed
            } else {
                Category::ActivationFailed
            },
        ),
        Event::Crashed | Event::StartFailed => Some(Category::Crash),
        Event::StorageFloorCrossed => Some(Category::LowStorage),
        Event::WorkerStarted => {
            let reason = fields.get("reason").and_then(Value::as_str);
            Some(
                if matches!(reason, Some("cron_wake") | Some("cron_keep_awake")) {
                    Category::ScheduledWake
                } else {
                    Category::WorkerStarted
                },
            )
        }
        Event::WorkerStopped => Some(Category::WorkerStopped),
        Event::Restarted => Some(Category::WorkerRestarted),
        Event::Activated => Some(Category::AppDeployed),
        Event::CronWakeLate => Some(Category::ScheduledWakeLate),
        Event::CronWakeMissed => Some(Category::ScheduledWakeMissed),
        Event::CronWakeFailed => Some(Category::ScheduledWakeFailed),
        Event::BackupFailed => Some(Category::BackupFailed),
        _ => None,
    }
}

/// D56: the compact `fields` allowlist for one granular kind. Anything not
/// listed is dropped before a notification can leave the platform, so a
/// producer cannot leak a value, credential, record or log line by
/// putting it in `fields`. The five original D41 kinds keep their
/// existing platform-built fields unchanged.
fn allowlisted_fields(category: Category, event_type: &str, fields: &Value) -> Value {
    let keys: &[&str] = match category {
        Category::WorkerStarted | Category::ScheduledWake => &["version", "generation", "reason"],
        Category::WorkerStopped => &["reason", "generation", "uptime_seconds"],
        Category::WorkerRestarted | Category::AppDeployed => &["version", "attempt_id", "reason"],
        Category::ScheduledWakeLate | Category::ScheduledWakeMissed => &[
            "due_at",
            "ready_at",
            "lead_seconds",
            "outcome",
            "execution",
            "version",
        ],
        Category::ScheduledWakeFailed => &["due_at"],
        Category::AppCreated => &["mode", "imported"],
        Category::AppUpdated => &["change", "variables", "hostname"],
        Category::AppDeleted => &["mode", "keys_removed", "worker_stopped"],
        Category::BackupFailed => &["trigger", "outcome", "release"],
        Category::KeyCreated => &[
            "key_id",
            "key_name",
            "scope_type",
            "app_id",
            "expires_at",
            "permissions",
        ],
        Category::KeyRevoked => &[
            "key_id",
            "key_name",
            "scope_type",
            "app_id",
            "expires_at",
            "permissions",
            "revoked_at",
        ],
        _ => return fields.clone(),
    };
    let mut out = Map::new();
    out.insert("event".to_string(), Value::String(event_type.to_string()));
    if let Some(src) = fields.as_object() {
        for k in keys {
            if let Some(v) = src.get(*k) {
                out.insert((*k).to_string(), v.clone());
            }
        }
    }
    Value::Object(out)
}

// ------------------------------------------------------------------ config

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Preset {
    #[default]
    Custom,
    Ntfy,
}
impl Preset {
    pub fn as_str(self) -> &'static str {
        match self {
            Preset::Custom => "custom",
            Preset::Ntfy => "ntfy",
        }
    }
    pub fn parse(s: &str) -> Option<Preset> {
        match s {
            "custom" => Some(Preset::Custom),
            "ntfy" => Some(Preset::Ntfy),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TlsMode {
    #[default]
    StartTls,
    Tls,
    None,
}
impl TlsMode {
    pub fn as_str(self) -> &'static str {
        match self {
            TlsMode::StartTls => "starttls",
            TlsMode::Tls => "tls",
            TlsMode::None => "none",
        }
    }
    pub fn parse(s: &str) -> Option<TlsMode> {
        match s {
            "starttls" => Some(TlsMode::StartTls),
            "tls" => Some(TlsMode::Tls),
            "none" => Some(TlsMode::None),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WebhookCfg {
    pub url: String,
    #[serde(default)]
    pub preset: Preset,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body_template: String,
    /// D57: this connector's own selection. `None` keeps the legacy
    /// host-wide `events` as a compatibility fallback; `Some([])` is a
    /// deliberate "deliver nothing".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events: Option<Vec<Category>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TelegramCfg {
    #[serde(default)]
    pub bot_token: String,
    pub chat_id: String,
    #[serde(default)]
    pub api_base: String,
    /// D57: see `WebhookCfg::events`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events: Option<Vec<Category>>,
}

fn default_smtp_port() -> u16 {
    587
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmtpCfg {
    pub host: String,
    #[serde(default = "default_smtp_port")]
    pub port: u16,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    pub from: String,
    pub to: Vec<String>,
    #[serde(default)]
    pub tls: TlsMode,
    /// D57: see `WebhookCfg::events`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events: Option<Vec<Category>>,
}
impl Default for SmtpCfg {
    fn default() -> SmtpCfg {
        SmtpCfg {
            host: String::new(),
            port: default_smtp_port(),
            username: String::new(),
            password: String::new(),
            from: String::new(),
            to: Vec::new(),
            tls: TlsMode::default(),
            events: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct NotificationConfig {
    /// The legacy host-wide selection (D41/D56). D57 keeps it as the
    /// compatibility fallback for a connector that has no selection of its
    /// own, so an existing setup — and an existing API client that still
    /// PATCHes this field — keeps working unchanged.
    #[serde(default)]
    pub events: Vec<Category>,
    #[serde(default)]
    pub webhook: Option<WebhookCfg>,
    #[serde(default)]
    pub telegram: Option<TelegramCfg>,
    #[serde(default)]
    pub smtp: Option<SmtpCfg>,
}

impl NotificationConfig {
    /// D57: the selection one connector actually delivers on. Its own
    /// selection wins, including a deliberately empty one; with none it
    /// falls back to the legacy host-wide `events` (never to "everything").
    pub fn events_for(&self, channel: Channel) -> &[Category] {
        let own = match channel {
            Channel::Webhook => self.webhook.as_ref().and_then(|w| w.events.as_deref()),
            Channel::Telegram => self.telegram.as_ref().and_then(|t| t.events.as_deref()),
            Channel::Smtp => self.smtp.as_ref().and_then(|s| s.events.as_deref()),
        };
        own.unwrap_or(self.events.as_slice())
    }
}

/// Decrypt the stored settings (or defaults) for a DB connection.
pub fn load_config(
    c: &rusqlite::Connection,
    crypto: &Crypto,
) -> Result<NotificationConfig, String> {
    match db::notification_sealed(c).map_err(|e| e.to_string())? {
        None => Ok(NotificationConfig::default()),
        Some(sealed) => {
            let plain = crypto
                .open(&sealed, AAD)
                .map_err(|_| "stored notification settings could not be decrypted".to_string())?;
            serde_json::from_slice(&plain)
                .map_err(|_| "stored notification settings are invalid".to_string())
        }
    }
}

/// D57: one connector's selection as the read shape — a kind list when it
/// has its own, `null` when it falls back to the legacy host-wide one.
fn events_json(events: Option<&[Category]>) -> Value {
    match events {
        Some(list) => json!(list.iter().map(|c| c.as_str()).collect::<Vec<_>>()),
        None => Value::Null,
    }
}

/// The masked read shape (D41): credentials become `null` when set, so a
/// read body patched back unchanged keeps every stored credential.
pub fn masked_json(cfg: &NotificationConfig) -> Value {
    let webhook = cfg.webhook.as_ref().map(|w| {
        json!({
            "url": w.url,
            "preset": w.preset.as_str(),
            "headers": if w.headers.is_empty() { json!({}) } else { Value::Null },
            "body_template": w.body_template,
            // D57: null means "no selection of its own" (legacy fallback),
            // not an empty selection — patching the read body back is
            // lossless.
            "events": events_json(w.events.as_deref()),
        })
    });
    let telegram = cfg.telegram.as_ref().map(|t| {
        json!({
            "bot_token": Value::Null,
            "chat_id": t.chat_id,
            "api_base": t.api_base,
            "events": events_json(t.events.as_deref()),
        })
    });
    let smtp = cfg.smtp.as_ref().map(|s| {
        let mut m = json!({
            "host": s.host,
            "port": s.port,
            "username": s.username,
            "from": s.from,
            "to": s.to,
            "tls": s.tls.as_str(),
        });
        if !s.password.is_empty() {
            m["password"] = Value::Null;
        }
        m["events"] = events_json(s.events.as_deref());
        m
    });
    json!({
        "events": cfg.events.iter().map(|c| c.as_str()).collect::<Vec<_>>(),
        "webhook": webhook,
        "telegram": telegram,
        "smtp": smtp,
    })
}

// ------------------------------------------------------------------ errors

/// A delivery failure with a message safe to log and return: built only from
/// our own strings and numeric provider codes, never from transport error
/// text (which can embed request URLs — including the Telegram bot token).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeliveryError {
    Timeout,
    Connect,
    Tls,
    Http(u16),
    Rejected(String),
    /// The provider explicitly rejected the message *before* accepting it
    /// with a transient code (HTTP 429 or 5xx, Telegram error 429/5xx, or an
    /// SMTP 4xx reply). Safe to retry: nothing was accepted.
    TransientRejected(String),
    /// The message may already have been accepted (a connection dropped
    /// after the SMTP DATA terminator, or an attempt timed out mid-flight).
    /// Never retried: a retry could deliver a duplicate.
    Ambiguous,
    NotConfigured,
}
impl DeliveryError {
    fn rejected(msg: &str) -> DeliveryError {
        DeliveryError::Rejected(truncate(msg, 120))
    }
    fn transient(msg: &str) -> DeliveryError {
        DeliveryError::TransientRejected(truncate(msg, 120))
    }
    /// D48 retries failed connections and transient replies (HTTP 429/5xx,
    /// even if a webhook processed the message before returning an error,
    /// Telegram error 429/5xx, SMTP 4xx before acceptance). Timeouts and
    /// `Ambiguous` are excluded (acceptance is uncertain), as are permanent
    /// rejections (other HTTP codes, SMTP 5xx, TLS trust, bad config).
    fn retryable(&self) -> bool {
        match self {
            DeliveryError::Connect | DeliveryError::TransientRejected(_) => true,
            DeliveryError::Http(code) => *code == 429 || (500..=599).contains(code),
            _ => false,
        }
    }
    /// An SMTP negative reply (D48): 4xx is transient (not accepted,
    /// retryable), anything else is a permanent rejection.
    fn smtp_reply(code: u16) -> DeliveryError {
        if (400..=499).contains(&code) {
            DeliveryError::transient(&format!("server replied {code}"))
        } else {
            DeliveryError::rejected(&format!("server replied {code}"))
        }
    }
}
impl std::fmt::Display for DeliveryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DeliveryError::Timeout => write!(f, "timed out"),
            DeliveryError::Connect => write!(f, "connection failed"),
            DeliveryError::Tls => write!(f, "tls handshake failed"),
            DeliveryError::Http(code) => write!(f, "provider replied http {code}"),
            DeliveryError::Rejected(msg) => write!(f, "provider rejected: {msg}"),
            DeliveryError::TransientRejected(msg) => {
                write!(f, "provider temporarily rejected: {msg}")
            }
            DeliveryError::Ambiguous => {
                write!(f, "delivery outcome uncertain (not retried)")
            }
            DeliveryError::NotConfigured => write!(f, "channel not configured"),
        }
    }
}
impl std::error::Error for DeliveryError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Channel {
    Webhook,
    Telegram,
    Smtp,
}
impl Channel {
    pub const ALL: [Channel; 3] = [Channel::Webhook, Channel::Telegram, Channel::Smtp];
    pub fn as_str(self) -> &'static str {
        match self {
            Channel::Webhook => "webhook",
            Channel::Telegram => "telegram",
            Channel::Smtp => "smtp",
        }
    }
    pub fn parse(s: &str) -> Option<Channel> {
        Channel::ALL.into_iter().find(|c| c.as_str() == s)
    }
}

/// D48: the domain part of an SMTP sender address, used only as the
/// `Message-ID` right hand side. Never a destination; an absent or unusable
/// sender falls back to the reserved `.invalid` domain.
fn sender_domain_of(cfg: &SmtpCfg) -> Option<String> {
    cfg.from
        .rsplit_once('@')
        .map(|(_, d)| d.to_ascii_lowercase())
        .filter(|d| !d.is_empty() && d.len() <= 253 && !d.contains(['\r', '\n', '<', '>']))
}

fn configured_channels(cfg: &NotificationConfig) -> Vec<Channel> {
    let mut out = Vec::new();
    if cfg.webhook.is_some() {
        out.push(Channel::Webhook);
    }
    if cfg.telegram.is_some() {
        out.push(Channel::Telegram);
    }
    if cfg.smtp.is_some() {
        out.push(Channel::Smtp);
    }
    out
}

// ------------------------------------------------------------------ message

#[derive(Clone, Debug)]
pub struct Notification {
    /// The stable machine-readable event type: a D34 name (`app.crashed`)
    /// for lifecycle-derived notifications, or a D56 action type
    /// (`app.created`, `key.revoked`, …) for platform mutations that have
    /// no lifecycle log entry.
    pub event: String,
    pub category: Category,
    pub app: Option<String>,
    pub message: String,
    pub fields: Value,
    pub at: String,
    /// D48: a random per-delivery id, stable across retries of this delivery
    /// (so a retried SMTP message keeps the same `Message-ID`).
    pub id: u64,
    /// D56: the per-app `PLATFORM_NOTIFY` decision captured when the
    /// notification was produced. `Some` is set only where the app row is
    /// about to disappear (`app_deleted`), so the consumer must not
    /// re-derive the toggle from a row that no longer exists; `None`
    /// keeps the existing delivery-time lookup.
    pub captured_notify: Option<bool>,
}

impl Notification {
    fn build(
        event_type: &str,
        category: Category,
        app: Option<String>,
        message: &str,
        fields: Value,
        captured_notify: Option<bool>,
    ) -> Notification {
        Notification {
            event: event_type.to_string(),
            category,
            app,
            message: truncate(message, MAX_MESSAGE_CHARS),
            fields: allowlisted_fields(category, event_type, &fields),
            at: db::now_string(),
            id: delivery_id(),
            captured_notify,
        }
    }

    /// From a lifecycle event for one app (the `log_event` hook).
    pub fn from_event(
        app: &str,
        event: Event,
        message: &str,
        fields: &Value,
    ) -> Option<Notification> {
        let category = category_of(event, fields)?;
        Some(Notification::build(
            event.as_str(),
            category,
            Some(app.to_string()),
            message,
            fields.clone(),
            None,
        ))
    }

    /// A host-level event (no app; the per-app toggle does not apply).
    pub fn host(event: Event, message: &str, fields: Value) -> Option<Notification> {
        let category = category_of(event, &fields)?;
        Some(Notification::build(
            event.as_str(),
            category,
            None,
            message,
            fields,
            None,
        ))
    }

    /// A successful platform mutation with no lifecycle log entry of its
    /// own (D56: app created/updated/deleted, key created/revoked). The
    /// caller invokes this only after the mutation committed; `fields`
    /// is filtered to the category allowlist in `build`, so no key
    /// value, auth material, variable value or record can ride along.
    /// `captured_notify` carries a pre-captured per-app toggle decision
    /// for `app_deleted` (the row is gone by delivery time).
    #[allow(clippy::too_many_arguments)]
    pub fn synthetic(
        event_type: &'static str,
        category: Category,
        app: Option<String>,
        message: &str,
        fields: Value,
        captured_notify: Option<bool>,
    ) -> Notification {
        Notification::build(event_type, category, app, message, fields, captured_notify)
    }

    /// The synthetic message behind the test endpoint (never a real event).
    pub fn test_message() -> Notification {
        Notification {
            event: Event::WorkerStarted.as_str().to_string(),
            category: Category::Crash,
            app: None,
            message: "test notification sent from notification settings".to_string(),
            fields: json!({"event": Event::WorkerStarted.as_str(), "test": true}),
            at: db::now_string(),
            id: delivery_id(),
            captured_notify: None,
        }
    }

    /// D56: the cooldown discriminator beyond (channel, kind, app). Key
    /// events for different keys of one app are unrelated activity and
    /// must not collapse into one another; everything else keeps the
    /// existing per-(channel, kind, app) dedup.
    fn cooldown_extra(&self) -> String {
        if matches!(self.category, Category::KeyCreated | Category::KeyRevoked) {
            self.fields
                .get("key_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        } else {
            String::new()
        }
    }

    pub fn title(&self) -> String {
        format!(
            "notification: {} ({})",
            self.category.as_str(),
            self.app.as_deref().unwrap_or("host")
        )
    }

    /// Plain-text body shared by ntfy and SMTP, and Telegram's plain
    /// fallback (D73).
    pub fn body_text(&self) -> String {
        let mut s = format!(
            "{}\nevent: {}\ncategory: {}\napp: {}\ntime: {}\n\n{}",
            self.title(),
            self.event.as_str(),
            self.category.as_str(),
            self.app.as_deref().unwrap_or("host"),
            self.at,
            self.message,
        );
        if let Some(extra) = self.fields.as_object().filter(|o| o.len() > 1) {
            let rest: Map<String, Value> = extra
                .iter()
                .filter(|(k, _)| *k != "event")
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            if !rest.is_empty() {
                let text = truncate(&Value::Object(rest).to_string(), 1000);
                s.push_str(&format!("\nfields: {text}"));
            }
        }
        s
    }

    /// D73: the Telegram rendering (HTML `parse_mode`): a bold title, the
    /// producer's sentence, one plain detail line built from the same
    /// allowlisted fields, and the machine event name as a footer. No
    /// JSON reaches the chat; every interpolated value is HTML-escaped.
    /// The result never exceeds Telegram's 4096-character limit: only
    /// the message sentence shrinks.
    pub fn telegram_text(&self) -> String {
        let is_test = self.fields.get("test").and_then(Value::as_bool) == Some(true);
        let (title, mut message, detail, footer) = if is_test {
            (
                "🧪 Test notification — host".to_string(),
                "Sent from notification settings to check this Telegram connector.".to_string(),
                "test · nothing was changed".to_string(),
                "test".to_string(),
            )
        } else {
            let (emoji, label) = match self.category {
                Category::ResourceBreach if self.event.contains("storage") => {
                    ("🟠", "Storage allowance")
                }
                c => (c.emoji(), c.label()),
            };
            let detail = self
                .fields
                .as_object()
                .map(|o| {
                    o.iter()
                        .filter(|(k, _)| k.as_str() != "event")
                        .filter_map(|(k, v)| field_text(k, v))
                        .collect::<Vec<_>>()
                        .join(" · ")
                })
                .unwrap_or_default();
            (
                format!(
                    "{emoji} {label} — {}",
                    self.app.as_deref().unwrap_or("host")
                ),
                self.message.clone(),
                detail,
                self.event.clone(),
            )
        };
        loop {
            let mut s = format!("<b>{}</b>\n{}", html_escape(&title), html_escape(&message));
            if !detail.is_empty() {
                s.push_str(&format!("\n{}", html_escape(&detail)));
            }
            s.push_str(&format!("\n<code>{}</code>", html_escape(&footer)));
            let excess = s.chars().count().saturating_sub(4096);
            if excess == 0 {
                return s;
            }
            let keep = message.chars().count().saturating_sub(excess + 3);
            message = truncate(&message, keep);
            if keep == 0 {
                // Detail values are each capped in `field_text`, so this
                // is unreachable in practice; never loop forever.
                return s.chars().take(4096).collect();
            }
        }
    }
}

/// D73: escape a value interpolated into a Telegram HTML message.
fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn human_bytes(n: u64) -> String {
    if n >= 1 << 30 {
        format!("{:.1} GB", n as f64 / 1073741824.0)
    } else if n >= 1 << 20 {
        format!("{:.1} MB", n as f64 / 1048576.0)
    } else if n >= 1 << 10 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else {
        format!("{n} B")
    }
}

/// D73: one allowlisted field as a `label value` detail fragment, or
/// `None` when the field says nothing (an absent optional value).
fn field_text(key: &str, value: &Value) -> Option<String> {
    let label = match key {
        "key_name" => "name".to_string(),
        "scope_type" => "scope".to_string(),
        "rss_bytes" => "rss".to_string(),
        "limit_bytes" => "limit".to_string(),
        "total_bytes" => "total".to_string(),
        "allowance_bytes" => "allowance".to_string(),
        "free_bytes" => "free".to_string(),
        "floor_bytes" => "floor".to_string(),
        "uptime_seconds" => "uptime".to_string(),
        "lead_seconds" => "lead".to_string(),
        "due_at" => "due".to_string(),
        "ready_at" => "ready".to_string(),
        "expires_at" => "expires".to_string(),
        "revoked_at" => "revoked".to_string(),
        other => other.replace('_', " "),
    };
    let text = match value {
        Value::Null => match key {
            "expires_at" => return Some("no expiry".to_string()),
            "ready_at" => "never".to_string(),
            _ => return None,
        },
        Value::Bool(b) => {
            return Some(if *b {
                label.clone()
            } else {
                format!("not {label}")
            });
        }
        Value::Number(n) => {
            if key.ends_with("_bytes") {
                n.as_u64().map(human_bytes).unwrap_or_else(|| n.to_string())
            } else if key.ends_with("_seconds") {
                format!("{n} s")
            } else {
                n.to_string()
            }
        }
        Value::String(s) => {
            if matches!(key, "due_at" | "ready_at" | "expires_at" | "revoked_at")
                && s.is_ascii()
                && s.len() >= 16
                && s.as_bytes().get(10) == Some(&b'T')
            {
                format!("{} {} UTC", &s[..10], &s[11..16])
            } else if matches!(
                key,
                "reason"
                    | "change"
                    | "outcome"
                    | "mode"
                    | "scope_type"
                    | "resource"
                    | "enforcement"
                    | "execution"
            ) {
                s.replace('_', " ")
            } else {
                s.clone()
            }
        }
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", "),
        Value::Object(o) => {
            let granted = o
                .iter()
                .filter(|(_, v)| *v == &Value::Bool(true))
                .map(|(k, _)| k.replace('_', " "))
                .collect::<Vec<_>>()
                .join(", ");
            if granted.is_empty() {
                "none".to_string()
            } else {
                granted
            }
        }
    };
    if text.is_empty() {
        return None;
    }
    let text = truncate(&text, 160);
    Some(truncate(&format!("{label} {text}"), 180))
}

/// D48: a fresh random per-delivery id (OS CSPRNG, `getrandom` as elsewhere);
/// a test-only fallback keeps this infallible without weakening anything.
fn delivery_id() -> u64 {
    let mut buf = [0u8; 8];
    if getrandom::fill(&mut buf).is_ok() {
        return u64::from_le_bytes(buf);
    }
    static FALLBACK: AtomicU64 = AtomicU64::new(1);
    FALLBACK.fetch_add(1, Ordering::Relaxed)
}

fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let keep = max_chars.saturating_sub(3);
    let mut out: String = s.chars().take(keep).collect();
    out.push_str("...");
    out
}

/// Escape a string for substitution inside a JSON string literal in an
/// operator template (the surrounding quotes are the template author's).
fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// Substitute the documented placeholders with JSON-escaped values.
/// Unknown placeholders are left untouched. No template engine, no shell.
fn render_template(tpl: &str, n: &Notification) -> String {
    let subs: [(&str, &str); 6] = [
        ("{{event}}", n.event.as_str()),
        ("{{type}}", n.category.as_str()),
        ("{{category}}", n.category.as_str()),
        ("{{app}}", n.app.as_deref().unwrap_or("host")),
        ("{{message}}", &n.message),
        ("{{time}}", &n.at),
    ];
    let mut out = tpl.to_string();
    for (key, val) in subs {
        out = out.replace(key, &json_escape(val));
    }
    out
}

// ------------------------------------------------------------------ merge + validate (D41)

fn bad(msg: &str) -> ApiError {
    ApiError::bad_request(msg.to_string())
}
fn invalid(field: &str, msg: &str) -> ApiError {
    ApiError::validation(msg.to_string()).details(json!({"field": field}))
}
fn cred_invalid(field: &str) -> ApiError {
    invalid(
        field,
        "credential must not be empty; omit it to keep the stored value, or send the channel as null to remove it",
    )
}

/// D57: parse one connector's `events` value. An array is that connector's
/// own selection, canonicalised to the D41/D56 kind order, and `[]` is a
/// deliberate "deliver nothing" (never "inherit everything"); `null`
/// removes the selection so the connector inherits the legacy host-wide
/// one again.
fn merge_events(v: &Value, field: &str) -> Result<Option<Vec<Category>>, ApiError> {
    match v {
        Value::Null => Ok(None),
        Value::Array(items) => {
            if items.len() > Category::ALL.len() {
                return Err(invalid(field, "too many event kinds"));
            }
            let mut wanted: Vec<Category> = Vec::new();
            for item in items {
                let s = item
                    .as_str()
                    .ok_or_else(|| bad(&format!("{field} entries must be strings")))?;
                let cat = Category::parse(s).ok_or_else(|| invalid(field, "unknown event kind"))?;
                if !wanted.contains(&cat) {
                    wanted.push(cat);
                }
            }
            Ok(Some(
                Category::ALL
                    .into_iter()
                    .filter(|c| wanted.contains(c))
                    .collect(),
            ))
        }
        _ => Err(bad(&format!("{field} must be an array"))),
    }
}

fn check_known(obj: &Map<String, Value>, allowed: &[&str], what: &str) -> Result<(), ApiError> {
    if let Some(k) = obj.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(bad(&format!("unknown field {k:?} in {what}")));
    }
    Ok(())
}

/// A required string field: absent is the caller's concern, null is a
/// validation error, a non-string is a bad request.
fn req_string(v: &Value, field: &str) -> Result<String, ApiError> {
    match v {
        Value::String(s) => Ok(s.clone()),
        Value::Null => Err(invalid(field, "must not be null")),
        _ => Err(bad(&format!("{field} must be a string"))),
    }
}

fn opt_string(v: &Value, field: &str) -> Result<String, ApiError> {
    match v {
        Value::String(s) => Ok(s.clone()),
        Value::Null => Ok(String::new()),
        _ => Err(bad(&format!("{field} must be a string"))),
    }
}

/// Merge a PATCH body into the stored settings (D41 semantics). Shape
/// errors are 400; semantic validation of the merged result is `validate`.
pub fn merge(cur: &mut NotificationConfig, patch: &Value) -> Result<(), ApiError> {
    let obj = patch
        .as_object()
        .ok_or_else(|| bad("notification settings must be an object"))?;
    check_known(
        obj,
        &["events", "webhook", "telegram", "smtp"],
        "notification settings",
    )?;
    if let Some(v) = obj.get("events") {
        match v {
            Value::Null => cur.events.clear(),
            Value::Array(items) => {
                let mut wanted: Vec<Category> = Vec::new();
                for item in items {
                    let s = item
                        .as_str()
                        .ok_or_else(|| bad("events entries must be strings"))?;
                    let cat = Category::parse(s)
                        .ok_or_else(|| invalid("events", "unknown event kind"))?;
                    if !wanted.contains(&cat) {
                        wanted.push(cat);
                    }
                }
                cur.events = Category::ALL
                    .into_iter()
                    .filter(|c| wanted.contains(c))
                    .collect();
            }
            _ => return Err(bad("events must be an array")),
        }
    }
    if let Some(v) = obj.get("webhook") {
        match v {
            Value::Null => cur.webhook = None,
            Value::Object(m) => {
                check_known(
                    m,
                    &["url", "headers", "body_template", "preset", "events"],
                    "webhook",
                )?;
                let mut w = cur.webhook.clone().unwrap_or_default();
                if let Some(v) = m.get("events") {
                    w.events = merge_events(v, "webhook.events")?;
                }
                if let Some(v) = m.get("url") {
                    w.url = req_string(v, "webhook.url")?;
                }
                if let Some(v) = m.get("headers") {
                    match v {
                        Value::Null => {}
                        Value::Object(h) => {
                            let mut map = BTreeMap::new();
                            for (name, val) in h {
                                let val = val
                                    .as_str()
                                    .ok_or_else(|| bad("webhook header values must be strings"))?;
                                map.insert(name.clone(), val.to_string());
                            }
                            w.headers = map;
                        }
                        _ => return Err(bad("webhook.headers must be an object")),
                    }
                }
                if let Some(v) = m.get("body_template") {
                    w.body_template = opt_string(v, "webhook.body_template")?;
                }
                if let Some(v) = m.get("preset") {
                    w.preset = match v {
                        Value::Null => Preset::Custom,
                        Value::String(s) => Preset::parse(s)
                            .ok_or_else(|| invalid("webhook.preset", "unknown preset"))?,
                        _ => return Err(bad("webhook.preset must be a string")),
                    };
                }
                cur.webhook = Some(w);
            }
            _ => return Err(bad("webhook must be an object or null")),
        }
    }
    if let Some(v) = obj.get("telegram") {
        match v {
            Value::Null => cur.telegram = None,
            Value::Object(m) => {
                check_known(
                    m,
                    &["bot_token", "chat_id", "api_base", "events"],
                    "telegram",
                )?;
                let mut t = cur.telegram.clone().unwrap_or_default();
                if let Some(v) = m.get("events") {
                    t.events = merge_events(v, "telegram.events")?;
                }
                if let Some(v) = m.get("bot_token") {
                    match v {
                        Value::Null => {}
                        Value::String(s) => {
                            if s.is_empty() {
                                return Err(cred_invalid("telegram.bot_token"));
                            }
                            t.bot_token = s.clone();
                        }
                        _ => return Err(bad("telegram.bot_token must be a string")),
                    }
                }
                if let Some(v) = m.get("chat_id") {
                    t.chat_id = req_string(v, "telegram.chat_id")?;
                }
                if let Some(v) = m.get("api_base") {
                    t.api_base = opt_string(v, "telegram.api_base")?;
                }
                cur.telegram = Some(t);
            }
            _ => return Err(bad("telegram must be an object or null")),
        }
    }
    if let Some(v) = obj.get("smtp") {
        match v {
            Value::Null => cur.smtp = None,
            Value::Object(m) => {
                check_known(
                    m,
                    &[
                        "host", "port", "username", "password", "from", "to", "tls", "events",
                    ],
                    "smtp",
                )?;
                let mut s = cur.smtp.clone().unwrap_or_default();
                if let Some(v) = m.get("events") {
                    s.events = merge_events(v, "smtp.events")?;
                }
                if let Some(v) = m.get("host") {
                    s.host = req_string(v, "smtp.host")?;
                }
                if let Some(v) = m.get("port") {
                    s.port = match v {
                        Value::Null => default_smtp_port(),
                        _ => {
                            let n = v
                                .as_u64()
                                .ok_or_else(|| bad("smtp.port must be an integer"))?;
                            if !(1..=65535).contains(&n) {
                                return Err(invalid("smtp.port", "must be between 1 and 65535"));
                            }
                            n as u16
                        }
                    };
                }
                if let Some(v) = m.get("username") {
                    s.username = opt_string(v, "smtp.username")?;
                }
                if let Some(v) = m.get("password") {
                    match v {
                        Value::Null => {}
                        Value::String(p) => {
                            if p.is_empty() {
                                return Err(cred_invalid("smtp.password"));
                            }
                            s.password = p.clone();
                        }
                        _ => return Err(bad("smtp.password must be a string")),
                    }
                }
                if let Some(v) = m.get("from") {
                    s.from = req_string(v, "smtp.from")?;
                }
                if let Some(v) = m.get("to") {
                    match v {
                        Value::Null => return Err(invalid("smtp.to", "must not be null")),
                        Value::Array(items) => {
                            let mut to = Vec::new();
                            for item in items {
                                let a = item
                                    .as_str()
                                    .ok_or_else(|| bad("smtp.to entries must be strings"))?;
                                to.push(a.to_string());
                            }
                            s.to = to;
                        }
                        _ => return Err(bad("smtp.to must be an array")),
                    }
                }
                if let Some(v) = m.get("tls") {
                    s.tls = match v {
                        Value::Null => TlsMode::StartTls,
                        Value::String(t) => TlsMode::parse(t)
                            .ok_or_else(|| invalid("smtp.tls", "unknown tls mode"))?,
                        _ => return Err(bad("smtp.tls must be a string")),
                    };
                }
                cur.smtp = Some(s);
            }
            _ => return Err(bad("smtp must be an object or null")),
        }
    }
    Ok(())
}

fn valid_host(host: &str) -> bool {
    if host.parse::<IpAddr>().is_ok() {
        return true;
    }
    !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

fn valid_addr(a: &str) -> bool {
    if a.len() > 254
        || a.bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return false;
    }
    match a.split_once('@') {
        Some((local, domain)) => {
            !local.is_empty()
                && local.len() <= 64
                && !a[local.len() + 1..].contains('@')
                && valid_host(domain)
        }
        None => false,
    }
}

fn is_loopback_host(host: &str) -> bool {
    host == "localhost" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Validate a delivery URL and return it parsed: http(s) only, host
/// present, no userinfo/fragment, http only to loopback (D41).
fn validate_url(raw: &str, field: &str) -> Result<reqwest::Url, ApiError> {
    if raw.len() > 2048 {
        return Err(invalid(field, "url is too long"));
    }
    let url = reqwest::Url::parse(raw).map_err(|_| invalid(field, "not a valid url"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(invalid(field, "url scheme must be http or https"));
    }
    let host = url
        .host_str()
        .ok_or_else(|| invalid(field, "url must have a host"))?;
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        return Err(invalid(
            field,
            "url must not contain credentials or a fragment",
        ));
    }
    if url.scheme() == "http" && !is_loopback_host(host) {
        return Err(invalid(
            field,
            "http targets are only allowed for loopback hosts",
        ));
    }
    Ok(url)
}

fn valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

/// Validate (and normalize) the merged settings as one unit (D41).
pub fn validate(cfg: &mut NotificationConfig) -> Result<(), ApiError> {
    if let Some(w) = &cfg.webhook {
        let url = validate_url(&w.url, "webhook.url")?;
        if w.headers.len() > 32 {
            return Err(invalid("webhook.headers", "at most 32 headers"));
        }
        let mut total = 0usize;
        for (name, val) in &w.headers {
            if !valid_header_name(name) {
                return Err(invalid("webhook.headers", "invalid header name"));
            }
            if val.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) || val.len() > 2048 {
                return Err(invalid("webhook.headers", "invalid header value"));
            }
            total += name.len() + val.len();
        }
        if total > 8192 {
            return Err(invalid("webhook.headers", "headers are too large"));
        }
        if w.body_template.len() > 8192 {
            return Err(invalid(
                "webhook.body_template",
                "body template is too large",
            ));
        }
        if w.preset == Preset::Ntfy {
            if !w.body_template.is_empty() {
                return Err(invalid(
                    "webhook.body_template",
                    "must be empty for the ntfy preset",
                ));
            }
            if ntfy_topic(&url).is_none() {
                return Err(invalid(
                    "webhook.url",
                    "ntfy url must end with a topic path segment",
                ));
            }
        }
    }
    if let Some(t) = &mut cfg.telegram {
        let token_ok = t.bot_token.split_once(':').is_some_and(|(id, rest)| {
            !id.is_empty()
                && id.bytes().all(|b| b.is_ascii_digit())
                && rest.len() >= 20
                && rest
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        });
        if !token_ok {
            return Err(invalid("telegram.bot_token", "not a bot token shape"));
        }
        let chat_ok = !t.chat_id.is_empty()
            && t.chat_id.len() <= 64
            && t.chat_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'@'));
        if !chat_ok {
            return Err(invalid("telegram.chat_id", "invalid chat id"));
        }
        if t.api_base.is_empty() {
            t.api_base = DEFAULT_TELEGRAM_API_BASE.to_string();
        }
        let base = validate_url(&t.api_base, "telegram.api_base")?;
        if base.query().is_some() {
            return Err(invalid("telegram.api_base", "must not contain a query"));
        }
        while t.api_base.ends_with('/') {
            t.api_base.pop();
        }
    }
    if let Some(s) = &cfg.smtp {
        if !valid_host(&s.host) {
            return Err(invalid("smtp.host", "invalid host"));
        }
        if !(1..=65535).contains(&s.port) {
            return Err(invalid("smtp.port", "must be between 1 and 65535"));
        }
        if !valid_addr(&s.from) {
            return Err(invalid("smtp.from", "invalid sender address"));
        }
        if s.to.is_empty() || s.to.len() > 10 || !s.to.iter().all(|a| valid_addr(a)) {
            return Err(invalid(
                "smtp.to",
                "recipients must be 1 to 10 valid addresses",
            ));
        }
        if s.username.bytes().any(|b| b.is_ascii_control()) || s.username.len() > 254 {
            return Err(invalid("smtp.username", "invalid username"));
        }
        if s.password.bytes().any(|b| b.is_ascii_control()) || s.password.len() > 512 {
            return Err(invalid("smtp.password", "invalid password"));
        }
    }
    Ok(())
}

fn ntfy_topic(url: &reqwest::Url) -> Option<String> {
    url.path_segments()?
        .filter_map(|seg| {
            let seg = seg.trim_end_matches('/');
            (!seg.is_empty()).then(|| seg.to_string())
        })
        .next_back()
}

// ------------------------------------------------------------------ transport

/// The delivery seam (mirrors `Provision`): the real transport in
/// production, recording fakes in tests. Built-in providers only —
/// this is not a plugin framework (spec §6).
pub trait Transport: Send + Sync {
    fn send_webhook<'a>(
        &'a self,
        cfg: &'a WebhookCfg,
        msg: &'a Notification,
    ) -> BoxFuture<'a, Result<(), DeliveryError>>;
    fn send_telegram<'a>(
        &'a self,
        cfg: &'a TelegramCfg,
        msg: &'a Notification,
    ) -> BoxFuture<'a, Result<(), DeliveryError>>;
    fn send_smtp<'a>(
        &'a self,
        cfg: &'a SmtpCfg,
        msg: &'a Notification,
    ) -> BoxFuture<'a, Result<(), DeliveryError>>;
}

fn send_on<'a>(
    t: &'a dyn Transport,
    cfg: &'a NotificationConfig,
    channel: Channel,
    msg: &'a Notification,
) -> BoxFuture<'a, Result<(), DeliveryError>> {
    match channel {
        Channel::Webhook => match &cfg.webhook {
            Some(w) => t.send_webhook(w, msg),
            None => Box::pin(async { Err(DeliveryError::NotConfigured) }),
        },
        Channel::Telegram => match &cfg.telegram {
            Some(tg) => t.send_telegram(tg, msg),
            None => Box::pin(async { Err(DeliveryError::NotConfigured) }),
        },
        Channel::Smtp => match &cfg.smtp {
            Some(s) => t.send_smtp(s, msg),
            None => Box::pin(async { Err(DeliveryError::NotConfigured) }),
        },
    }
}

fn http_err(e: &reqwest::Error) -> DeliveryError {
    if e.is_timeout() {
        DeliveryError::Timeout
    } else if e.is_connect() {
        DeliveryError::Connect
    } else {
        DeliveryError::Rejected("http request failed".to_string())
    }
}

pub struct RealTransport {
    http: reqwest::Client,
    /// Test CAs; production trusts the system store (D125).
    extra_roots: Vec<lettre::transport::smtp::client::Certificate>,
}

impl RealTransport {
    pub fn new() -> Result<RealTransport> {
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(ATTEMPT_TIMEOUT)
            .pool_max_idle_per_host(0)
            .retry(reqwest::retry::never())
            .build()?;
        Ok(RealTransport {
            http,
            extra_roots: Vec::new(),
        })
    }

    #[cfg(test)]
    fn with_extra_roots(
        mut self,
        roots: Vec<lettre::transport::smtp::client::Certificate>,
    ) -> RealTransport {
        self.extra_roots = roots;
        self
    }

    async fn post_json(
        &self,
        url: &str,
        payload: &Value,
    ) -> Result<reqwest::Response, DeliveryError> {
        self.http
            .post(url)
            .json(payload)
            .send()
            .await
            .map_err(|e| http_err(&e))
    }
}

impl Transport for RealTransport {
    fn send_webhook<'a>(
        &'a self,
        cfg: &'a WebhookCfg,
        msg: &'a Notification,
    ) -> BoxFuture<'a, Result<(), DeliveryError>> {
        Box::pin(async move {
            let (url, body, content_type) = if cfg.preset == Preset::Ntfy {
                let u = reqwest::Url::parse(&cfg.url)
                    .map_err(|_| DeliveryError::rejected("invalid url"))?;
                let topic =
                    ntfy_topic(&u).ok_or_else(|| DeliveryError::rejected("ntfy topic missing"))?;
                let payload = json!({
                    "topic": topic,
                    "title": msg.title(),
                    "message": msg.body_text(),
                    "priority": 3,
                });
                (
                    u.origin().ascii_serialization(),
                    payload.to_string(),
                    "application/json",
                )
            } else if cfg.body_template.trim().is_empty() {
                let payload = json!({
                    "event": msg.event.as_str(),
                    "type": msg.category.as_str(),
                    "category": msg.category.as_str(),
                    "app": msg.app,
                    "message": msg.message,
                    "time": msg.at,
                    "fields": msg.fields,
                });
                (cfg.url.clone(), payload.to_string(), "application/json")
            } else {
                let body = render_template(&cfg.body_template, msg);
                let ct = if serde_json::from_str::<Value>(&body).is_ok() {
                    "application/json"
                } else {
                    "text/plain; charset=utf-8"
                };
                (cfg.url.clone(), body, ct)
            };
            if body.len() > MAX_WEBHOOK_BODY {
                return Err(DeliveryError::rejected("payload too large"));
            }
            let mut req = self
                .http
                .post(&url)
                .header(reqwest::header::CONTENT_TYPE, content_type)
                .body(body);
            for (name, value) in &cfg.headers {
                let name = reqwest::header::HeaderName::from_bytes(name.as_bytes())
                    .map_err(|_| DeliveryError::rejected("invalid header name"))?;
                let value = reqwest::header::HeaderValue::from_str(value)
                    .map_err(|_| DeliveryError::rejected("invalid header value"))?;
                req = req.header(name, value);
            }
            let resp = req.send().await.map_err(|e| http_err(&e))?;
            let status = resp.status();
            if status.is_success() {
                Ok(())
            } else {
                Err(DeliveryError::Http(status.as_u16()))
            }
        })
    }

    fn send_telegram<'a>(
        &'a self,
        cfg: &'a TelegramCfg,
        msg: &'a Notification,
    ) -> BoxFuture<'a, Result<(), DeliveryError>> {
        Box::pin(async move {
            if cfg.bot_token.is_empty() {
                return Err(DeliveryError::NotConfigured);
            }
            let base = if cfg.api_base.is_empty() {
                DEFAULT_TELEGRAM_API_BASE
            } else {
                cfg.api_base.as_str()
            };
            let url = format!(
                "{}/bot{}/sendMessage",
                base.trim_end_matches('/'),
                cfg.bot_token
            );
            let payload = json!({
                "chat_id": cfg.chat_id,
                "text": msg.telegram_text(),
                "parse_mode": "HTML",
                "disable_web_page_preview": true,
            });
            let resp = self.post_json(&url, &payload).await?;
            let status = resp.status();
            let body: Value = resp.json().await.unwrap_or(Value::Null);
            if !status.is_success() || body.get("ok").and_then(Value::as_bool) != Some(true) {
                let code = body
                    .get("error_code")
                    .and_then(Value::as_i64)
                    .unwrap_or(status.as_u16() as i64);
                // D48: the Bot API rate limit (429) and provider-side 5xx
                // are transient — the message was not sent.
                if code == 400 {
                    // D73: Telegram rejected the formatted message, so
                    // nothing was delivered; resend once as plain text.
                    let plain = json!({
                        "chat_id": cfg.chat_id,
                        "text": truncate(&msg.body_text(), 4096),
                        "disable_web_page_preview": true,
                    });
                    if let Ok(resp) = self.post_json(&url, &plain).await
                        && resp.status().is_success()
                    {
                        let body: Value = resp.json().await.unwrap_or(Value::Null);
                        if body.get("ok").and_then(Value::as_bool) == Some(true) {
                            return Ok(());
                        }
                    }
                }
                let msg = format!("telegram error {code}");
                return Err(if code == 429 || (500..=599).contains(&code) {
                    DeliveryError::transient(&msg)
                } else {
                    DeliveryError::rejected(&msg)
                });
            }
            Ok(())
        })
    }

    fn send_smtp<'a>(
        &'a self,
        cfg: &'a SmtpCfg,
        msg: &'a Notification,
    ) -> BoxFuture<'a, Result<(), DeliveryError>> {
        Box::pin(async move { self.smtp_send(cfg, msg).await })
    }
}

// ------------------------------------------------------------------ SMTP

/// A stable per-delivery `Message-ID` (D48): derived from the delivery's
/// random id, the event and the delivery timestamp, so every attempt of the
/// same delivery presents the same id and a receiving server can deduplicate
/// a retried message. The domain part is the sender's, never a configurable
/// destination.
fn message_id(n: &Notification, id: u64, domain: Option<&str>) -> String {
    let domain = domain
        .filter(|d| !d.is_empty())
        .unwrap_or("platform.invalid");
    let stamp = n.at.trim_matches(|c: char| !c.is_ascii_digit());
    format!("<{stamp}.{}.{id}@{domain}>", n.event.as_str())
}

/// Build the message for one notification (D48, D125). `Date` and a stable
/// `Message-ID` are set here; header and body encoding are lettre's. A CR, LF
/// or NUL in a header or address field is refused before anything touches the
/// network, and the whole message stays under `MAX_SMTP_DATA`.
fn smtp_message(
    cfg: &SmtpCfg,
    n: &Notification,
    now: time::OffsetDateTime,
) -> Result<lettre::Message, DeliveryError> {
    use lettre::message::{Mailbox, header::ContentType};
    let subject = n.title();
    let mut headerish = [cfg.from.as_str(), cfg.username.as_str(), subject.as_str()]
        .into_iter()
        .chain(cfg.to.iter().map(String::as_str));
    if headerish.any(|s| s.contains(['\r', '\n', '\0'])) {
        return Err(DeliveryError::rejected("header injection refused"));
    }
    let mailbox = |address: &str, why: &str| {
        address
            .parse()
            .map(|a| Mailbox::new(None, a))
            .map_err(|_| DeliveryError::rejected(why))
    };
    let mut builder = lettre::Message::builder()
        .from(mailbox(&cfg.from, "invalid sender address")?)
        .subject(subject.as_str())
        .date(now.into())
        .message_id(Some(message_id(n, n.id, sender_domain_of(cfg).as_deref())))
        .header(ContentType::TEXT_PLAIN);
    for to in &cfg.to {
        builder = builder.to(mailbox(to, "invalid recipient address")?);
    }
    let message = builder
        .body(n.body_text())
        .map_err(|_| DeliveryError::rejected("message could not be built"))?;
    if message.formatted().len() > MAX_SMTP_DATA {
        return Err(DeliveryError::rejected("payload too large"));
    }
    Ok(message)
}

/// An SMTP failure before the message was handed over (D48): nothing was
/// accepted, so only the reply code or the kind of failure decides a retry.
fn smtp_err(e: lettre::transport::smtp::Error) -> DeliveryError {
    if let Some(code) = e.status() {
        return DeliveryError::smtp_reply(code.into());
    }
    // lettre reports a hang-up between commands this way as well.
    if e.is_response() {
        return DeliveryError::transient("incomplete or malformed server reply");
    }
    if e.is_client() {
        return DeliveryError::rejected("the server lacks a required SMTP feature");
    }
    // An implicit-TLS handshake reports its failure as an I/O error of this kind.
    let mut source = std::error::Error::source(&e);
    while let Some(cause) = source {
        if let Some(io) = cause.downcast_ref::<std::io::Error>()
            && io.kind() == std::io::ErrorKind::InvalidData
        {
            return DeliveryError::Tls;
        }
        source = cause.source();
    }
    if e.is_tls() {
        DeliveryError::Tls
    } else {
        DeliveryError::Connect
    }
}

impl RealTransport {
    fn smtp_tls(
        &self,
        host: &str,
    ) -> Result<lettre::transport::smtp::client::TlsParameters, DeliveryError> {
        let mut builder = lettre::transport::smtp::client::TlsParameters::builder(host.to_string());
        for root in &self.extra_roots {
            builder = builder.add_root_certificate(root.clone());
        }
        builder.build().map_err(|_| DeliveryError::Tls)
    }

    /// One submission over lettre's connection (D125). The commands are issued
    /// one by one rather than through its `send`, because the retry rule
    /// (D48) depends on whether the message itself had been handed over.
    async fn smtp_send(&self, cfg: &SmtpCfg, msg: &Notification) -> Result<(), DeliveryError> {
        use lettre::transport::smtp::{
            authentication::{Credentials, Mechanism},
            client::AsyncSmtpConnection,
            commands::{Data, Mail, Rcpt},
            extension::{ClientId, Extension, MailParameter},
            response::Severity,
        };
        if cfg.from.is_empty() || cfg.to.is_empty() {
            return Err(DeliveryError::NotConfigured);
        }
        let message = smtp_message(cfg, msg, db::now())?;
        let hello = ClientId::Domain("platform.local".into());
        let implicit = match cfg.tls {
            TlsMode::Tls => Some(self.smtp_tls(&cfg.host)?),
            TlsMode::StartTls | TlsMode::None => None,
        };
        let mut conn = AsyncSmtpConnection::connect_tokio1(
            (cfg.host.as_str(), cfg.port),
            None, // the caller bounds the whole attempt
            &hello,
            implicit,
            None,
        )
        .await
        .map_err(smtp_err)?;
        if cfg.tls == TlsMode::StartTls {
            if !conn.can_starttls() {
                return Err(DeliveryError::rejected(
                    "server does not advertise STARTTLS",
                ));
            }
            conn.starttls(self.smtp_tls(&cfg.host)?, &hello)
                .await
                .map_err(|e| match smtp_err(e) {
                    DeliveryError::Connect => DeliveryError::Tls,
                    other => other,
                })?;
        }
        if !cfg.username.is_empty() {
            let credentials = Credentials::new(cfg.username.clone(), cfg.password.clone());
            conn.auth(&[Mechanism::Login, Mechanism::Plain], &credentials)
                .await
                .map_err(|e| {
                    if e.is_client() {
                        DeliveryError::rejected("server does not offer AUTH LOGIN or PLAIN")
                    } else {
                        smtp_err(e)
                    }
                })?;
        }
        let envelope = message.envelope();
        let mut options = Vec::new();
        if !cfg.from.is_ascii() || cfg.to.iter().any(|a| !a.is_ascii()) {
            if !conn.server_info().supports_feature(Extension::SmtpUtfEight) {
                return Err(DeliveryError::rejected(
                    "server does not accept international addresses",
                ));
            }
            options.push(MailParameter::SmtpUtfEight);
        }
        conn.command(Mail::new(envelope.from().cloned(), options))
            .await
            .map_err(smtp_err)?;
        for to in envelope.to() {
            conn.command(Rcpt::new(to.clone(), vec![]))
                .await
                .map_err(smtp_err)?;
        }
        let ready = conn.command(Data).await.map_err(smtp_err)?;
        if ready.code().severity != Severity::PositiveIntermediate {
            return Err(DeliveryError::rejected("malformed server reply"));
        }
        // D48: from here the server may already have accepted the message.
        // Only its own negative reply says otherwise; anything else is
        // `Ambiguous` and never retried.
        let done = conn
            .message(&message.formatted())
            .await
            .map_err(|e| match e.status() {
                Some(code) => DeliveryError::smtp_reply(code.into()),
                None => DeliveryError::Ambiguous,
            })?;
        if done.code().severity != Severity::PositiveCompletion {
            return Err(DeliveryError::Ambiguous);
        }
        // Accepted. The goodbye is a courtesy and must not turn into a failure.
        let _ = tokio::time::timeout(Duration::from_secs(1), conn.quit()).await;
        Ok(())
    }
}

// ------------------------------------------------------------------ handle + service

/// The producer-side handle stored on `Platform`. `enqueue` never blocks
/// and never recurses: a full queue drops the notification and counts it.
pub struct NotifyHandle {
    tx: mpsc::Sender<Notification>,
    rx: std::sync::Mutex<Option<mpsc::Receiver<Notification>>>,
    transport: StdRwLock<Arc<dyn Transport>>,
    delivered: AtomicU64,
    dropped: AtomicU64,
    /// D48: deliveries that failed for good (after any allowed retries).
    failed: AtomicU64,
    /// D48: extra attempts spent on transient failures, and the deliveries
    /// that succeeded on one of them.
    retried: AtomicU64,
    retry_succeeded: AtomicU64,
}

impl NotifyHandle {
    pub fn new(transport: Arc<dyn Transport>) -> Arc<NotifyHandle> {
        let (tx, rx) = mpsc::channel(QUEUE);
        Arc::new(NotifyHandle {
            tx,
            rx: std::sync::Mutex::new(Some(rx)),
            transport: StdRwLock::new(transport),
            delivered: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            failed: AtomicU64::new(0),
            retried: AtomicU64::new(0),
            retry_succeeded: AtomicU64::new(0),
        })
    }

    pub fn enqueue(&self, n: Notification) {
        if self.tx.try_send(n).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn transport(&self) -> Arc<dyn Transport> {
        self.transport.read().expect("transport lock").clone()
    }

    pub fn set_transport(&self, t: Arc<dyn Transport>) {
        *self.transport.write().expect("transport lock") = t;
    }

    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    pub fn failed(&self) -> u64 {
        self.failed.load(Ordering::Relaxed)
    }

    pub fn retried(&self) -> u64 {
        self.retried.load(Ordering::Relaxed)
    }

    pub fn retry_succeeded(&self) -> u64 {
        self.retry_succeeded.load(Ordering::Relaxed)
    }

    /// The bounded delivery health summary (D48): counters only, never
    /// payloads, addresses, URLs or credentials. They are cumulative for
    /// this gateway process and reset when it restarts (no persistent queue).
    pub fn stats_json(&self) -> Value {
        let dropped = self.dropped();
        let failed = self.failed();
        let retried = self.retried();
        json!({
            "queued": self.tx.capacity(),
            "queue_capacity": QUEUE,
            "concurrency": CONCURRENCY,
            "max_attempts_per_channel": RETRY_BACKOFFS.len() as u64 + 1,
            "delivered": self.delivered.load(Ordering::Relaxed),
            "dropped": dropped,
            "failed": failed,
            "retried": retried,
            "retry_succeeded": self.retry_succeeded(),
        })
    }

    fn take_receiver(&self) -> Option<mpsc::Receiver<Notification>> {
        self.rx.lock().expect("receiver lock").take()
    }
}

/// The consumer side. One loop receives; each notification is handled in
/// its own task so a slow destination never stalls filtering of the next.
pub struct NotifyService {
    handle: Arc<NotifyHandle>,
    db: Db,
    crypto: Arc<Crypto>,
    logs: Arc<LogStore>,
    semaphore: Arc<Semaphore>,
    cooldown: Mutex<HashMap<(Channel, Category, String, String), Instant>>,
}

impl NotifyService {
    pub fn new(
        handle: Arc<NotifyHandle>,
        db: Db,
        crypto: Arc<Crypto>,
        logs: Arc<LogStore>,
    ) -> Arc<NotifyService> {
        Arc::new(NotifyService {
            handle,
            db,
            crypto,
            logs,
            semaphore: Arc::new(Semaphore::new(CONCURRENCY)),
            cooldown: Mutex::new(HashMap::new()),
        })
    }

    pub async fn run(self: Arc<Self>, mut rx: mpsc::Receiver<Notification>) {
        while let Some(n) = rx.recv().await {
            // Filter inline so a blocked database cannot move the queue into unbounded tasks.
            self.clone().handle_notification(n).await;
        }
    }

    async fn load_for(&self, n: &Notification) -> Option<(NotificationConfig, bool)> {
        let crypto = self.crypto.clone();
        let app = n.app.clone();
        let captured = n.captured_notify;
        let res = self
            .db
            .run(
                move |c| -> std::result::Result<Option<(NotificationConfig, bool)>, String> {
                    let cfg = load_config(c, &crypto)?;
                    // D56: a deletion captured its toggle before the row was
                    // removed; the row (and its variables) no longer exist
                    // here by design, so that captured decision is the toggle.
                    let allow = if let Some(allowed) = captured {
                        allowed
                    } else {
                        match &app {
                            None => true,
                            Some(id) => {
                                let exists = db::get_app(c, id)
                                    .map_err(|e| e.to_string())?
                                    .is_some_and(|a| a.lifecycle != "deleting");
                                exists
                                    && db::get_variable(c, id, "PLATFORM_NOTIFY")
                                        .map_err(|e| e.to_string())?
                                        .as_deref()
                                        != Some("off")
                            }
                        }
                    };
                    Ok(Some((cfg, allow)))
                },
            )
            .await;
        match res {
            Ok(v) => v,
            Err(e) => {
                eprintln!("notification settings could not be loaded: {e}");
                None
            }
        }
    }

    async fn cooldown_blocks(&self, channel: Channel, n: &Notification) -> bool {
        let mut map = self.cooldown.lock().await;
        let now = Instant::now();
        if map.len() > 512 {
            map.retain(|_, t| now.duration_since(*t) < COOLDOWN);
        }
        let key = (
            channel,
            n.category,
            n.app.clone().unwrap_or_default(),
            n.cooldown_extra(),
        );
        match map.get(&key) {
            Some(t) if now.duration_since(*t) < COOLDOWN => true,
            _ => {
                map.insert(key, now);
                false
            }
        }
    }

    fn fail(&self, n: &Notification, channel: Channel, err: &DeliveryError, attempts: u64) {
        if attempts > 0 {
            self.handle.failed.fetch_add(1, Ordering::Relaxed);
        }
        eprintln!(
            "notification delivery failed: channel={} category={} event={} app={} attempts={attempts}: {err}",
            channel.as_str(),
            n.category.as_str(),
            n.event.as_str(),
            n.app.as_deref().unwrap_or("host"),
        );
        if let Some(app) = &n.app {
            self.logs.lifecycle(
                app,
                Level::Warn,
                format!(
                    "notification delivery to {} failed after {} attempt(s) ({err})",
                    channel.as_str(),
                    attempts,
                ),
                json!({
                    "event": "notification.delivery_failed",
                    "channel": channel.as_str(),
                    "category": n.category.as_str(),
                    "attempts": attempts,
                }),
            );
        }
    }

    /// One delivery to one channel under the per-attempt timeout (D41).
    async fn attempt(
        &self,
        cfg: &NotificationConfig,
        channel: Channel,
        n: &Notification,
    ) -> Result<(), DeliveryError> {
        let transport = self.handle.transport();
        let fut = send_on(transport.as_ref(), cfg, channel, n);
        match tokio::time::timeout(ATTEMPT_TIMEOUT, fut).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(DeliveryError::Timeout),
        }
    }

    /// Background delivery to one channel: the first attempt, then at most
    /// `RETRY_BACKOFFS.len()` more attempts with backoff, and only while the
    /// failure is `retryable` (D48). The caller already holds a semaphore
    /// permit for the whole chain, so retries never add concurrency and never
    /// block the app or API path. The delivery keeps its id across attempts,
    /// so a retried SMTP message carries the same `Message-ID`.
    async fn deliver(&self, cfg: &NotificationConfig, channel: Channel, n: &Notification) {
        let mut attempts = 1u64;
        let err = loop {
            match self.attempt(cfg, channel, n).await {
                Ok(()) => {
                    self.handle.delivered.fetch_add(1, Ordering::Relaxed);
                    if attempts > 1 {
                        self.handle.retry_succeeded.fetch_add(1, Ordering::Relaxed);
                    }
                    return;
                }
                Err(e) => {
                    let backoff = backoffs().get((attempts - 1) as usize);
                    match backoff {
                        Some(d) if e.retryable() => {
                            self.handle.retried.fetch_add(1, Ordering::Relaxed);
                            tokio::time::sleep(*d).await;
                            attempts += 1;
                        }
                        _ => break e,
                    }
                }
            }
        };
        self.fail(n, channel, &err, attempts);
    }

    async fn handle_notification(self: Arc<Self>, n: Notification) {
        let Some((cfg, allowed)) = self.load_for(&n).await else {
            return;
        };
        if !allowed {
            return;
        }
        // D57: each connector filters on its own effective selection, so a
        // kind subscribed to by one connector never reaches another.
        for channel in configured_channels(&cfg) {
            if !cfg.events_for(channel).contains(&n.category) {
                continue;
            }
            if self.cooldown_blocks(channel, &n).await {
                continue;
            }
            match self.semaphore.clone().try_acquire_owned() {
                Ok(permit) => {
                    let svc = self.clone();
                    let cfg = cfg.clone();
                    let n = n.clone();
                    tokio::spawn(async move {
                        let _permit = permit;
                        svc.deliver(&cfg, channel, &n).await;
                    });
                }
                Err(_) => {
                    self.handle.dropped.fetch_add(1, Ordering::Relaxed);
                    self.fail(
                        &n,
                        channel,
                        &DeliveryError::rejected("local concurrency limit"),
                        0,
                    );
                }
            }
        }
    }
}

// ------------------------------------------------------------------ Platform API

impl Platform {
    /// Spawn the consumer loop (called once from `main`; tests may call it
    /// after installing a fake transport). Returns `None` if already started.
    pub fn start_notifications(self: &Arc<Platform>) -> Option<tokio::task::JoinHandle<()>> {
        let rx = self.notify.take_receiver()?;
        let svc = NotifyService::new(
            self.notify.clone(),
            self.db.clone(),
            self.crypto.clone(),
            self.logs.clone(),
        );
        Some(tokio::spawn(async move { svc.run(rx).await }))
    }

    /// D56: enqueue one successful app mutation (created/updated). The
    /// caller calls this only after the mutation committed, with
    /// allowlisted fields; delivery stays bounded and best-effort.
    pub fn notify_app_event(&self, app: &str, category: Category, message: &str, fields: Value) {
        let event_type = match category {
            Category::AppCreated => "app.created",
            Category::AppUpdated => "app.updated",
            Category::AppDeployed => "app.deployed",
            _ => return,
        };
        self.notify.enqueue(Notification::synthetic(
            event_type,
            category,
            Some(app.to_string()),
            message,
            fields,
            None,
        ));
    }

    /// D56: enqueue a successful app deletion. `captured_notify` is the
    /// app's `PLATFORM_NOTIFY` decision captured before its row was
    /// removed; the consumer applies it instead of a delivery-time lookup.
    pub fn notify_app_deleted(&self, app: &str, fields: Value, captured_notify: bool) {
        self.notify.enqueue(Notification::synthetic(
            "app.deleted",
            Category::AppDeleted,
            Some(app.to_string()),
            "app deleted",
            fields,
            Some(captured_notify),
        ));
    }

    /// D56: enqueue a platform-key creation or revocation with only safe
    /// label/scope/identifier metadata — never the token or its hash.
    /// D65 rotation keeps the key and its scope, so it is neither event:
    /// no `key_rotated` kind exists and none is faked from create/revoke.
    pub fn notify_key_event(&self, category: Category, key: &db::KeyRow) {
        let (event_type, verb) = match category {
            Category::KeyCreated => ("key.created", "created"),
            Category::KeyRevoked => ("key.revoked", "revoked"),
            _ => return,
        };
        let mut fields = json!({
            "key_id": key.id,
            "key_name": key.name,
            "scope_type": key.scope_type,
            "app_id": key.app_id,
            "expires_at": key.expires_at,
        });
        if category == Category::KeyRevoked
            && let Some(at) = &key.revoked_at
        {
            fields["revoked_at"] = json!(at);
        }
        if key.app_permissions & crate::keys::AppPermissions::GRANULAR != 0 {
            fields["permissions"] =
                json!(crate::keys::AppPermissions::from_bits(key.app_permissions));
        }
        self.hostlog.event(
            if category == Category::KeyCreated {
                crate::hostlog::KEY_CREATED
            } else {
                crate::hostlog::KEY_REVOKED
            },
            Level::Info,
            format!("key {} ({}) {verb}", key.id, key.name),
            fields.clone(),
        );
        self.notify.enqueue(Notification::synthetic(
            event_type,
            category,
            key.app_id.clone(),
            &format!("platform key {verb}"),
            fields,
            None,
        ));
    }

    pub async fn notification_config(&self) -> Result<NotificationConfig, ApiError> {
        let crypto = self.crypto.clone();
        self.db
            .run(move |c| load_config(c, &crypto))
            .await
            .map_err(|e| ApiError::internal("notification settings", e))
    }

    pub async fn notifications_json(&self) -> Result<Value, ApiError> {
        // D48: the read also carries bounded delivery health counters (never
        // payloads, addresses, URLs or credentials), so an operator can see a
        // dropped or finally failed delivery instead of only a log line.
        let mut body = masked_json(&self.notification_config().await?);
        body["delivery"] = self.notify.stats_json();
        Ok(body)
    }

    /// Merge one PATCH body into the stored settings and persist atomically
    /// (D41): load, merge, validate and seal inside one DB transaction.
    pub async fn update_notification_settings(&self, patch: Value) -> Result<Value, ApiError> {
        let crypto = self.crypto.clone();
        let cfg = self
            .db
            .run(
                move |c| -> std::result::Result<NotificationConfig, ApiError> {
                    let mut cur = load_config(c, &crypto)
                        .map_err(|e| ApiError::internal("notification settings", e))?;
                    merge(&mut cur, &patch)?;
                    validate(&mut cur)?;
                    let bytes = serde_json::to_vec(&cur)
                        .map_err(|e| ApiError::internal("notification settings", e))?;
                    if bytes.len() > MAX_CONFIG_BYTES {
                        return Err(ApiError::validation("notification settings are too large"));
                    }
                    let sealed = crypto.seal(&bytes, AAD);
                    db::put_notification_sealed(c, &sealed)?;
                    Ok(cur)
                },
            )
            .await?;
        Ok(masked_json(&cfg))
    }

    /// One operator-triggered test message (D41): bypasses queue, cooldown
    /// and toggle; unconfigured channels are a 422, provider failures are
    /// reported in-band with a sanitized error.
    pub async fn test_notification(&self, channel: Channel) -> Result<Value, ApiError> {
        let cfg = self.notification_config().await?;
        if !configured_channels(&cfg).contains(&channel) {
            return Err(invalid("channel", "notification channel is not configured"));
        }
        let msg = Notification::test_message();
        let transport = self.notify.transport();
        let fut = send_on(transport.as_ref(), &cfg, channel, &msg);
        let (delivered, error) = match tokio::time::timeout(TEST_TIMEOUT, fut).await {
            Ok(Ok(())) => (true, None),
            Ok(Err(e)) => (false, Some(e.to_string())),
            Err(_) => (false, Some(DeliveryError::Timeout.to_string())),
        };
        Ok(json!({
            "channel": channel.as_str(),
            "delivered": delivered,
            "error": error,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

    const MARKER_TOKEN: &str = concat!("123456789:AA", "markerTokenForUnitTestsOnly123456");
    const MARKER_PASS: &str = "marker-smtp-password-1";
    const MARKER_HEADER: &str = "marker-header-secret-1";

    fn full_patch() -> Value {
        json!({
            "events": ["crash", "low_storage", "activation_failed"],
            "webhook": {
                "url": "https://hooks.example.test/ntfy42",
                "preset": "custom",
                "headers": {"Authorization": MARKER_HEADER},
                "body_template": "{\"text\": \"{{message}}\"}"
            },
            "telegram": {"bot_token": MARKER_TOKEN, "chat_id": "-10012345"},
            "smtp": {
                "host": "mail.example.test", "port": 587,
                "username": "platform@example.test", "password": MARKER_PASS,
                "from": "platform@example.test", "to": ["ops@example.test"],
                "tls": "starttls"
            }
        })
    }

    fn stored() -> NotificationConfig {
        let mut cfg = NotificationConfig::default();
        merge(&mut cfg, &full_patch()).unwrap();
        validate(&mut cfg).unwrap();
        cfg
    }

    #[test]
    fn mapping_is_exhaustive_and_matches_d41() {
        for e in Event::ALL {
            let plain = category_of(e, &json!({}));
            let want = match e {
                Event::ResourceLimitExceeded | Event::StorageAllowanceExceeded => {
                    Some(Category::ResourceBreach)
                }
                Event::ActivationFailed => Some(Category::ActivationFailed),
                Event::Crashed | Event::StartFailed => Some(Category::Crash),
                Event::StorageFloorCrossed => Some(Category::LowStorage),
                Event::WorkerStarted => Some(Category::WorkerStarted),
                Event::WorkerStopped => Some(Category::WorkerStopped),
                Event::Restarted => Some(Category::WorkerRestarted),
                Event::Activated => Some(Category::AppDeployed),
                Event::CronWakeLate => Some(Category::ScheduledWakeLate),
                Event::CronWakeMissed => Some(Category::ScheduledWakeMissed),
                Event::CronWakeFailed => Some(Category::ScheduledWakeFailed),
                Event::BackupFailed => Some(Category::BackupFailed),
                _ => None,
            };
            assert_eq!(plain, want, "{e:?}");
        }
        // D56: a routine scheduled start is its own kind, never also a
        // plain worker start (one entry, one notification).
        for reason in ["cron_wake", "cron_keep_awake"] {
            assert_eq!(
                category_of(Event::WorkerStarted, &json!({"reason": reason})),
                Some(Category::ScheduledWake),
                "{reason}"
            );
        }
        for reason in ["request", "start_now", "restart", "always_on"] {
            assert_eq!(
                category_of(Event::WorkerStarted, &json!({"reason": reason})),
                Some(Category::WorkerStarted),
                "{reason}"
            );
        }
        assert_eq!(
            category_of(
                Event::ActivationFailed,
                &json!({"outcome": "revert_failed"})
            ),
            Some(Category::RecoveryFailed)
        );
        assert_eq!(
            category_of(Event::ActivationFailed, &json!({"outcome": "reverted"})),
            Some(Category::ActivationFailed)
        );
    }

    #[test]
    fn masked_read_never_contains_credentials_and_round_trips() {
        let cfg = stored();
        let masked = masked_json(&cfg);
        let text = masked.to_string();
        for marker in [MARKER_TOKEN, MARKER_PASS, MARKER_HEADER] {
            assert!(!text.contains(marker), "masked read leaked a credential");
        }
        assert_eq!(masked["telegram"]["bot_token"], Value::Null);
        assert_eq!(masked["smtp"]["password"], Value::Null);
        assert_eq!(masked["webhook"]["headers"], Value::Null);
        // Patching the masked body back changes nothing (D41 merge rules).
        let mut again = cfg.clone();
        merge(&mut again, &masked).unwrap();
        validate(&mut again).unwrap();
        assert_eq!(again, cfg);
    }

    #[test]
    fn merge_semantics_keep_delete_and_reject_empty_credentials() {
        let mut cfg = stored();
        // Absent keys keep everything.
        merge(&mut cfg, &json!({})).unwrap();
        assert_eq!(cfg, stored());
        // Null channel deletes only that channel.
        merge(&mut cfg, &json!({"telegram": null})).unwrap();
        assert!(cfg.telegram.is_none() && cfg.smtp.is_some());
        // Empty credential strings are rejected.
        let mut cfg = stored();
        assert!(merge(&mut cfg, &json!({"smtp": {"password": ""}})).is_err());
        assert!(merge(&mut cfg, &json!({"telegram": {"bot_token": ""}})).is_err());
        // Unknown events, fields and kinds are rejected.
        assert!(merge(&mut cfg, &json!({"events": ["nope"]})).is_err());
        assert!(merge(&mut cfg, &json!({"bogus": 1})).is_err());
        assert!(merge(&mut cfg, &json!({"smtp": {"bogus": 1}})).is_err());
        // Events null clears; ordering canonicalises to ALL order.
        merge(&mut cfg, &json!({"events": null})).unwrap();
        assert!(cfg.events.is_empty());
        merge(
            &mut cfg,
            &json!({"events": ["crash", "resource_breach", "crash"]}),
        )
        .unwrap();
        assert_eq!(cfg.events, vec![Category::ResourceBreach, Category::Crash]);
    }

    #[test]
    fn validation_rejects_bad_urls_tokens_and_addresses() {
        let mut cfg = stored();
        cfg.webhook.as_mut().unwrap().url = "https://user:pass@hooks.example.test/x".into();
        assert!(validate(&mut cfg).is_err(), "userinfo url");
        let mut cfg = stored();
        cfg.webhook.as_mut().unwrap().url = "http://hooks.example.test/x".into();
        assert!(validate(&mut cfg).is_err(), "cleartext non-loopback");
        let mut cfg = stored();
        cfg.webhook.as_mut().unwrap().url = "http://127.0.0.1:8080/x".into();
        assert!(validate(&mut cfg).is_ok(), "loopback http allowed");
        let mut cfg = stored();
        cfg.webhook
            .as_mut()
            .unwrap()
            .headers
            .insert("X-Test".into(), "a\r\nb".into());
        assert!(validate(&mut cfg).is_err(), "header crlf");
        let mut cfg = stored();
        cfg.telegram.as_mut().unwrap().bot_token = "not-a-token".into();
        assert!(validate(&mut cfg).is_err(), "token shape");
        let mut cfg = stored();
        cfg.smtp.as_mut().unwrap().from = "not an address".into();
        assert!(validate(&mut cfg).is_err(), "from address");
        let mut cfg = stored();
        cfg.smtp.as_mut().unwrap().to.clear();
        assert!(validate(&mut cfg).is_err(), "empty recipients");
        let mut cfg = NotificationConfig::default();
        assert!(
            merge(&mut cfg, &json!({"smtp": {"port": 70000}})).is_err(),
            "port range"
        );
    }

    #[test]
    fn granular_kinds_are_off_by_default_and_round_trip_with_the_old_five() {
        // A stored D41 selection has none of the new kinds: opt-in only.
        let mut cfg = NotificationConfig::default();
        merge(&mut cfg, &json!({"events": ["crash", "low_storage"]})).unwrap();
        assert_eq!(cfg.events, vec![Category::Crash, Category::LowStorage]);
        // New kinds merge, canonicalise to ALL order (old five first, in
        // their original relative order), and a masked read patched back
        // preserves both the selection and every credential.
        merge(
            &mut cfg,
            &json!({
                "events": ["key_revoked", "worker_started", "crash", "scheduled_wake", "app_deleted"]
            }),
        )
        .unwrap();
        assert_eq!(
            cfg.events,
            vec![
                Category::Crash,
                Category::WorkerStarted,
                Category::ScheduledWake,
                Category::AppDeleted,
                Category::KeyRevoked,
            ]
        );
        let mut full = stored();
        merge(
            &mut full,
            &json!({"events": ["worker_stopped", "key_created", "scheduled_wake_failed"]}),
        )
        .unwrap();
        let masked = masked_json(&full);
        let mut again = full.clone();
        merge(&mut again, &masked).unwrap();
        validate(&mut again).unwrap();
        assert_eq!(again, full);
        // Every kind parses back from its stable string form.
        for c in Category::ALL {
            assert_eq!(Category::parse(c.as_str()), Some(c), "{}", c.as_str());
        }
    }

    #[test]
    fn telegram_text_is_formatted_escaped_and_bounded() {
        // Markup in a producer string can never become Telegram markup,
        // and no JSON reaches the chat.
        let n = Notification::from_event(
            "blog",
            Event::Crashed,
            "worker <b>exited</b> & gone",
            &json!({"reason": "crashed", "status": "signal 9", "uptime_seconds": 340, "generation": 4}),
        )
        .unwrap();
        let text = n.telegram_text();
        assert!(text.starts_with("<b>🔴 Crash — blog</b>"), "{text}");
        assert!(
            text.contains("worker &lt;b&gt;exited&lt;/b&gt; &amp; gone"),
            "{text}"
        );
        assert!(text.contains("uptime 340 s"), "{text}");
        assert!(text.ends_with("<code>app.crashed</code>"), "{text}");
        assert!(!text.contains("fields:"), "{text}");
        // Every kind renders a titled, bounded message.
        for c in Category::ALL {
            let n = Notification::synthetic(
                c.as_str(),
                c,
                Some("blog".to_string()),
                "message",
                json!({}),
                None,
            );
            let text = n.telegram_text();
            assert!(
                text.starts_with(&format!("<b>{} ", c.emoji())),
                "{c:?}: {text}"
            );
            assert!(text.chars().count() <= 4096, "{c:?}");
        }
        // A message that escapes fivefold still fits Telegram's limit.
        let n = Notification::synthetic(
            "app.crashed",
            Category::Crash,
            Some("blog".to_string()),
            &"&".repeat(9000),
            json!({}),
            None,
        );
        assert!(n.telegram_text().chars().count() <= 4096);
        // The operator test has its own identity, not crash/worker_started.
        let t = Notification::test_message().telegram_text();
        assert!(t.starts_with("<b>🧪 Test notification — host</b>"), "{t}");
        assert!(!t.contains("crash"), "{t}");
    }

    #[test]
    fn granular_payloads_are_allowlisted_and_compact() {
        // A lifecycle producer field outside the per-kind allowlist can
        // never reach a destination, whatever the caller put there.
        let n = Notification::from_event(
            "notes",
            Event::WorkerStarted,
            "worker started on release 1.0.0 (request)",
            &json!({
                "version": "1.0.0", "generation": 3, "reason": "request",
                "token": "must-not-leave", "password": "must-not-leave",
                "record": {"secret": true}
            }),
        )
        .unwrap();
        assert_eq!(n.category, Category::WorkerStarted);
        assert_eq!(n.event, "app.worker_started");
        assert_eq!(
            n.fields,
            json!({"event": "app.worker_started", "version": "1.0.0", "generation": 3, "reason": "request"})
        );
        assert!(!n.body_text().contains("must-not-leave"));
        // A failed scheduled wake keeps only its due minute: the raw start
        // error text is not forwarded.
        let n = Notification::from_event(
            "notes",
            Event::CronWakeFailed,
            "scheduled-job wake could not start the worker",
            &json!({"due_at": "2026-01-05T12:34:00Z", "reason": "raw error with /paths"}),
        )
        .unwrap();
        assert_eq!(n.category, Category::ScheduledWakeFailed);
        assert_eq!(
            n.fields,
            json!({"event": "app.cron_wake_failed", "due_at": "2026-01-05T12:34:00Z"})
        );
        // Key synthetic events carry label/scope/identifier metadata only,
        // even if a caller mistakenly adds the token or hash.
        let n = Notification::synthetic(
            "key.created",
            Category::KeyCreated,
            Some("notes".into()),
            "platform key created",
            json!({
                "key_id": "k_1", "key_name": "deployer", "scope_type": "app",
                "app_id": "notes", "expires_at": null,
                "token": "must-not-leave", "token_hash": "must-not-leave"
            }),
            None,
        );
        let text = n.fields.to_string();
        assert!(!text.contains("must-not-leave"), "{text}");
        assert_eq!(n.fields["event"], "key.created");
        assert_eq!(n.cooldown_extra(), "k_1");
        // The cron precedence gives a scheduled start the scheduled kind
        // (and the D55 reason), as a single notification.
        let n = Notification::from_event(
            "jobs",
            Event::WorkerStarted,
            "worker started on release 1.0.0 (cron_wake)",
            &json!({"version": "1.0.0", "generation": 1, "reason": "cron_wake"}),
        )
        .unwrap();
        assert_eq!(n.category, Category::ScheduledWake);
        assert_eq!(n.fields["reason"], "cron_wake");
        assert_eq!(n.cooldown_extra(), "");
    }

    #[test]
    fn per_connector_selection_round_trips_and_falls_back() {
        // Legacy setup: no connector has its own selection, so each falls
        // back to the host-wide list (never to "everything").
        let mut cfg = stored();
        assert!(cfg.webhook.as_ref().unwrap().events.is_none());
        assert_eq!(cfg.events_for(Channel::Webhook), cfg.events.as_slice());
        assert_eq!(cfg.events_for(Channel::Smtp), cfg.events.as_slice());

        // Own selection wins, including a deliberately empty one, and a
        // list canonicalises to the kind order with duplicates removed.
        merge(
            &mut cfg,
            &json!({
                "webhook": {"events": []},
                "telegram": {"events": ["key_created", "crash", "crash"]}
            }),
        )
        .unwrap();
        assert!(cfg.events_for(Channel::Webhook).is_empty());
        assert_eq!(
            cfg.events_for(Channel::Telegram),
            [Category::Crash, Category::KeyCreated].as_slice()
        );
        // SMTP keeps the legacy fallback untouched.
        assert_eq!(cfg.events_for(Channel::Smtp), cfg.events.as_slice());

        // Masked read: an array for an own selection, null for the legacy
        // fallback, and patching it back is lossless.
        let masked = masked_json(&cfg);
        assert_eq!(masked["webhook"]["events"], json!([]));
        assert_eq!(
            masked["telegram"]["events"],
            json!(["crash", "key_created"])
        );
        assert_eq!(masked["smtp"]["events"], Value::Null);
        let mut again = cfg.clone();
        merge(&mut again, &masked).unwrap();
        validate(&mut again).unwrap();
        assert_eq!(again, cfg);

        // Null removes one connector's selection and restores the fallback.
        merge(&mut cfg, &json!({"telegram": {"events": null}})).unwrap();
        assert!(cfg.telegram.as_ref().unwrap().events.is_none());
        assert_eq!(cfg.events_for(Channel::Telegram), cfg.events.as_slice());

        // Unknown kinds and non-arrays are rejected per connector field.
        assert!(merge(&mut cfg, &json!({"webhook": {"events": ["nope"]}})).is_err());
        assert!(merge(&mut cfg, &json!({"smtp": {"events": "crash"}})).is_err());
    }

    #[test]
    fn template_substitution_is_json_safe() {
        let n = Notification::from_event(
            "notes",
            Event::ActivationFailed,
            "bad \"quote\" and\nnewline",
            &json!({"version": "1"}),
        )
        .unwrap();
        let rendered = render_template(
            "{\"m\": \"{{message}}\", \"a\": \"{{app}}\", \"t\": \"{{type}}\", \"e\": \"{{event}}\"}",
            &n,
        );
        let v: Value = serde_json::from_str(&rendered).unwrap();
        assert_eq!(v["m"], "bad \"quote\" and\nnewline");
        assert_eq!(v["a"], "notes");
        assert_eq!(v["t"], "activation_failed");
        assert_eq!(v["e"], "app.activation_failed");
        assert_eq!(truncate("12345678", 5), "12...");
    }

    // ------------------------------------------------------------ loopback mocks

    /// Read one HTTP request: headers plus exactly Content-Length body.
    async fn read_http_request<S>(stream: &mut S) -> Vec<u8>
    where
        S: AsyncRead + Unpin,
    {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            let want = buf
                .windows(4)
                .position(|w| w == b"\r\n\r\n")
                .map(|hdr_end| {
                    let head = String::from_utf8_lossy(&buf[..hdr_end]).to_lowercase();
                    let len: usize = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .and_then(|v| v.trim().parse().ok())
                        .unwrap_or(0);
                    hdr_end + 4 + len
                });
            if let Some(want) = want
                && buf.len() >= want
            {
                break;
            }
            match tokio::time::timeout(Duration::from_secs(5), stream.read(&mut chunk)).await {
                Ok(Ok(0)) | Err(_) => break,
                Ok(Ok(n)) => buf.extend_from_slice(&chunk[..n]),
                _ => break,
            }
        }
        buf
    }

    #[tokio::test]
    async fn webhook_and_ntfy_deliver_to_loopback_mock() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let transport = RealTransport::new().unwrap();
        let msg = Notification::from_event(
            "notes",
            Event::Crashed,
            "worker exited",
            &json!({"status": "signal"}),
        )
        .unwrap();
        // Custom preset first.
        let cfg = WebhookCfg {
            url: format!("http://127.0.0.1:{port}/hook"),
            preset: Preset::Custom,
            headers: BTreeMap::from([("Authorization".into(), MARKER_HEADER.into())]),
            body_template: "plain {{category}} for {{app}}: {{message}}".into(),
            events: None,
        };
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let req = read_http_request(&mut sock).await;
            sock.write_all(b"HTTP/1.1 204 No Content\r\ncontent-length: 0\r\n\r\n")
                .await
                .unwrap();
            req
        });
        transport.send_webhook(&cfg, &msg).await.unwrap();
        let req = String::from_utf8_lossy(&server.await.unwrap()).to_string();
        assert!(req.starts_with("POST /hook"), "{req}");
        assert!(req.contains(MARKER_HEADER), "{req}");
        assert!(
            req.contains("plain crash for notes: worker exited"),
            "{req}"
        );
        // ntfy preset: JSON to the origin with topic from the path.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let cfg = WebhookCfg {
            url: format!("http://127.0.0.1:{port}/alerts42"),
            preset: Preset::Ntfy,
            headers: BTreeMap::new(),
            body_template: String::new(),
            events: None,
        };
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let req = read_http_request(&mut sock).await;
            sock.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}")
                .await
                .unwrap();
            req
        });
        transport.send_webhook(&cfg, &msg).await.unwrap();
        let req = String::from_utf8_lossy(&server.await.unwrap()).to_string();
        assert!(
            req.starts_with("POST / HTTP"),
            "ntfy posts to origin: {req}"
        );
        assert!(req.contains("\"topic\":\"alerts42\""), "{req}");
    }

    /// D56: the structured JSON payload of a granular kind, over a real
    /// loopback HTTP delivery, carries the stable type and only the
    /// allowlisted fields.
    #[tokio::test]
    async fn granular_webhook_payload_is_structured_and_safe_to_loopback_mock() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let cfg = WebhookCfg {
            url: format!("http://127.0.0.1:{port}/hook"),
            preset: Preset::Custom,
            headers: BTreeMap::new(),
            body_template: String::new(),
            events: None,
        };
        let msg = Notification::synthetic(
            "app.created",
            Category::AppCreated,
            Some("notes".into()),
            "app created",
            json!({"mode": "on-demand", "imported": false, "token": MARKER_TOKEN}),
            None,
        );
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let req = read_http_request(&mut sock).await;
            sock.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}")
                .await
                .unwrap();
            req
        });
        RealTransport::new()
            .unwrap()
            .send_webhook(&cfg, &msg)
            .await
            .unwrap();
        let req = String::from_utf8_lossy(&server.await.unwrap()).to_string();
        assert!(
            !req.contains(MARKER_TOKEN),
            "payload leaked a secret: {req}"
        );
        let body = req.split("\r\n\r\n").nth(1).expect("request body");
        let payload: Value = serde_json::from_str(body).unwrap();
        assert_eq!(payload["event"], "app.created");
        assert_eq!(payload["type"], "app_created");
        assert_eq!(payload["category"], "app_created");
        assert_eq!(payload["app"], "notes");
        assert_eq!(payload["fields"]["mode"], "on-demand");
        assert_eq!(payload["fields"]["imported"], false);
    }

    async fn smtp_line<S>(s: &mut S) -> String
    where
        S: AsyncRead + Unpin,
    {
        let mut buf = Vec::new();
        loop {
            let mut b = [0u8; 1];
            match s.read(&mut b).await {
                Ok(1) => {
                    buf.push(b[0]);
                    if b[0] == b'\n' {
                        break;
                    }
                }
                _ => break,
            }
        }
        String::from_utf8_lossy(&buf).trim_end().to_string()
    }

    /// One SMTP conversation from the greeting on; returns the captured
    /// envelope+data lines. `greet=false` for the post-STARTTLS phase,
    /// where the client speaks first.
    async fn smtp_dialogue<S>(mut stream: S, advertised: &[&str], greet: bool) -> Vec<String>
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        let mut seen = Vec::new();
        if greet {
            stream.write_all(b"220 mock ESMTP\r\n").await.unwrap();
        }
        loop {
            let line = smtp_line(&mut stream).await;
            seen.push(line.clone());
            let upper = line.to_ascii_uppercase();
            if upper.contains("DATA") && !upper.contains("DATABASE") {
                stream.write_all(b"354 go\r\n").await.unwrap();
                loop {
                    let data_line = smtp_line(&mut stream).await;
                    seen.push(data_line.clone());
                    if data_line == "." {
                        break;
                    }
                }
                stream.write_all(b"250 queued\r\n").await.unwrap();
            } else if upper.starts_with("EHLO") {
                let mut reply = String::from("250-mock\r\n");
                for (i, ext) in advertised.iter().enumerate() {
                    let sep = if i + 1 == advertised.len() { ' ' } else { '-' };
                    reply.push_str(&format!("250{sep}{ext}\r\n"));
                }
                if advertised.is_empty() {
                    reply.push_str("250 OK\r\n");
                }
                stream.write_all(reply.as_bytes()).await.unwrap();
            } else if upper.starts_with("AUTH LOGIN") && line.trim() == "AUTH LOGIN" {
                stream.write_all(b"334 VXNlcm5hbWU6\r\n").await.unwrap();
                let _user = smtp_line(&mut stream).await;
                stream.write_all(b"334 UGFzc3dvcmQ6\r\n").await.unwrap();
                let _pass = smtp_line(&mut stream).await;
                stream.write_all(b"235 ok\r\n").await.unwrap();
            } else if upper.starts_with("QUIT") {
                stream.write_all(b"221 bye\r\n").await.unwrap();
                break;
            } else {
                stream.write_all(b"250 ok\r\n").await.unwrap();
            }
        }
        seen
    }

    fn smtp_cfg(port: u16, tls: TlsMode) -> SmtpCfg {
        SmtpCfg {
            host: "127.0.0.1".into(),
            port,
            username: "platform@example.test".into(),
            password: MARKER_PASS.into(),
            from: "platform@example.test".into(),
            to: vec!["ops@example.test".into()],
            tls,
            events: None,
        }
    }

    #[tokio::test]
    async fn smtp_plaintext_mock_authenticates_and_sends() {
        let msg = Notification::from_event("notes", Event::Crashed, "boom\n.dotline", &json!({}))
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            smtp_dialogue(sock, &["AUTH LOGIN PLAIN"], true).await
        });
        let transport = RealTransport::new().unwrap();
        transport
            .send_smtp(&smtp_cfg(port, TlsMode::None), &msg)
            .await
            .unwrap();
        let seen = server.await.unwrap();
        let text = seen.join("\n");
        assert!(text.contains("AUTH LOGIN"), "{text}");
        assert!(text.contains("MAIL FROM:<platform@example.test>"), "{text}");
        assert!(text.contains("RCPT TO:<ops@example.test>"), "{text}");
        assert!(
            text.contains("Subject: notification: crash (notes)"),
            "{text}"
        );
        assert!(text.contains("..dotline"), "dot-stuffed: {text}");
    }

    // ---------------------------------------------------------- D48 message shape

    fn smtp_text(cfg: &SmtpCfg, n: &Notification, at: time::OffsetDateTime) -> String {
        String::from_utf8(smtp_message(cfg, n, at).unwrap().formatted()).unwrap()
    }

    #[test]
    fn smtp_message_carries_date_utf8_subject_and_a_stable_message_id() {
        let cfg = smtp_cfg(25, TlsMode::None);
        let app = "notes-\u{e9}\u{e8}".to_string(); // non-ASCII app id
        let n = Notification::from_event(
            &app,
            Event::Crashed,
            "worker exited \u{2014} boom",
            &json!({}),
        )
        .unwrap();
        let at = db::parse_time("2026-01-05T12:34:56Z").unwrap();
        let data = smtp_text(&cfg, &n, at);
        // A well-formed RFC 5322 Date, always UTC.
        assert!(
            data.contains("\r\nDate: Mon, 05 Jan 2026 12:34:56 +0000\r\n"),
            "{data}"
        );
        // The Subject is RFC 2047-encoded when it is not plain ASCII, and a
        // folded encoded-word header never contains a raw newline.
        let subject = data
            .split("\r\n")
            .find(|l| l.starts_with("Subject: "))
            .expect("subject header");
        assert!(subject.contains("=?utf-8?b?"), "{subject}");
        assert!(data.is_ascii(), "{data}");
        // A stable Message-ID for this delivery: stable, and never derived from
        // a destination address.
        let id_line = data
            .split("\r\n")
            .find(|l| l.starts_with("Message-ID: "))
            .expect("message-id header");
        assert!(
            id_line.ends_with("@example.test>"),
            "message id uses the sender domain: {id_line}"
        );
        assert!(!id_line.contains("ops@"), "{id_line}");
        assert!(
            data.contains("Content-Type: text/plain; charset=utf-8"),
            "{data}"
        );
        // Rebuilding the same delivery yields the same Message-ID.
        let again = smtp_text(&cfg, &n, at);
        assert_eq!(
            again.split("\r\n").find(|l| l.starts_with("Message-ID: ")),
            Some(id_line)
        );
        // Different deliveries get different ids.
        let other = Notification::from_event(&app, Event::Crashed, "x", &json!({})).unwrap();
        let other_data = smtp_text(&cfg, &other, at);
        assert_ne!(
            other_data
                .split("\r\n")
                .find(|l| l.starts_with("Message-ID: ")),
            Some(id_line)
        );
    }

    #[test]
    fn a_long_non_ascii_subject_folds_on_character_boundaries() {
        use base64::{Engine, engine::general_purpose::STANDARD as B64};
        let app = "gr\u{fc}\u{df}e-".repeat(20) + "\u{1f600}\u{1f600}";
        let n = Notification::from_event(&app, Event::Crashed, "boom", &json!({})).unwrap();
        let at = db::parse_time("2026-01-05T12:34:56Z").unwrap();
        let data = smtp_text(&smtp_cfg(25, TlsMode::None), &n, at);
        let from = data.find("Subject: ").unwrap() + "Subject: ".len();
        let mut folded = String::new();
        for (i, line) in data[from..].split("\r\n").enumerate() {
            if i > 0 && !line.starts_with(' ') {
                break;
            }
            folded.push_str(line);
        }
        let mut decoded = String::new();
        for word in folded.split(' ').filter(|w| w.starts_with("=?")) {
            assert!(word.len() <= 75, "word too long: {word}");
            let b64 = word.strip_prefix("=?utf-8?b?").unwrap();
            let bytes = B64.decode(b64.strip_suffix("?=").unwrap()).unwrap();
            decoded.push_str(std::str::from_utf8(&bytes).expect("split a character"));
        }
        assert!(decoded.contains(&app), "{decoded}");
    }

    #[test]
    fn smtp_message_refuses_header_injection_before_connecting() {
        let mut cfg = smtp_cfg(25, TlsMode::None);
        cfg.to = vec!["ops@example.test\r\nBcc: leak@example.test".into()];
        let n = Notification::from_event("notes", Event::Crashed, "boom", &json!({})).unwrap();
        let err =
            smtp_message(&cfg, &n, db::parse_time("2026-01-05T12:34:56Z").unwrap()).unwrap_err();
        assert!(
            err.to_string().contains("header injection refused"),
            "{err}"
        );
        let cfg = smtp_cfg(25, TlsMode::None);
        for bad in ["a\r\nb", "a\nb", "a\u{0}b", "\u{e9}\r\nBcc: x@example.test"] {
            let mut n = Notification::from_event("notes", Event::Crashed, "x", &json!({})).unwrap();
            n.app = Some(bad.into());
            assert!(smtp_message(&cfg, &n, db::now()).is_err(), "{bad:?}");
        }
    }

    /// Accept one connection, answer each command from `reply` (`None` hangs
    /// up), and return what `send_smtp` made of it.
    async fn smtp_scripted(
        tls: TlsMode,
        reply: impl Fn(&str) -> Option<&'static str> + Send + 'static,
    ) -> DeliveryError {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            if sock.write_all(b"220 mock\r\n").await.is_err() {
                return;
            }
            let mut data = false;
            loop {
                let line = smtp_line(&mut sock).await;
                if data && line != "." {
                    continue;
                }
                data = line == "DATA";
                let Some(text) = reply(&line) else { return };
                if sock.write_all(text.as_bytes()).await.is_err() {
                    return;
                }
            }
        });
        let n = Notification::from_event("notes", Event::Crashed, "boom", &json!({})).unwrap();
        RealTransport::new()
            .unwrap()
            .send_smtp(&smtp_cfg(port, tls), &n)
            .await
            .unwrap_err()
    }

    /// D48: what may be retried is decided by whether the message could have
    /// been accepted, at every step of the conversation.
    #[tokio::test]
    async fn smtp_failures_are_retried_only_when_nothing_was_accepted() {
        fn ok(line: &str) -> Option<&'static str> {
            Some(match line {
                l if l.starts_with("EHLO") => "250-mock\r\n250 AUTH PLAIN\r\n",
                l if l.starts_with("AUTH") => "235 ok\r\n",
                "DATA" => "354 go\r\n",
                _ => "250 ok\r\n",
            })
        }
        type Reply = fn(&str) -> Option<&'static str>;
        let cases: [(&str, Reply, bool); 8] = [
            (
                "drop at MAIL",
                |l| if l.starts_with("MAIL") { None } else { ok(l) },
                true,
            ),
            (
                "451 at RCPT",
                |l| {
                    if l.starts_with("RCPT") {
                        Some("451 later\r\n")
                    } else {
                        ok(l)
                    }
                },
                true,
            ),
            (
                "550 at RCPT",
                |l| {
                    if l.starts_with("RCPT") {
                        Some("550 no\r\n")
                    } else {
                        ok(l)
                    }
                },
                false,
            ),
            (
                "535 at AUTH",
                |l| {
                    if l.starts_with("AUTH") {
                        Some("535 no\r\n")
                    } else {
                        ok(l)
                    }
                },
                false,
            ),
            (
                "451 after the message",
                |l| {
                    if l == "." {
                        Some("451 later\r\n")
                    } else {
                        ok(l)
                    }
                },
                true,
            ),
            (
                "554 after the message",
                |l| if l == "." { Some("554 no\r\n") } else { ok(l) },
                false,
            ),
            (
                "drop after the message",
                |l| if l == "." { None } else { ok(l) },
                false,
            ),
            (
                "garbage after the message",
                |l| if l == "." { Some("what\r\n") } else { ok(l) },
                false,
            ),
        ];
        for (name, reply, retry) in cases {
            let err = smtp_scripted(TlsMode::None, reply).await;
            assert_eq!(err.retryable(), retry, "{name}: {err:?}");
            let uncertain = name.starts_with("drop after") || name.starts_with("garbage");
            assert_eq!(
                err == DeliveryError::Ambiguous,
                uncertain,
                "{name}: {err:?}"
            );
        }
    }

    #[tokio::test]
    async fn smtp_untrusted_certificate_is_a_tls_failure() {
        for tls in [TlsMode::Tls, TlsMode::StartTls] {
            let (_, server_cfg) = test_pki();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let acceptor = tokio_rustls::TlsAcceptor::from(server_cfg);
            tokio::spawn(async move {
                let (mut sock, _) = listener.accept().await.unwrap();
                if tls == TlsMode::StartTls {
                    sock.write_all(b"220 mock\r\n").await.unwrap();
                    smtp_line(&mut sock).await;
                    sock.write_all(b"250-mock\r\n250 STARTTLS\r\n")
                        .await
                        .unwrap();
                    smtp_line(&mut sock).await;
                    sock.write_all(b"220 go\r\n").await.unwrap();
                }
                let _ = acceptor.accept(sock).await;
            });
            let n = Notification::from_event("notes", Event::Crashed, "x", &json!({})).unwrap();
            let err = RealTransport::new()
                .unwrap()
                .send_smtp(&smtp_cfg(port, tls), &n)
                .await
                .unwrap_err();
            assert_eq!(err, DeliveryError::Tls);
        }
    }

    #[tokio::test]
    async fn smtp_mock_sees_date_message_id_and_a_utf8_body() {
        let msg = Notification::from_event(
            "caf\u{e9}".to_string().as_str(),
            Event::Crashed,
            "\u{fc}mlaut boom \u{1f680}",
            &json!({}),
        )
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            smtp_dialogue(sock, &["AUTH LOGIN"], true).await
        });
        RealTransport::new()
            .unwrap()
            .send_smtp(&smtp_cfg(port, TlsMode::None), &msg)
            .await
            .unwrap();
        let seen = server.await.unwrap();
        let text = seen.join("\n");
        assert!(text.contains("Date: "), "{text}");
        assert!(text.contains("Message-ID: <"), "{text}");
        assert!(text.contains("=?utf-8?b?"), "encoded subject: {text}");
    }

    #[tokio::test]
    async fn smtp_starttls_refused_when_not_advertised() {
        let msg = Notification::from_event("notes", Event::Crashed, "boom", &json!({})).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let _ = smtp_dialogue(sock, &["AUTH LOGIN"], true).await;
        });
        let transport = RealTransport::new().unwrap();
        let err = transport
            .send_smtp(&smtp_cfg(port, TlsMode::StartTls), &msg)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("STARTTLS"), "{err}");
        let _ = server.await;
    }

    // ------------------------------------------------------------ TLS SMTP mocks

    fn test_pki() -> (
        Vec<lettre::transport::smtp::client::Certificate>,
        Arc<rustls::ServerConfig>,
    ) {
        use rcgen::{CertificateParams, IsCa, KeyPair, PKCS_ED25519};
        let ca_key = KeyPair::generate_for(&PKCS_ED25519).unwrap();
        let mut ca_params = CertificateParams::new(vec![]).unwrap();
        ca_params.is_ca = IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let ca = ca_params.self_signed(&ca_key).unwrap();
        let srv_key = KeyPair::generate_for(&PKCS_ED25519).unwrap();
        let srv_params = CertificateParams::new(vec!["127.0.0.1".to_string()]).unwrap();
        let srv = srv_params.signed_by(&srv_key, &ca, &ca_key).unwrap();
        let key = rustls::pki_types::PrivateKeyDer::Pkcs8(
            rustls::pki_types::PrivatePkcs8KeyDer::from(srv_key.serialize_der()),
        );
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let cfg = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![srv.der().clone()], key)
            .unwrap();
        let root = lettre::transport::smtp::client::Certificate::from_der(ca.der().to_vec());
        (vec![root.unwrap()], Arc::new(cfg))
    }

    #[tokio::test]
    async fn smtp_implicit_tls_mock() {
        let (roots, server_cfg) = test_pki();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let acceptor = tokio_rustls::TlsAcceptor::from(server_cfg);
        let server = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let tls = acceptor.accept(sock).await.unwrap();
            smtp_dialogue(tls, &["AUTH LOGIN"], true).await
        });
        let msg =
            Notification::from_event("notes", Event::Crashed, "tls boom", &json!({})).unwrap();
        let transport = RealTransport::new().unwrap().with_extra_roots(roots);
        transport
            .send_smtp(&smtp_cfg(port, TlsMode::Tls), &msg)
            .await
            .unwrap();
        let seen = server.await.unwrap();
        assert!(seen.join("\n").contains("MAIL FROM"));
    }

    #[tokio::test]
    async fn smtp_starttls_upgrade_mock() {
        let (roots, server_cfg) = test_pki();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let acceptor = tokio_rustls::TlsAcceptor::from(server_cfg);
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            sock.write_all(b"220 mock ESMTP\r\n").await.unwrap();
            let mut seen = Vec::new();
            loop {
                let line = smtp_line(&mut sock).await;
                seen.push(line.clone());
                if line.eq_ignore_ascii_case("STARTTLS") {
                    sock.write_all(b"220 go ahead\r\n").await.unwrap();
                    break;
                }
                sock.write_all(b"250-mock\r\n250 STARTTLS\r\n")
                    .await
                    .unwrap();
            }
            let tls = acceptor.accept(sock).await.unwrap();
            let mut rest = smtp_dialogue(tls, &["AUTH LOGIN"], false).await;
            seen.append(&mut rest);
            seen
        });
        let msg =
            Notification::from_event("notes", Event::Crashed, "upgrade boom", &json!({})).unwrap();
        let transport = RealTransport::new().unwrap().with_extra_roots(roots);
        transport
            .send_smtp(&smtp_cfg(port, TlsMode::StartTls), &msg)
            .await
            .unwrap();
        let seen = server.await.unwrap();
        let text = seen.join("\n");
        assert!(text.contains("STARTTLS"), "{text}");
        assert!(text.contains("MAIL FROM"), "{text}");
    }
}
