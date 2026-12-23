//! Host notifications (D41, D134): a fixed list of problems, one short message, three channels.
//!
//! Producers (`Platform::log_event`, the host-floor edge) only ever `try_send` into a bounded
//! queue. A single consumer task applies the per-app `PLATFORM_NOTIFY` toggle and a repeat
//! cooldown, and delivers under a small semaphore with bounded retries (D48). There is no
//! persistent queue, and no error path logs through `log_event` (recursion, I16). Failures go to
//! stderr with sanitised reasons and, for an app's alert, to a `notification.delivery_failed`
//! lifecycle entry.

use crate::{
    crypto::Crypto,
    db::{self, Db},
    error::ApiError,
    events::Event,
    logs::{Level, LogStore},
    mail::Mail,
    platform::Platform,
};
use anyhow::Result;
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize, de::IgnoredAny};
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
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);
/// Longer than host mail's own upstream timeout, so that its reason is the one reported.
const EMAIL_TIMEOUT: Duration = Duration::from_secs(30);
/// The same alert for the same app is sent once in this time.
const COOLDOWN: Duration = Duration::from_secs(600);
/// D48: background delivery makes at most two extra attempts, after these waits and only for
/// a failure worth repeating. The test endpoint makes one attempt.
const RETRY_BACKOFFS: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(4)];

fn backoffs() -> &'static [Duration] {
    BACKOFFS.get_or_init(|| RETRY_BACKOFFS.to_vec()).as_slice()
}

/// Test seam: a shorter wait between attempts for this process. Ignored after the first delivery.
#[doc(hidden)]
pub fn test_set_retry_backoffs(chain: &[Duration]) -> bool {
    BACKOFFS.set(chain.to_vec()).is_ok()
}

static BACKOFFS: std::sync::OnceLock<Vec<Duration>> = std::sync::OnceLock::new();
const MAX_MESSAGE_CHARS: usize = 1000;
const TELEGRAM_API: &str = "https://api.telegram.org";
const AAD: &[u8] = b"host-notifications-v1";

// ------------------------------------------------------------------ message

/// D134: the title and sentence of the alert an event raises, or `None` for an event that is
/// only logged. This is the whole list of what is sent.
fn describe(
    event: Event,
    app: Option<&str>,
    log: &str,
    fields: &Value,
) -> Option<(String, String)> {
    let text = |key: &str| fields.get(key).and_then(Value::as_str);
    let number = |key: &str| fields.get(key).and_then(Value::as_u64);
    let bytes = |key: &str| number(key).map_or_else(|| "?".to_string(), human_bytes);
    let version = text("version").unwrap_or("?");
    let due = text("due_at").map_or_else(|| "now".to_string(), |t| format!("at {}", when(t)));
    let (title, message) = match event {
        Event::Crashed => (
            "App crashed",
            format!(
                "It stopped on its own after {} s ({}). See its logs.",
                number("uptime_seconds").unwrap_or(0),
                text("status").unwrap_or("unknown reason"),
            ),
        ),
        // The deploy's own alert covers a start that belongs to it.
        Event::StartFailed if matches!(text("reason"), Some("activation" | "rollback")) => {
            return None;
        }
        Event::StartFailed => (
            "App failed to start",
            format!("Version {version} didn't start. See its logs."),
        ),
        // A deploy stopped by its backup is reported as the failed backup.
        Event::ActivationFailed if text("stage") == Some("snapshot") => return None,
        Event::ActivationFailed => (
            "Deployment failed",
            match text("outcome") {
                Some("reverted") => format!(
                    "Version {version} didn't start. The previous version is running again."
                ),
                Some("revert_failed") => format!(
                    "Version {version} didn't start, and the previous version didn't either. The app is down."
                ),
                _ => format!("Version {version} didn't start. The app is down."),
            },
        ),
        Event::ResourceLimitExceeded => (
            "Memory limit reached",
            format!(
                "It reached its {} memory limit and was stopped. It can start again in a moment.",
                bytes("limit_bytes")
            ),
        ),
        Event::StorageAllowanceExceeded => (
            "Storage limit reached",
            format!(
                "It uses {} of its {} storage allowance and was stopped.",
                bytes("total_bytes"),
                bytes("allowance_bytes")
            ),
        ),
        Event::StorageFloorCrossed => (
            "Low disk space",
            format!(
                "{} is free, below the {} that must stay free. Uploads and deploys are refused until there is more.",
                bytes("free_bytes"),
                bytes("floor_bytes")
            ),
        ),
        Event::BackupFailed => (
            if text("outcome") == Some("skipped") {
                "Backup skipped"
            } else {
                "Backup failed"
            },
            sentence(log),
        ),
        Event::CronWakeMissed => (
            "Scheduled job missed",
            format!("The app was not ready for a job due {due}. PocketBase does not run it later."),
        ),
        Event::CronWakeFailed => (
            "Scheduled job at risk",
            format!("The app didn't start for a job due {due}, so the job may not run."),
        ),
        _ => return None,
    };
    Some((
        match app {
            Some(app) => format!("{title}: {app}"),
            None => title.to_string(),
        },
        message,
    ))
}

