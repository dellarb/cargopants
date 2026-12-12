//! Phase 6 notifications (D41): sealed host settings, masking, merge
//! semantics, the per-app toggle, consumer filtering/cooldown/failure
//! logging, and the test endpoint against loopback mocks only. Synthetic
//! events are recorded by a fake transport; the only real sockets are
//! loopback listeners started by these tests. No real messages are sent.

mod common;

use common::{BOOTSTRAP, Harness};
use futures_util::future::BoxFuture;
use platform_gateway::{
    db,
    events::Event,
    logs::Level,
    naming::PLATFORM_DB_FILE,
    notify::{DeliveryError, Notification, TelegramCfg, Transport, WebhookCfg},
};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const MARKER_TOKEN: &str = "123456789:AAmarkerTokenForIntegrationTests1";
const MARKER_PASS: &str = "marker-smtp-password-9";
const MARKER_HEADER: &str = "marker-header-secret-9";

fn code(b: &Value) -> &str {
    b["error"]["code"].as_str().unwrap_or("")
}

async fn patch_notif(h: &Harness, body: Value) -> (axum::http::StatusCode, Value) {
    h.send(
        "PATCH",
        "/api/v1/host/notifications",
        "/api/v1/host/notifications",
        BOOTSTRAP,
        body,
    )
    .await
}

async fn get_notif(h: &Harness) -> Value {
    let (s, b) = h
        .get(
            "/api/v1/host/notifications",
            "/api/v1/host/notifications",
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(s, axum::http::StatusCode::OK, "{b}");
    b
}

fn full_config(webhook_url: &str, telegram_base: &str) -> Value {
    json!({
        "events": ["crash", "resource_breach", "activation_failed", "low_storage"],
        "webhook": {
            "url": webhook_url, "preset": "custom",
            "headers": {"Authorization": MARKER_HEADER},
            "body_template": "{\"m\": \"{{message}}\"}"
        },
        "telegram": {"bot_token": MARKER_TOKEN, "chat_id": "-42", "api_base": telegram_base},
        "smtp": {
            "host": "mail.example.test", "port": 587,
            "username": "platform@example.test", "password": MARKER_PASS,
            "from": "platform@example.test", "to": ["ops@example.test"], "tls": "starttls"
        }
    })
}

#[derive(Default)]
struct Recording {
    sent: Mutex<Vec<(String, String, String)>>, // channel, category, app
    fail: AtomicBool,
}

impl Recording {
    fn count(&self) -> usize {
        self.sent.lock().unwrap().len()
    }
    async fn wait_count(&self, want: usize) -> bool {
        for _ in 0..60 {
            if self.count() >= want {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        self.count() >= want
    }
}

impl Transport for Recording {
    fn send_webhook<'a>(
        &'a self,
        _cfg: &'a WebhookCfg,
        msg: &'a Notification,
    ) -> BoxFuture<'a, Result<(), DeliveryError>> {
        Box::pin(async move {
            self.sent.lock().unwrap().push((
                "webhook".into(),
                msg.category.as_str().into(),
                msg.app.clone().unwrap_or_default(),
            ));
            if self.fail.load(Ordering::Relaxed) {
                Err(DeliveryError::Timeout)
            } else {
                Ok(())
            }
        })
    }
    fn send_telegram<'a>(
        &'a self,
        _cfg: &'a TelegramCfg,
        msg: &'a Notification,
    ) -> BoxFuture<'a, Result<(), DeliveryError>> {
        Box::pin(async move {
            self.sent.lock().unwrap().push((
                "telegram".into(),
                msg.category.as_str().into(),
                msg.app.clone().unwrap_or_default(),
            ));
            if self.fail.load(Ordering::Relaxed) {
                Err(DeliveryError::Timeout)
            } else {
                Ok(())
            }
        })
    }
    fn send_smtp<'a>(
        &'a self,
        _cfg: &'a platform_gateway::notify::SmtpCfg,
        msg: &'a Notification,
    ) -> BoxFuture<'a, Result<(), DeliveryError>> {
        Box::pin(async move {
            self.sent.lock().unwrap().push((
                "smtp".into(),
                msg.category.as_str().into(),
                msg.app.clone().unwrap_or_default(),
            ));
            if self.fail.load(Ordering::Relaxed) {
                Err(DeliveryError::Timeout)
            } else {
                Ok(())
            }
        })
    }
}

