//! Host notifications (D41, D134): sealed host settings, masking, what older settings become, the
//! fixed alert list, the per-app toggle, repeat suppression, failure logging, bounded retries and
//! the test endpoint. Alerts are recorded by a fake transport; the only real sockets are loopback
//! listeners started here. No real message is sent.

mod common;

use axum::http::StatusCode;
use common::{BOOTSTRAP, Harness};
use futures_util::future::BoxFuture;
use platform_gateway::{
    db,
    events::Event,
    logs::Level,
    naming::PLATFORM_DB_FILE,
    notify::{
        DeliveryError, EmailCfg, Notification, RealTransport, TelegramCfg, Transport, WebhookCfg,
    },
};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const MARKER_TOKEN: &str = "123456789:AAmarkerTokenForIntegrationTests1";
const MARKER_HEADER: &str = "marker-header-secret-9";
const SETTINGS: &str = "/api/v1/host/notifications";
const TEST: &str = "/api/v1/host/notifications/test";

fn code(b: &Value) -> &str {
    b["error"]["code"].as_str().unwrap_or("")
}

async fn patch_notif(h: &Harness, body: Value) -> (StatusCode, Value) {
    h.send("PATCH", SETTINGS, SETTINGS, BOOTSTRAP, body).await
}

async fn get_notif(h: &Harness) -> Value {
    let (s, b) = h.get(SETTINGS, SETTINGS, Some(BOOTSTRAP)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    b
}

async fn test_channel(h: &Harness, channel: &str) -> (StatusCode, Value) {
    h.send("POST", TEST, TEST, BOOTSTRAP, json!({"channel": channel}))
        .await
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

/// The retry waits are wall time; the count and the classification are what the tests prove.
/// Whichever test runs first installs the short chain for the process.
fn short_retries() {
    let _ = platform_gateway::notify::test_set_retry_backoffs(&[
        Duration::from_millis(1),
        Duration::from_millis(1),
    ]);
}

/// Records (channel, alert) and answers from a queue of outcomes; the last one repeats.
#[derive(Default)]
struct Scripted {
    sent: Mutex<Vec<(&'static str, Notification)>>,
    calls: AtomicUsize,
    outcomes: Mutex<Vec<Result<(), DeliveryError>>>,
}

impl Scripted {
    fn new(outcomes: Vec<Result<(), DeliveryError>>) -> Arc<Scripted> {
        Arc::new(Scripted {
            outcomes: Mutex::new(outcomes),
            ..Default::default()
        })
    }
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
    fn titles(&self) -> Vec<String> {
        let sent = self.sent.lock().unwrap();
        sent.iter()
            .map(|(channel, n)| format!("{channel}: {}", n.title))
            .collect()
    }
    fn answer(&self, channel: &'static str, msg: &Notification) -> Result<(), DeliveryError> {
        self.sent.lock().unwrap().push((channel, msg.clone()));
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        let q = self.outcomes.lock().unwrap();
        q.get(call).or(q.last()).cloned().unwrap_or(Ok(()))
    }
}

impl Transport for Scripted {
    fn send_webhook<'a>(
        &'a self,
        _cfg: &'a WebhookCfg,
        msg: &'a Notification,
    ) -> BoxFuture<'a, Result<(), DeliveryError>> {
        Box::pin(async move { self.answer("webhook", msg) })
    }
    fn send_telegram<'a>(
        &'a self,
        _cfg: &'a TelegramCfg,
        msg: &'a Notification,
    ) -> BoxFuture<'a, Result<(), DeliveryError>> {
        Box::pin(async move { self.answer("telegram", msg) })
    }
    fn send_email<'a>(
        &'a self,
        _cfg: &'a EmailCfg,
        msg: &'a Notification,
    ) -> BoxFuture<'a, Result<(), DeliveryError>> {
        Box::pin(async move { self.answer("email", msg) })
    }
}