/// A log line as a sentence: a capital and a full stop.
fn sentence(line: &str) -> String {
    let mut chars = line.trim_end_matches('.').chars();
    match chars.next() {
        Some(first) => format!("{}{}.", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

/// `2026-12-24T10:12:33Z` as `2026-12-24 10:12 UTC`.
fn when(rfc3339: &str) -> String {
    match (rfc3339.get(..10), rfc3339.get(11..16)) {
        (Some(date), Some(time)) => format!("{date} {time} UTC"),
        _ => rfc3339.to_string(),
    }
}

fn human_bytes(n: u64) -> String {
    let n = n as f64;
    if n >= 1073741824.0 {
        format!("{:.1} GB", n / 1073741824.0)
    } else {
        format!("{:.0} MB", n / 1048576.0)
    }
}

/// One alert, in the words every channel sends.
#[derive(Clone, Debug)]
pub struct Notification {
    /// The D34 event name, or `test`.
    pub event: String,
    pub app: Option<String>,
    pub title: String,
    pub message: String,
    /// RFC 3339, UTC.
    pub at: String,
    /// D48: the same for every attempt, so that a repeated email keeps its `Message-ID`.
    pub id: String,
}

impl Notification {
    fn new(event: &str, app: Option<&str>, title: String, message: &str) -> Notification {
        Notification {
            event: event.to_string(),
            app: app.map(str::to_string),
            title,
            message: truncate(message, MAX_MESSAGE_CHARS),
            at: db::now_string(),
            id: crate::crypto::random_hex::<12>(),
        }
    }

    /// The alert for one event, if it is on the list. `log` is the event's own log line.
    pub fn from_event(
        app: Option<&str>,
        event: Event,
        log: &str,
        fields: &Value,
    ) -> Option<Notification> {
        let (title, message) = describe(event, app, log, fields)?;
        Some(Notification::new(event.as_str(), app, title, &message))
    }

    pub fn test_message() -> Notification {
        Notification::new(
            "test",
            None,
            "Test notification".to_string(),
            "Alerts from this server reach you here. Nothing is wrong.",
        )
    }

    /// The message below the title: the sentence, then the time.
    pub fn body(&self) -> String {
        format!("{}\n{}", self.message, when(&self.at))
    }

    pub fn webhook_json(&self) -> Value {
        json!({
            "event": self.event,
            "app": self.app,
            "time": self.at,
            "title": self.title,
            "message": self.message,
            "text": format!("{}\n{}", self.title, self.body()),
        })
    }

    pub fn telegram_html(&self) -> String {
        let escape = |s: &str| {
            s.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        };
        format!("<b>{}</b>\n{}", escape(&self.title), escape(&self.body()))
    }
}

fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(3)).collect();
    out.push_str("...");
    out
}

// ------------------------------------------------------------------ config

#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize)]
pub struct WebhookCfg {
    pub url: String,
    pub headers: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TelegramCfg {
    pub bot_token: String,
    pub chat_id: String,
}

/// Recipients only: host mail (D108) is the sender.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EmailCfg {
    pub to: Vec<String>,
}

/// D134: something an older version stored that alerts no longer use. Reported until the operator
/// saves that channel again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Retired {
    /// A mail server of its own for alerts: email alerts are off until recipients are entered.
    Smtp,
    /// A body template or the ntfy preset: the webhook now receives the standard message.
    WebhookFormat,
}