#[tokio::test]
async fn settings_are_masked_sealed_and_round_trip() {
    let h = Harness::new().await;
    let b = get_notif(&h).await;
    assert_eq!(b["events"], json!([]));
    assert_eq!(b["webhook"], Value::Null);
    assert_eq!(b["telegram"], Value::Null);
    assert_eq!(b["smtp"], Value::Null);

    let (s, b) = patch_notif(
        &h,
        full_config("https://hooks.example.test/x", "https://api.telegram.org"),
    )
    .await;
    assert_eq!(s, axum::http::StatusCode::OK, "{b}");
    let text = b.to_string();
    for marker in [MARKER_TOKEN, MARKER_PASS, MARKER_HEADER] {
        assert!(!text.contains(marker), "PATCH response leaked a credential");
    }
    assert_eq!(b["telegram"]["bot_token"], Value::Null);
    assert_eq!(b["smtp"]["password"], Value::Null);
    assert_eq!(b["webhook"]["headers"], Value::Null);

    // The masked body patched back unchanged preserves every credential.
    let (s, b2) = patch_notif(&h, b.clone()).await;
    assert_eq!(s, axum::http::StatusCode::OK, "{b2}");
    assert_eq!(b2, b);

    // D48: the read also reports bounded delivery health counters and never
    // a payload, address, URL or credential.
    let health = get_notif(&h).await;
    let delivery = &health["delivery"];
    assert_eq!(delivery["queue_capacity"], json!(256), "{health}");
    assert_eq!(delivery["concurrency"], json!(4), "{health}");
    assert_eq!(delivery["max_attempts_per_channel"], json!(3), "{health}");
    assert!(delivery["dropped"].is_u64(), "{health}");
    assert!(delivery["failed"].is_u64(), "{health}");
    // Only the health counters are checked here: the rest of the body is the
    // masked settings, which legitimately carry the configured URL and
    // addresses (but never a credential).
    let text = delivery.to_string();
    for marker in [
        MARKER_TOKEN,
        MARKER_PASS,
        MARKER_HEADER,
        "hooks.example.test",
        "ops@example.test",
        "synthetic",
    ] {
        assert!(!text.contains(marker), "delivery health leaked {marker}");
    }

    // Stored sealed: no plaintext credential in the DB or its WAL.
    let sealed = h.p.db.run(|c| db::notification_sealed(c).unwrap()).await;
    assert!(sealed.is_some_and(|v| v.len() > 40), "sealed blob stored");
    let mut bytes = std::fs::read(h.dir.path().join(PLATFORM_DB_FILE)).unwrap_or_default();
    if let Ok(wal) = std::fs::read(h.dir.path().join(format!("{PLATFORM_DB_FILE}-wal"))) {
        bytes.extend(wal);
    }
    let hay = String::from_utf8_lossy(&bytes);
    for marker in [MARKER_TOKEN, MARKER_PASS, MARKER_HEADER] {
        assert!(!hay.contains(marker), "plaintext credential in platform DB");
    }
}