/// One app and one webhook, with a scripted transport.
async fn notification_harness(script: Arc<Scripted>) -> Harness {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    h.create_app("notes").await;
    let (s, b) = patch_notif(&h, json!({"webhook": {"url": "http://127.0.0.1:1/hook"}})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    h.p.notify.set_transport(script);
    h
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
async fn settings_are_masked_sealed_and_round_trip() {
    let h = Harness::new().await;
    let b = get_notif(&h).await;
    for channel in ["webhook", "telegram", "email"] {
        assert_eq!(b[channel], Value::Null);
    }
    assert_eq!(b["retired"], json!([]));

    let (s, b) = patch_notif(
        &h,
        json!({
            "webhook": {"url": "https://hooks.example.test/x", "headers": {"Authorization": MARKER_HEADER}},
            "telegram": {"bot_token": MARKER_TOKEN, "chat_id": "-42"},
        }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    for marker in [MARKER_TOKEN, MARKER_HEADER] {
        assert!(!b.to_string().contains(marker), "a credential leaked");
    }
    assert_eq!(b["telegram"]["bot_token"], Value::Null);
    assert_eq!(b["webhook"]["headers"], Value::Null);

    // A read body sent back unchanged keeps every credential, and one field can change.
    let (s, same) = patch_notif(&h, get_notif(&h).await).await;
    assert_eq!((s, &same), (StatusCode::OK, &b));
    let (s, b) = patch_notif(&h, json!({"telegram": {"chat_id": "@ops"}})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let stored = h.p.notification_config().await.unwrap();
    assert_eq!(
        stored.webhook.unwrap().headers["Authorization"],
        MARKER_HEADER
    );
    let telegram = stored.telegram.unwrap();
    assert_eq!(
        (telegram.bot_token.as_str(), telegram.chat_id.as_str()),
        (MARKER_TOKEN, "@ops")
    );

    // The read also reports bounded delivery counters (D48), and nothing about the settings.
    let delivery = get_notif(&h).await["delivery"].clone();
    assert_eq!(delivery["queue_capacity"], json!(256), "{delivery}");
    assert_eq!(delivery["concurrency"], json!(4), "{delivery}");
    assert_eq!(delivery["max_attempts_per_channel"], json!(3), "{delivery}");
    assert!(!delivery.to_string().contains("hooks.example.test"));

    // Stored sealed: no plaintext credential in the database or its WAL.
    let mut bytes = std::fs::read(h.dir.path().join(PLATFORM_DB_FILE)).unwrap_or_default();
    if let Ok(wal) = std::fs::read(h.dir.path().join(format!("{PLATFORM_DB_FILE}-wal"))) {
        bytes.extend(wal);
    }
    let hay = String::from_utf8_lossy(&bytes);
    for marker in [MARKER_TOKEN, MARKER_HEADER] {
        assert!(!hay.contains(marker), "plaintext credential in platform DB");
    }

    // Null removes one channel and leaves the other.
    let (s, b) = patch_notif(&h, json!({"webhook": null})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["webhook"], Value::Null);
    assert_eq!(b["telegram"]["chat_id"], "@ops");
}

/// D134: what a version before it stored. The webhook and Telegram details still work; its own
/// mail server and message format do not, and the read says so until the channel is saved again.
#[tokio::test]
async fn older_settings_keep_webhook_and_telegram_and_report_what_was_retired() {
    let h = Harness::new().await;
    let old = json!({
        "events": ["crash", "worker_started"],
        "webhook": {"url": "https://ntfy.example.test/topic", "preset": "ntfy",
            "headers": {"Authorization": MARKER_HEADER}, "body_template": "", "events": []},
        "telegram": {"bot_token": MARKER_TOKEN, "chat_id": "-42", "api_base": "https://api.telegram.org"},
        "smtp": {"host": "mail.example.test", "port": 587, "username": "u", "password": "old-smtp-password",
            "from": "a@example.test", "to": ["ops@example.test"], "tls": "starttls"},
    });
    let sealed =
        h.p.crypto
            .seal(old.to_string().as_bytes(), b"host-notifications-v1");
    h.p.db
        .run(move |c| db::put_notification_sealed(c, &sealed))
        .await
        .unwrap();
    let b = get_notif(&h).await;
    assert_eq!(b["webhook"]["url"], "https://ntfy.example.test/topic");
    assert_eq!(b["telegram"]["chat_id"], "-42");
    assert_eq!(b["email"], Value::Null, "recipients do not carry over");
    assert_eq!(b["retired"], json!(["smtp", "webhook_format"]));

    // Saving another channel keeps both notices; saving or removing the channel ends its own.
    let (_, b) = patch_notif(&h, json!({"telegram": {"chat_id": "-43"}})).await;
    assert_eq!(b["retired"], json!(["smtp", "webhook_format"]));
    let kept = h.p.notification_config().await.unwrap();
    assert_eq!(kept.telegram.unwrap().bot_token, MARKER_TOKEN);
    assert_eq!(
        kept.webhook.unwrap().headers["Authorization"],
        MARKER_HEADER
    );
    let (_, b) = patch_notif(
        &h,
        json!({"webhook": {"url": "https://hooks.example.test/x"}}),
    )
    .await;
    assert_eq!(b["retired"], json!(["smtp"]));
    let (_, b) = patch_notif(&h, json!({"email": null})).await;
    assert_eq!(b["retired"], json!([]));
}

#[tokio::test]
async fn settings_auth_and_validation() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    let (s, _, b) = h.api("GET", SETTINGS, SETTINGS, None, None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "{b}");
    h.create_app("notes").await;
    let akey = h.app_key("notes").await;
    let (s, b) = h.get(SETTINGS, SETTINGS, Some(&akey)).await;
    assert_eq!((s, code(&b)), (StatusCode::FORBIDDEN, "forbidden_scope"));

    // Shape errors are 400, the retired fields among them.
    for body in [
        json!({"bogus": 1}),
        json!({"events": ["crash"]}),
        json!({"smtp": {"host": "mail.example.test"}}),
        json!({"webhook": {"url": "https://hooks.example.test/x", "preset": "ntfy"}}),
        json!({"webhook": {"url": "https://hooks.example.test/x", "headers": {"A": 1}}}),
        json!({"telegram": {"bot_token": 1}}),
        json!({"email": {"to": "ops@example.test"}}),
        json!({"webhook": "https://hooks.example.test/x"}),
    ] {
        let (s, b) = patch_notif(&h, body.clone()).await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::BAD_REQUEST, "bad_request"),
            "{body}"
        );
    }
    // Values are 422 and name the field.
    let url = |u: &str| json!({"webhook": {"url": u}});
    let header = |name: &str, v: &str| json!({"webhook": {"url": "https://hooks.example.test/x", "headers": {name: v}}});
    for (body, field) in [
        (url("http://hooks.example.test/x"), "webhook.url"),
        (url("https://user:pass@hooks.example.test/x"), "webhook.url"),
        (url("https://hooks.example.test/x#part"), "webhook.url"),
        (url("ftp://hooks.example.test/x"), "webhook.url"),
        (url("nonsense"), "webhook.url"),
        (json!({"webhook": {}}), "webhook.url"),
        (header("bad name", "v"), "webhook.headers"),
        (header("X-A", "a\r\nX-B: b"), "webhook.headers"),
        (header("X-A", &"v".repeat(2049)), "webhook.headers"),
        (
            json!({"telegram": {"bot_token": "", "chat_id": "42"}}),
            "telegram.bot_token",
        ),
        (
            json!({"telegram": {"bot_token": "nope", "chat_id": "42"}}),
            "telegram.bot_token",
        ),
        (
            json!({"telegram": {"bot_token": MARKER_TOKEN}}),
            "telegram.chat_id",
        ),
        (
            json!({"telegram": {"bot_token": MARKER_TOKEN, "chat_id": "a b"}}),
            "telegram.chat_id",
        ),
        // Host mail is not set up yet.
        (json!({"email": {"to": ["ops@example.test"]}}), "email"),
    ] {
        let (s, b) = patch_notif(&h, body.clone()).await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::UNPROCESSABLE_ENTITY, "validation_failed"),
            "{body}"
        );
        assert_eq!(b["error"]["details"]["field"], field, "{body}");
        assert!(!b.to_string().contains(MARKER_TOKEN), "{b}");
    }
    assert_eq!(
        get_notif(&h).await["webhook"],
        Value::Null,
        "nothing was stored"
    );

    // An unknown channel and one that is not set up.
    for (channel, why) in [("smtp", "unknown"), ("telegram", "not configured")] {
        let (s, b) = test_channel(&h, channel).await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::UNPROCESSABLE_ENTITY, "validation_failed")
        );
        assert!(b["error"]["message"].as_str().unwrap().contains(why), "{b}");
    }
}