#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(from = "Stored")]
pub struct NotificationConfig {
    pub webhook: Option<WebhookCfg>,
    pub telegram: Option<TelegramCfg>,
    pub email: Option<EmailCfg>,
    pub retired: Vec<Retired>,
}

/// The stored shape, including what versions before D134 wrote.
#[derive(Deserialize)]
struct Stored {
    #[serde(default)]
    webhook: Option<StoredWebhook>,
    #[serde(default)]
    telegram: Option<TelegramCfg>,
    #[serde(default)]
    email: Option<EmailCfg>,
    #[serde(default)]
    retired: Vec<Retired>,
    #[serde(default)]
    smtp: Option<IgnoredAny>,
}
#[derive(Deserialize)]
struct StoredWebhook {
    url: String,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default)]
    preset: String,
    #[serde(default)]
    body_template: String,
}

impl From<Stored> for NotificationConfig {
    fn from(s: Stored) -> NotificationConfig {
        let mut retired = s.retired;
        if s.smtp.is_some() {
            retired.push(Retired::Smtp);
        }
        if let Some(w) = &s.webhook
            && (w.preset == "ntfy" || !w.body_template.trim().is_empty())
        {
            retired.push(Retired::WebhookFormat);
        }
        NotificationConfig {
            webhook: s.webhook.map(|w| WebhookCfg {
                url: w.url,
                headers: w.headers,
            }),
            telegram: s.telegram,
            email: s.email,
            retired,
        }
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

/// The masked read shape (D41): a stored credential reads as `null`, and `null` sent back
/// keeps it.
pub fn masked_json(cfg: &NotificationConfig) -> Value {
    json!({
        "webhook": cfg.webhook.as_ref().map(|w| json!({
            "url": w.url,
            "headers": if w.headers.is_empty() { json!({}) } else { Value::Null },
        })),
        "telegram": cfg.telegram.as_ref().map(|t| json!({
            "bot_token": Value::Null,
            "chat_id": t.chat_id,
        })),
        "email": cfg.email,
        "retired": cfg.retired,
    })
}

// ------------------------------------------------------------------ errors

/// A delivery failure that is safe to log and return: our own words and numeric codes, never
/// transport error text, which can hold a URL and so the Telegram bot token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeliveryError {
    Timeout,
    Connect,
    Http(u16),
    Rejected(String),
    /// Worth another attempt: the receiver was unreachable or asked to try later.
    Transient(String),
    NotConfigured,
}
impl DeliveryError {
    /// D48: a failed connection, HTTP 429 or 5xx, or a temporary mail failure. A timeout is not
    /// repeated: the receiver may have the message.
    fn retryable(&self) -> bool {
        match self {
            DeliveryError::Connect | DeliveryError::Transient(_) => true,
            DeliveryError::Http(code) => *code == 429 || *code >= 500,
            _ => false,
        }
    }
}
impl std::fmt::Display for DeliveryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DeliveryError::Timeout => write!(f, "timed out"),
            DeliveryError::Connect => write!(f, "connection failed"),
            DeliveryError::Http(code) => write!(f, "the receiver replied HTTP {code}"),
            DeliveryError::Rejected(why) | DeliveryError::Transient(why) => write!(f, "{why}"),
            DeliveryError::NotConfigured => write!(f, "not set up"),
        }
    }
}
impl std::error::Error for DeliveryError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Channel {
    Webhook,
    Telegram,
    Email,
}
impl Channel {
    pub const ALL: [Channel; 3] = [Channel::Webhook, Channel::Telegram, Channel::Email];
    pub fn as_str(self) -> &'static str {
        match self {
            Channel::Webhook => "webhook",
            Channel::Telegram => "telegram",
            Channel::Email => "email",
        }
    }
    pub fn parse(s: &str) -> Option<Channel> {
        Channel::ALL.into_iter().find(|c| c.as_str() == s)
    }
    fn configured(self, cfg: &NotificationConfig) -> bool {
        match self {
            Channel::Webhook => cfg.webhook.is_some(),
            Channel::Telegram => cfg.telegram.is_some(),
            Channel::Email => cfg.email.is_some(),
        }
    }
}

// ------------------------------------------------------------------ merge + validate (D41)

fn bad(msg: &str) -> ApiError {
    ApiError::bad_request(msg.to_string())
}
fn invalid(field: &str, msg: &str) -> ApiError {
    ApiError::validation(msg.to_string()).details(json!({"field": field}))
}