#[tokio::test]
async fn settings_auth_and_validation() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    // Anonymous: 401. App key: 403 forbidden_scope.
    let (s, _, b) = h
        .api(
            "GET",
            "/api/v1/host/notifications",
            "/api/v1/host/notifications",
            None,
            None,
        )
        .await;
    assert_eq!(s, axum::http::StatusCode::UNAUTHORIZED, "{b}");
    h.create_app("notes").await;
    let akey = h.app_key("notes").await;
    let (s, b) = h
        .get(
            "/api/v1/host/notifications",
            "/api/v1/host/notifications",
            Some(&akey),
        )
        .await;
    assert_eq!(
        (s, code(&b)),
        (axum::http::StatusCode::FORBIDDEN, "forbidden_scope")
    );

    // Shape errors are 400, semantic errors 422 with a field.
    let (s, b) = patch_notif(&h, json!({"bogus": 1})).await;
    assert_eq!(
        (s, code(&b)),
        (axum::http::StatusCode::BAD_REQUEST, "bad_request")
    );
    let (s, b) = patch_notif(&h, json!({"events": ["bogus"]})).await;
    assert_eq!(
        (s, code(&b)),
        (
            axum::http::StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed"
        )
    );
    assert_eq!(b["error"]["details"]["field"], "events");
    let (s, b) = patch_notif(
        &h,
        json!({"webhook": {"url": "http://hooks.example.test/x"}}),
    )
    .await;
    assert_eq!(s, axum::http::StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    let (s, b) = patch_notif(&h, json!({"smtp": {"port": 70000}})).await;
    assert_eq!(s, axum::http::StatusCode::UNPROCESSABLE_ENTITY, "{b}");

    // Test endpoint: unknown channel and unconfigured channel.
    let (s, b) = h
        .send(
            "POST",
            "/api/v1/host/notifications/test",
            "/api/v1/host/notifications/test",
            BOOTSTRAP,
            json!({"channel": "pigeon"}),
        )
        .await;
    assert_eq!(s, axum::http::StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    let (s, b) = h
        .send(
            "POST",
            "/api/v1/host/notifications/test",
            "/api/v1/host/notifications/test",
            BOOTSTRAP,
            json!({"channel": "telegram"}),
        )
        .await;
    assert_eq!(
        (s, code(&b)),
        (
            axum::http::StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed"
        )
    );
}

#[tokio::test]
async fn platform_notify_toggle_is_host_only_on_by_default() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    h.create_app("notes").await;
    let vars = "/api/v1/apps/{id}/variables";
    let url = "/api/v1/apps/notes/variables";
    let (_, b) = h.get(vars, url, Some(BOOTSTRAP)).await;
    let row = b["variables"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["name"] == "PLATFORM_NOTIFY")
        .expect("PLATFORM_NOTIFY listed");
    assert_eq!(row["value"], "on");
    assert_eq!(row["reserved"], true);

    let patch = |value: Value| {
        let h = &h;
        async move {
            h.send(
                "PATCH",
                vars,
                url,
                BOOTSTRAP,
                json!({"variables": {"PLATFORM_NOTIFY": value}}),
            )
            .await
        }
    };
    let (s, b) = patch(json!({"value": "off"})).await;
    assert_eq!(s, axum::http::StatusCode::OK, "{b}");
    let (s, b) = patch(json!({"value": "1"})).await;
    assert_eq!(
        (s, code(&b)),
        (
            axum::http::StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed"
        )
    );
    let (s, b) = patch(json!({"value": "on", "secret": true})).await;
    assert_eq!(s, axum::http::StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    // Deleting resets to the default on.
    let (s, b) = patch(Value::Null).await;
    assert_eq!(s, axum::http::StatusCode::OK, "{b}");
    let row = b["variables"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["name"] == "PLATFORM_NOTIFY")
        .unwrap();
    assert_eq!(row["value"], "on");

    // App keys cannot write it.
    let akey = h.app_key("notes").await;
    let (s, b) = h
        .send(
            "PATCH",
            vars,
            url,
            &akey,
            json!({"variables": {"PLATFORM_NOTIFY": {"value": "off"}}}),
        )
        .await;
    assert_eq!(
        (s, code(&b)),
        (axum::http::StatusCode::FORBIDDEN, "reserved_variable")
    );
}

fn log_crash(h: &Harness, app: &str) {
    h.p.log_event(
        app,
        Event::Crashed,
        Level::Error,
        "synthetic crash".into(),
        json!({}),
    );
}

#[tokio::test]
async fn consumer_filters_toggles_cooldowns_and_logs_failures() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    h.create_app("notes").await;
    h.create_app("other").await;
    let (s, b) = patch_notif(
        &h,
        json!({
            "events": ["crash", "resource_breach", "activation_failed", "low_storage"],
            "webhook": {"url": "https://hooks.example.test/x"},
            "telegram": {"bot_token": MARKER_TOKEN, "chat_id": "42"}
        }),
    )
    .await;
    assert_eq!(s, axum::http::StatusCode::OK, "{b}");

    let rec = Arc::new(Recording::default());
    h.p.notify.set_transport(rec.clone());
    let task = h.p.start_notifications().expect("consumer starts");

    // Crash on notes: delivered to both configured channels.
    log_crash(&h, "notes");
    assert!(
        rec.wait_count(2).await,
        "crash delivered: {:?}",
        rec.sent.lock().unwrap()
    );
    assert_eq!(get_notif(&h).await["delivery"]["delivered"], json!(2));
    // Unsubscribed kinds deliver nothing.
    h.p.log_event(
        "notes",
        Event::WorkerStarted,
        Level::Info,
        "up".into(),
        json!({}),
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(rec.count(), 2);
    // Cooldown: the same (channel, kind, app) again is suppressed.
    log_crash(&h, "notes");
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(rec.count(), 2, "cooldown suppresses repeats");

    // Host low-storage event has no app and always delivers.
    h.p.notify.enqueue(
        Notification::host(
            Event::StorageFloorCrossed,
            "free space low",
            json!({"free_bytes": 1}),
        )
        .unwrap(),
    );
    assert!(rec.wait_count(4).await, "host event delivered");

    // Toggle off suppresses this app only; a control event on another app
    // (fresh cooldown key) still delivers, then toggling back on delivers.
    let vars = "/api/v1/apps/{id}/variables";
    let (s, b) = h
        .send(
            "PATCH",
            vars,
            "/api/v1/apps/notes/variables",
            BOOTSTRAP,
            json!({"variables": {"PLATFORM_NOTIFY": {"value": "off"}}}),
        )
        .await;
    assert_eq!(s, axum::http::StatusCode::OK, "{b}");
    h.p.log_event(
        "notes",
        Event::ActivationFailed,
        Level::Error,
        "synthetic".into(),
        json!({"outcome": "failed"}),
    );
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        rec.count(),
        4,
        "toggle off suppresses notes activation_failed"
    );
    log_crash(&h, "other");
    assert!(
        rec.wait_count(6).await,
        "other app unaffected by notes toggle"
    );
    let (s, b) = h
        .send(
            "PATCH",
            vars,
            "/api/v1/apps/notes/variables",
            BOOTSTRAP,
            json!({"variables": {"PLATFORM_NOTIFY": {"value": "on"}}}),
        )
        .await;
    assert_eq!(s, axum::http::StatusCode::OK, "{b}");
    h.p.log_event(
        "notes",
        Event::ActivationFailed,
        Level::Error,
        "synthetic again".into(),
        json!({"outcome": "failed"}),
    );
    assert!(rec.wait_count(8).await, "toggle back on delivers");

    // A failing transport: the consumer survives, counts the failure and
    // leaves a sanitized lifecycle entry; the same event returns promptly.
    rec.fail.store(true, Ordering::Relaxed);
    let started = std::time::Instant::now();
    h.p.log_event(
        "other",
        Event::ActivationFailed,
        Level::Error,
        "synthetic failure".into(),
        json!({"outcome": "reverted"}),
    );
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "log_event never blocks"
    );
    assert!(rec.wait_count(10).await, "failed attempts recorded");
    for _ in 0..40 {
        if h.p.notify.failed() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(h.p.notify.failed() >= 2, "failures counted");
    let mut found = false;
    for _ in 0..40 {
        let (_, b) = h
            .get(
                "/api/v1/apps/{id}/logs",
                "/api/v1/apps/other/logs?source=lifecycle",
                Some(BOOTSTRAP),
            )
            .await;
        found = b["entries"]
            .as_array()
            .map(|entries| {
                entries
                    .iter()
                    .any(|e| e["fields"]["event"] == "notification.delivery_failed")
            })
            .unwrap_or(false);
        if found {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        found,
        "delivery failure lifecycle entry visible in app logs"
    );
    task.abort();
}

#[tokio::test]
async fn test_endpoint_uses_real_loopback_transports_and_sanitizes_errors() {
    let h = Harness::new().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let base = format!("http://127.0.0.1:{port}");
    let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(4);
    let server = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                match tokio::time::timeout(Duration::from_secs(5), sock.read(&mut chunk)).await {
                    Ok(Ok(0)) | Err(_) => break,
                    Ok(Ok(n)) => {
                        buf.extend_from_slice(&chunk[..n]);
                        let text = String::from_utf8_lossy(&buf).to_lowercase();
                        if let Some(hdr_end) = text.find("\r\n\r\n") {
                            let len: usize = text[..hdr_end]
                                .lines()
                                .find_map(|l| l.strip_prefix("content-length:"))
                                .and_then(|v| v.trim().parse().ok())
                                .unwrap_or(0);
                            if buf.len() >= hdr_end + 4 + len {
                                break;
                            }
                        }
                    }
                    _ => break,
                }
            }
            let _ = tx.send(String::from_utf8_lossy(&buf).to_string()).await;
            let _ = sock
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 11\r\n\r\n{\"ok\":true}")
                .await;
        }
    });

    // Nothing subscribed: the test endpoint is operator-triggered (D41).
    let (s, b) = patch_notif(
        &h,
        json!({
            "events": [],
            "webhook": {"url": format!("{base}/hook"), "headers": {"Authorization": MARKER_HEADER}},
            "telegram": {"bot_token": MARKER_TOKEN, "chat_id": "42", "api_base": base}
        }),
    )
    .await;
    assert_eq!(s, axum::http::StatusCode::OK, "{b}");

    let (s, b) = h
        .send(
            "POST",
            "/api/v1/host/notifications/test",
            "/api/v1/host/notifications/test",
            BOOTSTRAP,
            json!({"channel": "webhook"}),
        )
        .await;
    assert_eq!(s, axum::http::StatusCode::OK, "{b}");
    assert_eq!(b["delivered"], true, "{b}");
    let req = rx.recv().await.unwrap();
    assert!(req.starts_with("POST /hook"), "{req}");
    assert!(req.contains(MARKER_HEADER), "{req}");

    let (s, b) = h
        .send(
            "POST",
            "/api/v1/host/notifications/test",
            "/api/v1/host/notifications/test",
            BOOTSTRAP,
            json!({"channel": "telegram"}),
        )
        .await;
    assert_eq!(s, axum::http::StatusCode::OK, "{b}");
    assert_eq!(b["delivered"], true, "{b}");
    let req = rx.recv().await.unwrap();
    assert!(
        req.starts_with(&format!("POST /bot{MARKER_TOKEN}/sendMessage")),
        "{req}"
    );
    assert!(req.contains("\"chat_id\":\"42\""), "{req}");
    server.await.unwrap();

    // A dead loopback port: delivered=false, and the error never carries
    // the bot token (which sits in the request URL path).
    let (s, b) = patch_notif(
        &h,
        json!({"telegram": {"chat_id": "42", "api_base": "http://127.0.0.1:9"}}),
    )
    .await;
    assert_eq!(s, axum::http::StatusCode::OK, "{b}");
    let (s, b) = h
        .send(
            "POST",
            "/api/v1/host/notifications/test",
            "/api/v1/host/notifications/test",
            BOOTSTRAP,
            json!({"channel": "telegram"}),
        )
        .await;
    assert_eq!(s, axum::http::StatusCode::OK, "{b}");
    assert_eq!(b["delivered"], false, "{b}");
    assert!(
        !b["error"].as_str().unwrap().contains(MARKER_TOKEN),
        "error must not leak the bot token: {b}"
    );
}