/// D134: email needs host mail and nothing else. A server that cannot be reached is reported in
/// host mail's own words. (Delivery through a real TLS server: tests/e2e/test_mail.py.)
#[tokio::test]
async fn email_goes_through_host_mail_and_needs_only_recipients() {
    let h = Harness::new().await;
    let mail = "/api/v1/host/mail";
    let account = json!({"host": "127.0.0.1", "port": 1, "username": "u",
        "password": "marker-mail-password", "from": "alerts@example.test"});
    let (s, b) = h.send("PATCH", mail, mail, BOOTSTRAP, account).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    for to in [
        json!([]),
        json!(["nope"]),
        json!(vec!["a@example.test"; 11]),
    ] {
        let (s, b) = patch_notif(&h, json!({"email": {"to": to}})).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
        assert_eq!(b["error"]["details"]["field"], "email.to");
    }
    let (s, b) = patch_notif(&h, json!({"email": {"to": ["ops@example.test"]}})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["email"], json!({"to": ["ops@example.test"]}));
    let (s, b) = test_channel(&h, "email").await;
    assert_eq!((s, &b["delivered"]), (StatusCode::OK, &json!(false)));
    let error = b["error"].as_str().unwrap();
    assert!(error.contains("refused the connection on port 1"), "{b}");
    assert!(!b.to_string().contains("marker-mail-password"));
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

#[tokio::test]
async fn alerts_reach_every_channel_once_and_follow_the_apps_toggle() {
    short_retries();
    let script = Scripted::new(vec![Ok(())]);
    let h = notification_harness(script.clone()).await;
    h.create_app("other").await;
    let (s, b) = patch_notif(
        &h,
        json!({"telegram": {"bot_token": MARKER_TOKEN, "chat_id": "42"}}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let task = h.p.start_notifications().expect("consumer starts");
    let notify = |value: &'static str| {
        let h = &h;
        async move {
            let (s, b) = h
                .send(
                    "PATCH",
                    "/api/v1/apps/{id}/variables",
                    "/api/v1/apps/notes/variables",
                    BOOTSTRAP,
                    json!({"variables": {"PLATFORM_NOTIFY": {"value": value}}}),
                )
                .await;
            assert_eq!(s, StatusCode::OK, "{b}");
        }
    };
    let deploy_failed = |app: &str| {
        h.p.log_event(
            app,
            Event::ActivationFailed,
            Level::Error,
            "synthetic".into(),
            json!({"outcome": "reverted", "version": "2.1.0", "stage": "start"}),
        )
    };

    log_crash(&h, "notes");
    assert!(
        wait_for(|| script.calls() == 2).await,
        "{:?}",
        script.titles()
    );
    // A routine event is only logged; the same alert again is held back.
    h.p.log_event(
        "notes",
        Event::WorkerStarted,
        Level::Info,
        "up".into(),
        json!({}),
    );
    log_crash(&h, "notes");
    // An alert about the host has no app, so no toggle applies to it.
    notify("off").await;
    h.p.notify.enqueue(
        Notification::from_event(
            None,
            Event::StorageFloorCrossed,
            "",
            &json!({"free_bytes": 1}),
        )
        .unwrap(),
    );
    deploy_failed("notes");
    log_crash(&h, "other");
    assert!(
        wait_for(|| script.calls() == 6).await,
        "{:?}",
        script.titles()
    );
    notify("on").await;
    deploy_failed("notes");
    assert!(
        wait_for(|| script.calls() == 8).await,
        "{:?}",
        script.titles()
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut titles = script.titles();
    titles.sort();
    let expected: Vec<String> = ["telegram", "webhook"]
        .iter()
        .flat_map(|channel| {
            [
                "App crashed: notes",
                "App crashed: other",
                "Deployment failed: notes",
                "Low disk space",
            ]
            .map(|title| format!("{channel}: {title}"))
        })
        .collect();
    assert_eq!(titles, expected);

    // Creating, changing and deleting apps and keys sends nothing; the host log has them.
    h.app_key("other").await;
    let (s, b) = h
        .send(
            "PATCH",
            "/api/v1/apps/{id}/variables",
            "/api/v1/apps/other/variables",
            BOOTSTRAP,
            json!({"variables": {"TOKEN": {"value": "secret-value-7", "secret": true}}}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = h
        .send(
            "POST",
            "/api/v1/apps/{id}/hostnames",
            "/api/v1/apps/other/hostnames",
            BOOTSTRAP,
            json!({"hostname": "other-custom.example.test"}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let mut log = Value::Null;
    for _ in 0..60 {
        log = h
            .get(
                "/api/v1/host/logs",
                "/api/v1/host/logs?limit=200",
                Some(BOOTSTRAP),
            )
            .await
            .1;
        if log.to_string().contains("hostname_added") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let updates: Vec<&Value> = log["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| &e["fields"])
        .filter(|f| f["event"] == "host.app_updated" && f["app_id"] == "other")
        .collect();
    assert!(
        updates.iter().any(|f| f["variables"] == json!(["TOKEN"])),
        "{log}"
    );
    assert!(
        updates.iter().any(
            |f| f["change"] == "hostname_added" && f["hostname"] == "other-custom.example.test"
        ),
        "{log}"
    );
    assert!(log.to_string().contains("host.key_created"), "{log}");
    assert!(!log.to_string().contains("secret-value-7"), "{log}");
    assert_eq!(script.calls(), 8, "{:?}", script.titles());
    task.abort();
}

#[tokio::test]
async fn a_failed_delivery_is_counted_and_logged_for_the_app() {
    short_retries();
    let script = Scripted::new(vec![Err(DeliveryError::Http(503))]);
    let h = notification_harness(script.clone()).await;
    let task = h.p.start_notifications().expect("consumer starts");
    let started = std::time::Instant::now();
    log_crash(&h, "notes");
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "log_event never blocks"
    );
    assert!(wait_for(|| h.p.notify.failed() == 1).await);
    let mut logs = Value::Null;
    for _ in 0..40 {
        logs = h
            .get(
                "/api/v1/apps/{id}/logs",
                "/api/v1/apps/notes/logs?source=lifecycle",
                Some(BOOTSTRAP),
            )
            .await
            .1;
        if logs.to_string().contains("notification.delivery_failed") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(logs.to_string().contains("HTTP 503"), "{logs}");
    task.abort();
}

/// The real HTTP transport against a loopback server: what a receiver gets, and that an error
/// never carries the token.
#[tokio::test]
async fn webhook_and_telegram_send_the_same_words() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(8);
    let server = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let mut data = Vec::new();
            let text = loop {
                let mut chunk = [0u8; 4096];
                let n = sock.read(&mut chunk).await.unwrap_or(0);
                data.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&data).into_owned();
                let whole = text.split_once("\r\n\r\n").is_some_and(|(head, body)| {
                    head.to_ascii_lowercase()
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length: ")?.parse::<usize>().ok())
                        .is_some_and(|len| body.len() >= len)
                });
                if whole || n == 0 {
                    break text;
                }
            };
            let (status, body) = if text.contains("\"chat_id\":\"400\"") {
                ("400 Bad Request", r#"{"ok":false,"error_code":400}"#)
            } else {
                ("200 OK", r#"{"ok":true}"#)
            };
            let _ = tx.send(text).await;
            let reply = format!(
                "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(reply.as_bytes()).await;
        }
    });
    let h = Harness::new().await;
    let transport = RealTransport::new(h.p.mail.clone())
        .unwrap()
        .with_telegram_api(&base);
    let alert = Notification::from_event(
        Some("notes"),
        Event::ActivationFailed,
        "",
        &json!({"outcome": "reverted", "version": "2.1.0<b>"}),
    )
    .unwrap();
    let body = |request: &str| -> Value {
        serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap()
    };
    let sentence = "Version 2.1.0<b> didn't start. The previous version is running again.";
    let clock = format!("{} {} UTC", &alert.at[..10], &alert.at[11..16]);

    let webhook = WebhookCfg {
        url: format!("{base}/hook?x=1"),
        headers: [("X-Secret".to_string(), MARKER_HEADER.to_string())].into(),
    };
    transport.send_webhook(&webhook, &alert).await.unwrap();
    let request = rx.recv().await.unwrap();
    assert!(request.starts_with("POST /hook?x=1 "), "{request}");
    assert!(
        request
            .to_ascii_lowercase()
            .contains(&format!("x-secret: {MARKER_HEADER}"))
    );
    assert_eq!(
        body(&request),
        json!({
            "event": "app.activation_failed", "app": "notes", "time": alert.at,
            "title": "Deployment failed: notes", "message": sentence,
            "text": format!("Deployment failed: notes\n{sentence}\n{clock}"),
        })
    );

    let mut telegram = TelegramCfg {
        bot_token: MARKER_TOKEN.into(),
        chat_id: "-42".into(),
    };
    transport.send_telegram(&telegram, &alert).await.unwrap();
    let request = rx.recv().await.unwrap();
    assert!(request.starts_with(&format!("POST /bot{MARKER_TOKEN}/sendMessage ")));
    assert_eq!(body(&request)["chat_id"], "-42");
    assert_eq!(body(&request)["parse_mode"], "HTML");
    assert_eq!(
        body(&request)["text"],
        format!(
            "<b>Deployment failed: notes</b>\n{}\n{clock}",
            sentence.replace("<b>", "&lt;b&gt;")
        )
    );

    telegram.chat_id = "400".into();
    let e = transport
        .send_telegram(&telegram, &alert)
        .await
        .unwrap_err();
    assert!(e.to_string().contains("check the chat ID"), "{e}");
    let closed = RealTransport::new(h.p.mail.clone())
        .unwrap()
        .with_telegram_api("http://127.0.0.1:1");
    let e = closed.send_telegram(&telegram, &alert).await.unwrap_err();
    assert_eq!(e, DeliveryError::Connect);
    assert!(!e.to_string().contains(MARKER_TOKEN));
    server.abort();
}

#[tokio::test]
async fn transient_failures_are_retried_with_a_bounded_cap() {
    use DeliveryError::{Connect, Transient};
    // The retry chain's real sleeps (1 s + 4 s per delivery, twice here) are
    // the only slow part; the retry count, cap and classification are the
    // claim, so install a 1 ms chain through the same process-wide seam as
    // the transport. Production keeps RETRY_BACKOFFS (the fallback when no
    // test installed one); one process runs one test binary, so the first
    // test to run sets it. `consumer_filters_toggles_cooldowns_and_logs_failures`
    // also waits out retries and sets the same short chain.
    let _ = platform_gateway::notify::test_set_retry_backoffs(&[
        Duration::from_millis(1),
        Duration::from_millis(1),
    ]);
    let script = Scripted::new(vec![
        Err(Connect),
        Err(Transient("server replied 421".into())),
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
    let script = Scripted::new(vec![Err(Transient("server replied 429".into()))]);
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
async fn permanent_and_uncertain_failures_are_never_retried() {
    use DeliveryError::{Http, Rejected, Timeout};
    for outcome in [
        Rejected("provider rejected: http 400".into()),
        Http(403),
        Http(404),
        Timeout,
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
            Notification::from_event(
                Some(&format!("app{i}")),
                Event::Crashed,
                "synthetic",
                &json!({}),
            )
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