fn check_known(obj: &Map<String, Value>, allowed: &[&str], what: &str) -> Result<(), ApiError> {
    if let Some(k) = obj.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(bad(&format!("unknown field {k:?} in {what}")));
    }
    Ok(())
}

/// A required string field: null is a validation error, any other type a bad request.
fn string(v: &Value, field: &str) -> Result<String, ApiError> {
    match v {
        Value::String(s) => Ok(s.clone()),
        Value::Null => Err(invalid(field, "must not be null")),
        _ => Err(bad(&format!("{field} must be a string"))),
    }
}

/// The fields of one channel in a PATCH: `None` when it is absent, `Some(None)` to remove it.
#[allow(clippy::type_complexity)]
fn channel<'a>(
    patch: &'a Map<String, Value>,
    name: &str,
    fields: &[&str],
) -> Result<Option<Option<&'a Map<String, Value>>>, ApiError> {
    match patch.get(name) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(Value::Object(m)) => {
            check_known(m, fields, name)?;
            Ok(Some(Some(m)))
        }
        Some(_) => Err(bad(&format!("{name} must be an object or null"))),
    }
}

/// Merge a PATCH body into the stored settings (D41). Shape errors are 400; the merged result is
/// judged by `validate`.
pub fn merge(cur: &mut NotificationConfig, patch: &Value) -> Result<(), ApiError> {
    let obj = patch
        .as_object()
        .ok_or_else(|| bad("notification settings must be an object"))?;
    check_known(
        obj,
        // The last two are read-only: a read body can be sent back unchanged.
        &["webhook", "telegram", "email", "delivery", "retired"],
        "notification settings",
    )?;
    if let Some(change) = channel(obj, "webhook", &["url", "headers"])? {
        cur.retired.retain(|r| *r != Retired::WebhookFormat);
        cur.webhook = match change {
            None => None,
            Some(m) => {
                let mut w = cur.webhook.take().unwrap_or_default();
                if let Some(v) = m.get("url") {
                    w.url = string(v, "webhook.url")?;
                }
                match m.get("headers") {
                    None | Some(Value::Null) => {}
                    Some(Value::Object(h)) => {
                        w.headers = h
                            .iter()
                            .map(|(name, v)| {
                                let value = v
                                    .as_str()
                                    .ok_or_else(|| bad("webhook header values must be strings"))?;
                                Ok((name.clone(), value.to_string()))
                            })
                            .collect::<Result<_, ApiError>>()?;
                    }
                    Some(_) => return Err(bad("webhook.headers must be an object")),
                }
                Some(w)
            }
        };
    }
    if let Some(change) = channel(obj, "telegram", &["bot_token", "chat_id"])? {
        cur.telegram = match change {
            None => None,
            Some(m) => {
                let mut t = cur.telegram.take().unwrap_or_default();
                match m.get("bot_token") {
                    None | Some(Value::Null) => {}
                    Some(v) => t.bot_token = string(v, "telegram.bot_token")?,
                }
                if let Some(v) = m.get("chat_id") {
                    t.chat_id = string(v, "telegram.chat_id")?;
                }
                Some(t)
            }
        };
    }
    if let Some(change) = channel(obj, "email", &["to"])? {
        cur.retired.retain(|r| *r != Retired::Smtp);
        cur.email = match change {
            None => None,
            Some(m) => {
                let mut e = cur.email.take().unwrap_or_default();
                match m.get("to") {
                    None => {}
                    Some(Value::Array(items)) => {
                        e.to = items
                            .iter()
                            .map(|v| string(v, "email.to"))
                            .collect::<Result<_, _>>()?;
                    }
                    Some(_) => return Err(bad("email.to must be an array")),
                }
                Some(e)
            }
        };
    }
    Ok(())
}

fn is_loopback_host(host: &str) -> bool {
    host == "localhost" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// A webhook URL: http(s), a host, no credentials or fragment, and http only to loopback (D41).
fn validate_url(raw: &str) -> Result<(), ApiError> {
    let wrong = |why: &str| Err(invalid("webhook.url", why));
    if raw.len() > 2048 {
        return wrong("url is too long");
    }
    let Ok(url) = reqwest::Url::parse(raw) else {
        return wrong("not a valid url");
    };
    if !matches!(url.scheme(), "http" | "https") {
        return wrong("url scheme must be http or https");
    }
    let Some(host) = url.host_str() else {
        return wrong("url must have a host");
    };
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        return wrong("url must not contain credentials or a fragment");
    }
    if url.scheme() == "http" && !is_loopback_host(host) {
        return wrong("http targets are only allowed for loopback hosts");
    }
    Ok(())
}