// ------------------------------------------------------------------ D48 retries

/// A scripted transport: each channel answers from a queue of outcomes
/// (the last one repeats), and every attempt is counted. Loopback only.
#[derive(Default)]
struct Scripted {
    calls: AtomicUsize,
    outcomes: Mutex<Vec<Result<(), DeliveryError>>>,
}

impl Scripted {
    fn new(outcomes: Vec<Result<(), DeliveryError>>) -> Arc<Scripted> {
        Arc::new(Scripted {
            calls: AtomicUsize::new(0),
            outcomes: Mutex::new(outcomes),
        })
    }
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
    /// The outcome queue is consumed front-to-back so a scenario can spell
    /// out "transient, transient, ok" and then stay there.
    fn outcome_for_call(&self, call: usize) -> Result<(), DeliveryError> {
        let q = self.outcomes.lock().unwrap();
        q.get(call)
            .cloned()
            .unwrap_or_else(|| q.last().cloned().unwrap_or(Err(DeliveryError::Timeout)))
    }
}

impl Transport for Scripted {
    fn send_webhook<'a>(
        &'a self,
        _cfg: &'a WebhookCfg,
        _msg: &'a Notification,
    ) -> BoxFuture<'a, Result<(), DeliveryError>> {
        Box::pin(async move {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            self.outcome_for_call(n)
        })
    }
    fn send_telegram<'a>(
        &'a self,
        _cfg: &'a TelegramCfg,
        _msg: &'a Notification,
    ) -> BoxFuture<'a, Result<(), DeliveryError>> {
        Box::pin(async move { Err(DeliveryError::Http(400)) })
    }
    fn send_smtp<'a>(
        &'a self,
        cfg: &'a platform_gateway::notify::SmtpCfg,
        _msg: &'a Notification,
    ) -> BoxFuture<'a, Result<(), DeliveryError>> {
        Box::pin(async move {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            let _ = cfg;
            self.outcome_for_call(n)
        })
    }
}

/// A harness with one app and one loopback webhook channel. The transport is
/// scripted, so no socket is opened by the retry scenarios at all.
async fn notification_harness(script: Arc<Scripted>) -> Harness {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    h.create_app("notes").await;
    let (s, b) = patch_notif(
        &h,
        json!({
            "events": ["crash"],
            "webhook": {"url": "http://127.0.0.1:1/hook"}
        }),
    )
    .await;
    assert_eq!(s, axum::http::StatusCode::OK, "{b}");
    h.p.notify.set_transport(script);
    h
}

async fn wait_for(pred: impl Fn() -> bool) -> bool {
    for _ in 0..120 {
        if pred() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    pred()
}

#[tokio::test]
async fn transient_failures_are_retried_with_a_bounded_cap() {
    use DeliveryError::{Connect, TransientRejected};
    let script = Scripted::new(vec![
        Err(Connect),
        Err(TransientRejected("server replied 421".into())),
        Ok(()),
    ]);
    let h = notification_harness(script.clone()).await;
    let task = h.p.start_notifications().expect("consumer starts");
    log_crash(&h, "notes");
    assert!(
        wait_for(|| h.p.notify.retry_succeeded() >= 1).await,
        "third attempt succeeds after two transient failures"
    );
    assert_eq!(script.calls(), 3, "one retry per backoff step");
    assert_eq!(h.p.notify.retried(), 2, "each retry counted");
    assert_eq!(
        h.p.notify.failed(),
        0,
        "a recovered delivery is not a failure"
    );
    let health = get_notif(&h).await;
    assert_eq!(health["delivery"]["retry_succeeded"], json!(1), "{health}");
    assert_eq!(health["delivery"]["delivered"], json!(1));
    assert_eq!(health["delivery"]["retried"], json!(2), "{health}");
    task.abort();

    // The cap: a destination that keeps failing transiently gets exactly
    // three attempts (the first plus two retries) and then a counted failure.
    let script = Scripted::new(vec![Err(TransientRejected("server replied 429".into()))]);
    let h = notification_harness(script.clone()).await;
    let task = h.p.start_notifications().expect("consumer starts");
    log_crash(&h, "notes");
    assert!(
        wait_for(|| h.p.notify.failed() >= 1).await,
        "retry cap reached and counted as a failure"
    );
    assert_eq!(script.calls(), 3, "never more than three attempts");
    assert_eq!(h.p.notify.retried(), 2, "retries counted");
    assert_eq!(h.p.notify.retry_succeeded(), 0);
    let health = get_notif(&h).await;
    assert_eq!(health["delivery"]["failed"], json!(1), "{health}");
    assert_eq!(health["delivery"]["dropped"], json!(0), "{health}");
    task.abort();
}

#[tokio::test]
async fn permanent_and_ambiguous_failures_are_never_retried() {
    use DeliveryError::{Ambiguous, Http, Rejected, Tls};
    for outcome in [
        Rejected("provider rejected: http 400".into()),
        Http(403),
        Http(404),
        Tls,
        Ambiguous,
        Rejected("provider rejected: server replied 550".into()),
    ] {
        let script = Scripted::new(vec![Err(outcome.clone())]);
        let h = notification_harness(script.clone()).await;
        let task = h.p.start_notifications().expect("consumer starts");
        log_crash(&h, "notes");
        assert!(
            wait_for(|| h.p.notify.failed() >= 1).await,
            "failure counted for {outcome}"
        );
        assert_eq!(script.calls(), 1, "no retry for {outcome}");
        assert_eq!(h.p.notify.retried(), 0, "no retry recorded for {outcome}");
        task.abort();
    }
}

#[tokio::test]
async fn blocked_settings_lookup_holds_only_one_event_outside_the_queue() {
    let h = Harness::new().await;
    let db = h.p.db.clone();
    let (ready, started) = tokio::sync::oneshot::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let lock = tokio::task::spawn_blocking(move || {
        db.with(|_| {
            ready.send(()).unwrap();
            let _ = wait.recv_timeout(Duration::from_secs(10));
        })
    });
    started.await.unwrap();
    for _ in 0..8 {
        log_crash(&h, "notes");
    }
    let remaining = || h.p.notify.stats_json()["queued"].as_u64().unwrap();
    let before = remaining();
    let task = h.p.start_notifications().unwrap();
    assert!(wait_for(|| remaining() > before).await);
    assert_eq!(remaining(), before + 1);
    release.send(()).unwrap();
    lock.await.unwrap();
    task.abort();
}

#[tokio::test]
async fn a_saturated_destination_drops_and_reports_without_blocking_producers() {
    // A destination that never answers. Sixteen distinct deliveries (one per
    // app, so the 600 s per-app cooldown does not interfere) against a
    // concurrency ceiling of 4: the first four occupy the permits, the rest
    // are dropped and counted, and no producer call ever waits.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hang = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((sock, _)) = listener.accept().await {
            held.push(sock);
        }
    });
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    let (s, b) = patch_notif(
        &h,
        json!({
            "events": ["crash"],
            "webhook": {"url": format!("http://127.0.0.1:{port}/hook")}
        }),
    )
    .await;
    assert_eq!(s, axum::http::StatusCode::OK, "{b}");
    for i in 0..16 {
        h.create_app(&format!("app{i}")).await;
    }
    let task = h.p.start_notifications().expect("consumer starts");
    for i in 0..16 {
        let started = std::time::Instant::now();
        h.p.notify.enqueue(
            Notification::from_event(&format!("app{i}"), Event::Crashed, "synthetic", &json!({}))
                .unwrap(),
        );
        assert!(
            started.elapsed() < Duration::from_millis(100),
            "enqueue never blocks"
        );
    }
    if !wait_for(|| h.p.notify.dropped() == 12).await {
        let health = get_notif(&h).await;
        panic!(
            "saturation not counted: {health} failed={} retried={}",
            h.p.notify.failed(),
            h.p.notify.retried()
        );
    }
    let health = get_notif(&h).await;
    let delivery = &health["delivery"];
    assert_eq!(delivery["failed"], json!(0));
    assert_eq!(delivery["concurrency"], json!(4), "{health}");
    assert!(
        delivery["dropped"].as_u64().unwrap() >= 11,
        "drops beyond the concurrency ceiling are reported: {health}"
    );
    assert!(
        delivery["dropped"].as_u64().unwrap() <= 12,
        "at most the ceiling may be in flight: {health}"
    );
    task.abort();
    hang.abort();
}