/// Validate the merged settings as one unit (D41).
pub fn validate(cfg: &NotificationConfig) -> Result<(), ApiError> {
    if let Some(w) = &cfg.webhook {
        validate_url(&w.url)?;
        if w.headers.len() > 32 {
            return Err(invalid("webhook.headers", "at most 32 headers"));
        }
        let mut total = 0;
        for (name, value) in &w.headers {
            if reqwest::header::HeaderName::from_bytes(name.as_bytes()).is_err() {
                return Err(invalid("webhook.headers", "invalid header name"));
            }
            if value.len() > 2048 || reqwest::header::HeaderValue::from_str(value).is_err() {
                return Err(invalid("webhook.headers", "invalid header value"));
            }
            total += name.len() + value.len();
        }
        if total > 8192 {
            return Err(invalid("webhook.headers", "headers are too large"));
        }
    }
    if let Some(t) = &cfg.telegram {
        let token_ok = t.bot_token.split_once(':').is_some_and(|(id, rest)| {
            !id.is_empty()
                && id.bytes().all(|b| b.is_ascii_digit())
                && rest.len() >= 20
                && t.bot_token.len() <= 256
                && rest
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        });
        if !token_ok {
            return Err(invalid("telegram.bot_token", "not a bot token"));
        }
        let chat_ok = !t.chat_id.is_empty()
            && t.chat_id.len() <= 64
            && t.chat_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'@'));
        if !chat_ok {
            return Err(invalid("telegram.chat_id", "invalid chat id"));
        }
    }
    if let Some(e) = &cfg.email
        && (e.to.is_empty()
            || e.to.len() > 10
            || e.to.iter().any(|a| crate::validate::email(a).is_err()))
    {
        return Err(invalid(
            "email.to",
            "recipients must be 1 to 10 valid addresses",
        ));
    }
    Ok(())
}

// ------------------------------------------------------------------ transport

/// The delivery seam (mirrors `Provision`): the real transport in production, recording fakes in
/// tests. Built-in channels only; this is not a plugin framework (spec §6).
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
    fn send_email<'a>(
        &'a self,
        cfg: &'a EmailCfg,
        msg: &'a Notification,
    ) -> BoxFuture<'a, Result<(), DeliveryError>>;
}

/// One bounded attempt on one channel.
async fn attempt(
    t: &dyn Transport,
    cfg: &NotificationConfig,
    channel: Channel,
    msg: &Notification,
) -> Result<(), DeliveryError> {
    let sending = match channel {
        Channel::Webhook => cfg.webhook.as_ref().map(|w| t.send_webhook(w, msg)),
        Channel::Telegram => cfg.telegram.as_ref().map(|c| t.send_telegram(c, msg)),
        Channel::Email => cfg.email.as_ref().map(|e| t.send_email(e, msg)),
    };
    let limit = match channel {
        Channel::Email => EMAIL_TIMEOUT,
        _ => HTTP_TIMEOUT,
    };
    match tokio::time::timeout(limit, sending.ok_or(DeliveryError::NotConfigured)?).await {
        Ok(result) => result,
        Err(_) => Err(DeliveryError::Timeout),
    }
}

pub struct RealTransport {
    http: reqwest::Client,
    mail: Arc<Mail>,
    telegram: String,
}

impl RealTransport {
    pub fn new(mail: Arc<Mail>) -> Result<RealTransport> {
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(HTTP_TIMEOUT)
            .pool_max_idle_per_host(0)
            .retry(reqwest::retry::never())
            .build()?;
        Ok(RealTransport {
            http,
            mail,
            telegram: TELEGRAM_API.to_string(),
        })
    }

    /// Test seam: a local stand-in for Telegram's API.
    #[doc(hidden)]
    pub fn with_telegram_api(mut self, base: &str) -> RealTransport {
        self.telegram = base.to_string();
        self
    }
}

fn http_error(e: reqwest::Error) -> DeliveryError {
    if e.is_connect() {
        DeliveryError::Connect
    } else if e.is_timeout() {
        DeliveryError::Timeout
    } else {
        DeliveryError::Rejected("the request failed".to_string())
    }
}

impl Transport for RealTransport {
    fn send_webhook<'a>(
        &'a self,
        cfg: &'a WebhookCfg,
        msg: &'a Notification,
    ) -> BoxFuture<'a, Result<(), DeliveryError>> {
        Box::pin(async move {
            let mut req = self.http.post(&cfg.url).json(&msg.webhook_json());
            for (name, value) in &cfg.headers {
                req = req.header(name, value);
            }
            let status = req.send().await.map_err(http_error)?.status();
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
            let resp = self
                .http
                .post(format!(
                    "{}/bot{}/sendMessage",
                    self.telegram, cfg.bot_token
                ))
                .json(&json!({
                    "chat_id": cfg.chat_id,
                    "text": msg.telegram_html(),
                    "parse_mode": "HTML",
                    "disable_web_page_preview": true,
                }))
                .send()
                .await
                .map_err(http_error)?;
            let status = resp.status().as_u16();
            let body: Value = resp.json().await.unwrap_or(Value::Null);
            if status == 200 && body["ok"] == json!(true) {
                return Ok(());
            }
            let code = body["error_code"].as_u64().unwrap_or(status.into());
            let why = match code {
                400 => "Telegram refused the message (error 400): check the chat ID, and that the bot is in that chat".to_string(),
                401 | 404 => format!("Telegram refused the bot token (error {code})"),
                403 => "Telegram refused the message (error 403): the bot was blocked, or never started, by that chat".to_string(),
                code => format!("Telegram error {code}"),
            };
            Err(if code == 429 || code >= 500 {
                DeliveryError::Transient(why)
            } else {
                DeliveryError::Rejected(why)
            })
        })
    }

    fn send_email<'a>(
        &'a self,
        cfg: &'a EmailCfg,
        msg: &'a Notification,
    ) -> BoxFuture<'a, Result<(), DeliveryError>> {
        Box::pin(async move {
            match self
                .mail
                .send_text(cfg.to.clone(), &msg.title, msg.body(), &msg.id)
                .await
            {
                None => Err(DeliveryError::Rejected("host mail is not set up".into())),
                Some(Ok(())) => Ok(()),
                Some(Err(e)) if e.temporary() => Err(DeliveryError::Transient(e.reason().into())),
                Some(Err(e)) => Err(DeliveryError::Rejected(e.reason().into())),
            }
        })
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
    /// When each (channel, title) was last sent; a title names the problem and the app.
    cooldown: Mutex<HashMap<(Channel, String), Instant>>,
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
        let res = self
            .db
            .run(
                move |c| -> std::result::Result<Option<(NotificationConfig, bool)>, String> {
                    let cfg = load_config(c, &crypto)?;
                    let allow = match &app {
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
        let key = (channel, n.title.clone());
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
            "notification delivery failed: channel={} event={} app={} attempts={attempts}: {err}",
            channel.as_str(),
            n.event,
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
                    "alert": n.event,
                    "attempts": attempts,
                }),
            );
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
            match attempt(self.handle.transport().as_ref(), cfg, channel, n).await {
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
        for channel in Channel::ALL {
            if !channel.configured(&cfg) {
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
                        &DeliveryError::Rejected("too many alerts at once".into()),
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
        let no_sender = patch.get("email").is_some_and(|e| !e.is_null()) && !self.mail.configured();
        let crypto = self.crypto.clone();
        let cfg = self
            .db
            .run(
                move |c| -> std::result::Result<NotificationConfig, ApiError> {
                    let mut cur = load_config(c, &crypto)
                        .map_err(|e| ApiError::internal("notification settings", e))?;
                    merge(&mut cur, &patch)?;
                    validate(&cur)?;
                    if no_sender {
                        return Err(invalid(
                            "email",
                            "set up host mail first: email alerts are sent through it",
                        ));
                    }
                    let bytes = serde_json::to_vec(&cur)
                        .map_err(|e| ApiError::internal("notification settings", e))?;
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
        if !channel.configured(&cfg) {
            return Err(invalid("channel", "notification channel is not configured"));
        }
        let msg = Notification::test_message();
        let result = attempt(self.notify.transport().as_ref(), &cfg, channel, &msg).await;
        Ok(json!({
            "channel": channel.as_str(),
            "delivered": result.is_ok(),
            "error": result.err().map(|e| e.to_string()),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// D134: the whole list. An event that is not here is only logged.
    #[test]
    fn only_problems_raise_an_alert_and_each_reads_as_a_sentence() {
        let fields = json!({
            "version": "2.1.0", "outcome": "reverted", "due_at": "2026-12-24T10:15:00Z",
            "limit_bytes": 268435456u64, "total_bytes": 3221225472u64, "allowance_bytes": 2147483648u64,
            "free_bytes": 524288000u64, "floor_bytes": 1073741824u64,
            "uptime_seconds": 42, "status": "exit status: 2",
        });
        let log = "scheduled backup failed: the data filesystem is out of space";
        let sent: Vec<(Event, String, String)> = Event::ALL
            .into_iter()
            .filter_map(|e| describe(e, Some("notes"), log, &fields).map(|(t, m)| (e, t, m)))
            .collect();
        let expected = [
            (
                Event::StartFailed,
                "App failed to start: notes",
                "Version 2.1.0 didn't start. See its logs.",
            ),
            (
                Event::Crashed,
                "App crashed: notes",
                "It stopped on its own after 42 s (exit status: 2). See its logs.",
            ),
            (
                Event::ActivationFailed,
                "Deployment failed: notes",
                "Version 2.1.0 didn't start. The previous version is running again.",
            ),
            (
                Event::StorageAllowanceExceeded,
                "Storage limit reached: notes",
                "It uses 3.0 GB of its 2.0 GB storage allowance and was stopped.",
            ),
            (
                Event::StorageFloorCrossed,
                "Low disk space: notes",
                "500 MB is free, below the 1.0 GB that must stay free. Uploads and deploys are refused until there is more.",
            ),
            (
                Event::ResourceLimitExceeded,
                "Memory limit reached: notes",
                "It reached its 256 MB memory limit and was stopped. It can start again in a moment.",
            ),
            (
                Event::CronWakeFailed,
                "Scheduled job at risk: notes",
                "The app didn't start for a job due at 2026-12-24 10:15 UTC, so the job may not run.",
            ),
            (
                Event::CronWakeMissed,
                "Scheduled job missed: notes",
                "The app was not ready for a job due at 2026-12-24 10:15 UTC. PocketBase does not run it later.",
            ),
            (
                Event::BackupFailed,
                "Backup failed: notes",
                "Scheduled backup failed: the data filesystem is out of space.",
            ),
        ];
        assert_eq!(sent.len(), expected.len(), "{sent:?}");
        for (got, want) in sent.iter().zip(expected) {
            assert_eq!((got.0, got.1.as_str(), got.2.as_str()), want);
        }
    }

    #[test]
    fn one_failure_raises_one_alert() {
        let at = |event, fields: Value| describe(event, Some("notes"), "x", &fields);
        // A deploy's own start failure is told by the deploy; its failed backup by the backup.
        assert_eq!(
            at(Event::StartFailed, json!({"reason": "activation"})),
            None
        );
        assert_eq!(at(Event::StartFailed, json!({"reason": "rollback"})), None);
        assert!(at(Event::StartFailed, json!({"reason": "request"})).is_some());
        assert_eq!(
            at(Event::ActivationFailed, json!({"stage": "snapshot"})),
            None
        );
        let down = at(
            Event::ActivationFailed,
            json!({"outcome": "revert_failed", "version": "2"}),
        );
        assert!(down.unwrap().1.contains("The app is down."));
        let (title, _) = at(Event::BackupFailed, json!({"outcome": "skipped"})).unwrap();
        assert_eq!(title, "Backup skipped: notes");
    }

    #[test]
    fn messages_are_bounded_and_escaped_for_telegram() {
        let long = format!("<script>&{}", "x".repeat(5000));
        let n = Notification::from_event(Some("notes"), Event::BackupFailed, &long, &json!({}))
            .unwrap();
        assert_eq!(n.message.chars().count(), MAX_MESSAGE_CHARS);
        let html = n.telegram_html();
        assert!(
            html.starts_with("<b>Backup failed: notes</b>\n&lt;script&gt;&amp;"),
            "{html}"
        );
        assert!(html.chars().count() < 4096);
        assert!(n.body().ends_with(" UTC"));
    }
}
