//! API tests without PocketBase: proxy-header handling and the native dashboard
//! policy (D28, D29, I12, I13), the new settings, logs and resource endpoints (D30–D33),
//! idle eviction, the cooldown, and the drain on a mode change. Workers here are `sleep`
//! processes; real workers run in the container e2e suite.

mod common;
use axum::{
    Router,
    body::{Body, to_bytes},
    extract::ConnectInfo,
    http::{HeaderMap, Request, StatusCode},
};
use common::*;
use platform_gateway::{db, logs, platform::*};
use serde_json::{Value, json};
use std::{
    net::SocketAddr,
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};
use tower::ServiceExt;

fn code(b: &Value) -> &str {
    b["error"]["code"]
        .as_str()
        .unwrap_or_else(|| panic!("not an error body: {b}"))
}

/// A request to an app hostname as seen from `peer` (the TCP peer), with extra headers.
async fn from_peer(
    router: &Router,
    peer: Option<&str>,
    host: &str,
    path: &str,
    headers: &[(&str, &str)],
) -> (StatusCode, HeaderMap, Value) {
    let mut b = Request::builder()
        .method("GET")
        .uri(path)
        .header("host", host);
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let mut req = b.body(Body::empty()).unwrap();
    if let Some(p) = peer {
        let addr: SocketAddr = format!("{p}:50000").parse().unwrap_or_else(|_| {
            // IPv6 peers are written bare.
            format!("[{p}]:50000").parse().unwrap()
        });
        req.extensions_mut().insert(ConnectInfo(addr));
    }
    let resp = router.clone().oneshot(req).await.unwrap();
    let (parts, body) = resp.into_parts();
    let bytes = to_bytes(body, 1 << 20).await.unwrap();
    let value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    (parts.status, parts.headers, value)
}

async fn set_var(h: &Harness, app: &str, name: &str, value: Value) -> (StatusCode, Value) {
    let url = format!("/api/v1/apps/{app}/variables");
    h.send(
        "PATCH",
        "/api/v1/apps/{id}/variables",
        &url,
        BOOTSTRAP,
        json!({"variables": {name: value}}),
    )
    .await
}

async fn setting(h: &Harness, app: &str, name: &str, value: &str) {
    let (s, b) = set_var(h, app, name, json!({"value": value})).await;
    assert_eq!(s, StatusCode::OK, "{name}={value}: {b}");
}

/// A deployed app whose worker is a `sleep` process (no PocketBase needed).
async fn seed_running(h: &Harness, id: &str, mode: &str) -> Arc<AppRuntime> {
    h.set_base_domain("apps.test").await;
    h.create_app(id).await;
    if mode != "on-demand" {
        setting(h, id, "PLATFORM_MODE", mode).await;
    }
    let a = id.to_string();
    h.p.db.with(move |c| {
        c.execute(
            "UPDATE apps SET lifecycle='deployed', active_version='1', health='ok' WHERE id=?1",
            rusqlite::params![a],
        )
        .unwrap()
    });
    h.p.reload_routes().await.unwrap();
    let rt = h.p.existing_runtime(id).unwrap();
    *rt.worker.lock().await = Some(fake_worker(h, &rt));
    rt.state.store(RT_RUNNING, Ordering::Release);
    *rt.started.lock().unwrap() = Some(Instant::now());
    *rt.last.lock().unwrap() = Instant::now() - Duration::from_secs(10);
    rt
}

fn fake_worker(h: &Harness, rt: &AppRuntime) -> Worker {
    Worker {
        sockets: tokio::sync::watch::channel(()).0,
        generation: rt.generation.fetch_add(1, Ordering::Relaxed) + 1,
        custom: false,
        started: Instant::now(),
        child: tokio::process::Command::new("sleep")
            .arg("60")
            .kill_on_drop(true)
            .spawn()
            .unwrap(),
        version: "1".into(),
        tmp: std::env::temp_dir(),
        memory_limit: None,
        broker: None,
        egress: false,
        tail: Default::default(),
        capacity: h.p.capacity.try_acquire().expect("a free slot"),
    }
}

/// Incompressible bytes (the archive ratio rule would refuse a long run of one byte).
fn noise(n: usize) -> Vec<u8> {
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect()
}

// ------------------------------------------------------------------ D28 / D29

#[tokio::test]
async fn dashboard_is_off_by_default_and_ordinary_routes_are_untouched() {
    let h = Harness::new().await;
    h.set_base_domain("apps.test").await;
    h.create_app("notes").await;
    let blocked = [
        "/_/",
        "/_",
        "/api/settings",
        "/api/logs",
        "/api/backups",
        "/api/crons",
        "/api/collections",
        "/api/collections/users",
        "/api/collections/_superusers/auth-with-password",
        "/api/collections/pbc_3142635823/records",
        "/api/collections/users/impersonate/x",
        "/API/Settings",
        "/%5F/",
    ];
    for path in blocked {
        let (s, _, b) =
            from_peer(&h.shared, Some("203.0.113.5"), "notes.apps.test", path, &[]).await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::FORBIDDEN, "forbidden"),
            "{path}"
        );
        // A blocked request never gets as far as the app's state (or a wake).
    }
    for path in [
        "/",
        "/api/health",
        "/api/collections/users/auth-with-password",
        "/api/collections/users/records",
        "/api/realtime",
        "/hello",
    ] {
        let (s, _, b) =
            from_peer(&h.shared, Some("203.0.113.5"), "notes.apps.test", path, &[]).await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::SERVICE_UNAVAILABLE, "app_undeployed"),
            "{path}"
        );
    }
    // The management host never serves the dashboard routes, whatever the policy.
    setting(&h, "notes", "PLATFORM_ADMIN_UI", "on").await;
    for path in ["/_/", "/api/settings", "/api/collections"] {
        let (s, _, b) = from_peer(&h.shared, Some("203.0.113.5"), MGMT, path, &[]).await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::NOT_FOUND, "not_found"),
            "{path}"
        );
    }
}

#[tokio::test]
async fn dashboard_on_off_and_allow_list_use_the_direct_peer() {
    let h = Harness::new().await;
    h.set_base_domain("apps.test").await;
    h.create_app("notes").await;
    h.create_app("other").await;
    let passes = |s: StatusCode, b: &Value| {
        // Past the policy the undeployed app answers its state.
        (s, code(b)) == (StatusCode::SERVICE_UNAVAILABLE, "app_undeployed")
    };
    setting(&h, "notes", "PLATFORM_ADMIN_UI", "on").await;
    let (s, _, b) = from_peer(
        &h.shared,
        Some("198.51.100.1"),
        "notes.apps.test",
        "/_/",
        &[],
    )
    .await;
    assert!(passes(s, &b), "{s} {b}");
    // The policy is per app.
    let (s, _, b) = from_peer(
        &h.shared,
        Some("198.51.100.1"),
        "other.apps.test",
        "/_/",
        &[],
    )
    .await;
    assert_eq!((s, code(&b)), (StatusCode::FORBIDDEN, "forbidden"));

    setting(
        &h,
        "notes",
        "PLATFORM_ADMIN_UI",
        "203.0.113.0/24, 2001:db8::/32",
    )
    .await;
    for (peer, allowed) in [
        (Some("203.0.113.77"), true),
        (Some("2001:db8::5"), true),
        (Some("::ffff:203.0.113.9"), true),
        (Some("203.0.114.1"), false),
        (Some("198.51.100.1"), false),
        // Unknown peer never matches an allow-list.
        (None, false),
    ] {
        let (s, _, b) = from_peer(&h.shared, peer, "notes.apps.test", "/_/", &[]).await;
        assert_eq!(passes(s, &b), allowed, "{peer:?}: {s} {b}");
    }
    // `off` again, by value and by deleting the setting (reset to the default).
    setting(&h, "notes", "PLATFORM_ADMIN_UI", "off").await;
    let (s, _, _) = from_peer(
        &h.shared,
        Some("203.0.113.77"),
        "notes.apps.test",
        "/_/",
        &[],
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    setting(&h, "notes", "PLATFORM_ADMIN_UI", "on").await;
    let (s, b) = set_var(&h, "notes", "PLATFORM_ADMIN_UI", Value::Null).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, _, _) = from_peer(
        &h.shared,
        Some("203.0.113.77"),
        "notes.apps.test",
        "/_/",
        &[],
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "deleting resets to off");
}

#[tokio::test]
async fn spoofed_forwarding_headers_are_never_trusted_without_a_trusted_proxy() {
    let h = Harness::new().await;
    h.set_base_domain("apps.test").await;
    h.create_app("notes").await;
    setting(&h, "notes", "PLATFORM_ADMIN_UI", "203.0.113.0/24").await;
    let spoof = [
        ("x-forwarded-for", "203.0.113.9"),
        ("x-real-ip", "203.0.113.9"),
        ("forwarded", "for=203.0.113.9"),
        ("x-forwarded-host", "manage.example.test"),
        ("x-forwarded-proto", "https"),
    ];
    // No trusted proxies configured: the peer is the client, always.
    let (s, _, b) = from_peer(
        &h.shared,
        Some("198.51.100.1"),
        "notes.apps.test",
        "/_/",
        &spoof,
    )
    .await;
    assert_eq!((s, code(&b)), (StatusCode::FORBIDDEN, "forbidden"));
    // X-Forwarded-Host does not turn an app host into the management host.
    let (s, _, b) = from_peer(
        &h.shared,
        Some("198.51.100.1"),
        "notes.apps.test",
        "/api/v1/apps",
        &[("x-forwarded-host", MGMT)],
    )
    .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::SERVICE_UNAVAILABLE, "app_undeployed")
    );
}

#[tokio::test]
async fn a_trusted_proxy_supplies_the_client_address_and_nothing_else() {
    let h = Harness::with(&[
        ("MANAGEMENT_KEY", BOOTSTRAP.to_string()),
        ("TRUSTED_PROXIES", "10.0.0.0/8, 172.16.0.0/12".to_string()),
    ])
    .await;
    h.set_base_domain("apps.test").await;
    h.create_app("notes").await;
    setting(&h, "notes", "PLATFORM_ADMIN_UI", "203.0.113.0/24").await;
    let ok = |s: StatusCode, b: &Value| {
        (s, code(b)) == (StatusCode::SERVICE_UNAVAILABLE, "app_undeployed")
    };
    type Headers<'a> = &'a [(&'a str, &'a str)];
    let cases: &[(&str, Headers, bool)] = &[
        // The proxy reports an allowed client.
        ("10.0.0.2", &[("x-forwarded-for", "203.0.113.9")], true),
        // A client-supplied left entry cannot beat the entry the proxy appended.
        (
            "10.0.0.2",
            &[("x-forwarded-for", "203.0.113.9, 198.51.100.1")],
            false,
        ),
        (
            "10.0.0.2",
            &[("x-forwarded-for", "198.51.100.1, 203.0.113.9")],
            true,
        ),
        // Several trusted hops are skipped; repeated header lines join in order.
        (
            "10.0.0.2",
            &[("x-forwarded-for", "203.0.113.9, 172.16.1.1, 10.1.1.1")],
            true,
        ),
        (
            "10.0.0.2",
            &[
                ("x-forwarded-for", "203.0.113.9"),
                ("x-forwarded-for", "198.51.100.1"),
            ],
            false,
        ),
        // No header: the client is the proxy itself, which is not in the allow-list.
        ("10.0.0.2", &[], false),
        // Only X-Forwarded-For is read.
        ("10.0.0.2", &[("x-real-ip", "203.0.113.9")], false),
        ("10.0.0.2", &[("forwarded", "for=203.0.113.9")], false),
        // Malformed chains are unknown, and unknown is denied.
        ("10.0.0.2", &[("x-forwarded-for", "unknown")], false),
        ("10.0.0.2", &[("x-forwarded-for", "203.0.113.9:443")], false),
        ("10.0.0.2", &[("x-forwarded-for", "203.0.113.9, ")], false),
        // A peer outside the trusted set is never believed, even in a trusted-looking range.
        ("192.168.1.5", &[("x-forwarded-for", "203.0.113.9")], false),
        ("11.0.0.2", &[("x-forwarded-for", "203.0.113.9")], false),
    ];
    for (peer, headers, allowed) in cases {
        let (s, _, b) = from_peer(&h.shared, Some(peer), "notes.apps.test", "/_/", headers).await;
        assert_eq!(ok(s, &b), *allowed, "{peer} {headers:?}: {s} {b}");
    }
    // A trusted proxy does not gain anything else: the host header still routes, and a
    // forwarded host never reaches the management router.
    let (s, _, b) = from_peer(
        &h.shared,
        Some("10.0.0.2"),
        "notes.apps.test",
        "/api/v1/apps",
        &[
            ("x-forwarded-host", MGMT),
            ("x-forwarded-for", "203.0.113.9"),
        ],
    )
    .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::SERVICE_UNAVAILABLE, "app_undeployed")
    );
}

#[tokio::test]
async fn standard_https_proxy_traffic_needs_no_settings() {
    // Vanilla configuration: no trusted proxies, default cookie setting, no app URL.
    let h = Harness::new().await;
    h.set_base_domain("apps.test").await;
    h.create_app("notes").await;
    // What Caddy / Nginx Proxy Manager add to a request they terminate TLS for.
    let proxy_headers = [
        ("x-forwarded-for", "203.0.113.50"),
        ("x-forwarded-proto", "https"),
        ("x-forwarded-host", "notes.apps.test"),
        ("x-forwarded-port", "443"),
        ("x-real-ip", "203.0.113.50"),
        ("forwarded", "for=203.0.113.50;proto=https"),
    ];
    let peer = Some("172.18.0.5");
    // Management API: identical with and without proxy headers; no redirect to HTTPS.
    let (s, _, plain) = from_peer(&h.shared, peer, MGMT, "/api/v1/info", &[]).await;
    let (s2, hd, proxied) = from_peer(&h.shared, peer, MGMT, "/api/v1/info", &proxy_headers).await;
    assert_eq!((s, s2), (StatusCode::OK, StatusCode::OK));
    assert_eq!(plain, proxied);
    assert!(hd.get("location").is_none() && !s2.is_redirection());
    // Authenticated management traffic through the proxy works.
    let mut with_key: Vec<(&str, &str)> = proxy_headers.to_vec();
    let bearer = format!("Bearer {BOOTSTRAP}");
    with_key.push(("authorization", &bearer));
    let (s, _, b) = from_peer(&h.shared, peer, MGMT, "/api/v1/apps", &with_key).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["apps"][0]["id"], "notes");
    // App traffic: routed by Host only, ordinary paths are served (here: the app's state),
    // never redirected, and the dashboard is denied exactly as without a proxy.
    let (s, hd, b) = from_peer(&h.shared, peer, "notes.apps.test", "/hello", &proxy_headers).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::SERVICE_UNAVAILABLE, "app_undeployed")
    );
    assert!(hd.get("location").is_none());
    let (s, hd, b) = from_peer(&h.shared, peer, "notes.apps.test", "/_/", &proxy_headers).await;
    assert_eq!((s, code(&b)), (StatusCode::FORBIDDEN, "forbidden"));
    assert!(hd.get("location").is_none());
    // The proxy's own address is what an IP rule would see without a trusted proxy (D28).
    setting(&h, "notes", "PLATFORM_ADMIN_UI", "172.18.0.0/16").await;
    let (s, _, b) = from_peer(&h.shared, peer, "notes.apps.test", "/_/", &proxy_headers).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::SERVICE_UNAVAILABLE, "app_undeployed")
    );
    // Unknown hosts still wake nothing, with or without forwarded hosts.
    let (s, _, b) = from_peer(&h.shared, peer, "ghost.apps.test", "/", &proxy_headers).await;
    assert_eq!((s, code(&b)), (StatusCode::NOT_FOUND, "unknown_host"));
}

#[tokio::test]
async fn trusting_every_peer_is_refused_at_startup() {
    use platform_gateway::config::Config;
    for bad in [
        "0.0.0.0/0",
        "::/0",
        "::ffff:0.0.0.0/96",
        "10.0.0.1, 0.0.0.0/0",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config::from_pairs(&env(dir.path(), &[("TRUSTED_PROXIES", bad.into())]));
        assert!(cfg.is_err(), "{bad} must be refused");
    }
}

// ------------------------------------------------------------------ settings

#[tokio::test]
async fn phase_3_settings_validate_apply_and_survive_a_restart() {
    let h = Harness::new().await;
    h.create_app_with_base("notes").await;
    for (name, bad) in [
        ("PLATFORM_ADMIN_UI", "yes"),
        ("PLATFORM_ADMIN_UI", "0.0.0.0/0"),
        ("PLATFORM_ADMIN_UI", "10.0.0.0/33"),
        ("PLATFORM_EXEC_TIMEOUT", "0"),
        ("PLATFORM_EXEC_TIMEOUT", "601"),
        ("PLATFORM_EXEC_TIMEOUT", "+30"),
        ("PLATFORM_STORAGE_ALLOWANCE", "1000"),
        ("PLATFORM_STORAGE_ALLOWANCE", "lots"),
        ("PLATFORM_STORAGE_ALLOWANCE", "-5"),
    ] {
        let (s, b) = set_var(&h, "notes", name, json!({"value": bad})).await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::UNPROCESSABLE_ENTITY, "validation_failed"),
            "{name}={bad}"
        );
    }
    // App keys cannot touch any of them.
    let akey = h.app_key("notes").await;
    let (s, b) = h
        .send(
            "PATCH",
            "/api/v1/apps/{id}/variables",
            "/api/v1/apps/notes/variables",
            &akey,
            json!({"variables": {"PLATFORM_ADMIN_UI": {"value": "on"}}}),
        )
        .await;
    assert_eq!((s, code(&b)), (StatusCode::FORBIDDEN, "reserved_variable"));
    // PLATFORM_NOTIFY validates on/off (D41), like egress (D35).
    let (s, b) = set_var(&h, "notes", "PLATFORM_NOTIFY", json!({"value": "1"})).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNPROCESSABLE_ENTITY, "validation_failed")
    );
    for name in [
        "PLATFORM_EGRESS",
        "PLATFORM_LAN_EGRESS",
        "PLATFORM_MEMORY_LIMIT",
    ] {
        let (s, b) = set_var(&h, "notes", name, json!({"value": "1"})).await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::UNPROCESSABLE_ENTITY, "validation_failed"),
            "{name}"
        );
    }
    setting(&h, "notes", "PLATFORM_ADMIN_UI", "203.0.113.0/24").await;
    setting(&h, "notes", "PLATFORM_EXEC_TIMEOUT", "7").await;
    setting(&h, "notes", "PLATFORM_STORAGE_ALLOWANCE", "5242880").await;
    setting(&h, "notes", "PLATFORM_MODE", "always-on").await;
    setting(&h, "notes", "PLATFORM_IDLE_TIMEOUT", "42").await;
    let (_, b) = h
        .get(
            "/api/v1/apps/{id}/variables",
            "/api/v1/apps/notes/variables",
            Some(BOOTSTRAP),
        )
        .await;
    let value = |n: &str| {
        b["variables"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["name"] == n)
            .unwrap()["value"]
            .clone()
    };
    assert_eq!(value("PLATFORM_EXEC_TIMEOUT"), "7");
    assert_eq!(value("PLATFORM_STORAGE_ALLOWANCE"), "5242880");
    // Host settings.
    let (s, b) = h
        .send(
            "PATCH",
            "/api/v1/host/settings",
            "/api/v1/host/settings",
            BOOTSTRAP,
            json!({"storage_floor_bytes": 123456, "log_max_bytes": 2097152, "log_max_age_days": 3}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(h.p.storage_floor.load(Ordering::SeqCst), 123456);
    assert_eq!(h.p.logs.limits.max_bytes.load(Ordering::SeqCst), 2097152);
    assert_eq!(h.p.logs.limits.max_age_days.load(Ordering::SeqCst), 3);
    // Everything is durable: a fresh gateway on the same data directory has it all.
    let dir = h.close();
    let again = start(dir.path(), &[], Arc::new(FakeProvisioner::default()))
        .await
        .unwrap();
    let route = again.route_snapshot().values().next().unwrap().clone();
    assert_eq!(route.mode, Mode::AlwaysOn);
    assert_eq!(route.idle, Duration::from_secs(42));
    assert_eq!(route.exec_timeout, Duration::from_secs(7));
    assert_eq!(route.allowance, Some(5242880));
    assert_eq!(
        route.admin_ui,
        platform_gateway::access::AdminUi::parse("203.0.113.0/24").unwrap()
    );
    assert_eq!(again.storage_floor.load(Ordering::SeqCst), 123456);
    assert_eq!(again.logs.limits.max_bytes.load(Ordering::SeqCst), 2097152);
}

impl Harness {
    async fn create_app_with_base(&self, id: &str) {
        self.set_base_domain("apps.test").await;
        self.create_app(id).await;
    }
}

// ------------------------------------------------------------------ logs API

#[tokio::test]
async fn logs_query_filter_clear_and_scope() {
    let h = Harness::new().await;
    h.create_app_with_base("notes").await;
    h.create_app("other").await;
    let akey = h.app_key("notes").await;
    let t = "/api/v1/apps/{id}/logs";
    let u = "/api/v1/apps/notes/logs";
    for i in 0..6 {
        let level = [None, Some(logs::Level::Info), Some(logs::Level::Warn)][i % 3];
        h.p.logs.push(
            "notes",
            logs::Entry {
                micros: logs::now_micros(),
                source: if i == 5 {
                    logs::Source::Lifecycle
                } else {
                    logs::Source::App
                },
                level,
                message: format!("line {i}"),
                fields: None,
            },
        );
    }
    let (s, b) = h.get(t, u, Some(&akey)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let messages = |b: &Value| -> Vec<String> {
        b["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["message"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(messages(&b)[0], "line 5");
    assert_eq!(b["next_cursor"], Value::Null);
    // Filters and paging.
    let (_, b) = h
        .get(t, &format!("{u}?source=lifecycle"), Some(BOOTSTRAP))
        .await;
    assert_eq!(messages(&b), ["line 5"]);
    let (_, b) = h.get(t, &format!("{u}?level=warn"), Some(BOOTSTRAP)).await;
    assert_eq!(messages(&b), ["line 5", "line 2"]);
    let (_, p1) = h.get(t, &format!("{u}?limit=4"), Some(BOOTSTRAP)).await;
    assert_eq!(messages(&p1).len(), 4);
    let cursor = p1["next_cursor"].as_str().unwrap().to_string();
    let (_, p2) = h
        .get(t, &format!("{u}?limit=4&cursor={cursor}"), Some(BOOTSTRAP))
        .await;
    assert_eq!(messages(&p2), ["line 1", "line 0"]);
    assert_eq!(p2["next_cursor"], Value::Null);
    let future = "2999-01-01T00:00:00Z";
    let (_, b) = h
        .get(t, &format!("{u}?since={future}"), Some(BOOTSTRAP))
        .await;
    assert!(messages(&b).is_empty());
    let (_, b) = h
        .get(
            t,
            &format!("{u}?until=2000-01-01T00:00:00Z"),
            Some(BOOTSTRAP),
        )
        .await;
    assert!(messages(&b).is_empty());
    for bad in [
        "limit=0",
        "limit=1001",
        "limit=x",
        "level=loud",
        "source=net",
        "since=yesterday",
        "cursor=abc",
    ] {
        let (s, b) = h.get(t, &format!("{u}?{bad}"), Some(BOOTSTRAP)).await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::BAD_REQUEST, "bad_request"),
            "{bad}"
        );
    }
    // Scope: another app's key sees 404, not another app's logs; unknown app is 404.
    let other_key = h.app_key("other").await;
    let (s, b) = h.get(t, u, Some(&other_key)).await;
    assert_eq!((s, code(&b)), (StatusCode::NOT_FOUND, "app_not_found"));
    let (s, b) = h.get(t, "/api/v1/apps/ghost/logs", Some(BOOTSTRAP)).await;
    assert_eq!((s, code(&b)), (StatusCode::NOT_FOUND, "app_not_found"));
    let (s, _) = h.get(t, u, None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    // An app key clears its own logs; one `logs_cleared` entry names the key.
    let (s, _, _) = h.api("DELETE", t, u, Some(&akey), None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, b) = h.get(t, u, Some(&akey)).await;
    assert_eq!(messages(&b), ["logs cleared"]);
    assert_eq!(b["entries"][0]["fields"]["event"], "app.logs_cleared");
    assert_eq!(b["entries"][0]["source"], "lifecycle");
    assert!(
        b["entries"][0]["fields"]["key_id"]
            .as_str()
            .unwrap()
            .starts_with("k_")
    );
    let (s, _, b) = h.api("DELETE", t, u, Some(&other_key), None).await;
    assert_eq!((s, code(&b)), (StatusCode::NOT_FOUND, "app_not_found"));
}

// ------------------------------------------------------------------ status, resources, restart

#[tokio::test]
async fn host_status_and_app_resources_are_live_and_labelled() {
    let h = Harness::new().await;
    h.create_app_with_base("notes").await;
    let (s, b) = h
        .get(
            "/api/v1/host/status",
            "/api/v1/host/status",
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert!(
        b["free_bytes"].as_u64().unwrap() > 0
            && b["total_bytes"].as_u64().unwrap() >= b["free_bytes"].as_u64().unwrap()
    );
    // D54: no cap configured on a fresh host, so the status reports null.
    assert_eq!(b["apps"].as_u64(), Some(1));
    assert!(b["max_active_workers"].is_null(), "{b}");
    let kinds: std::collections::HashMap<&str, &str> = b["limits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| (l["name"].as_str().unwrap(), l["kind"].as_str().unwrap()))
        .collect();
    assert_eq!(kinds["memory"], "reactive");
    assert_eq!(kinds["cpu"], "unsupported");
    assert_eq!(kinds["oom_preference"], "hard");
    assert_eq!(kinds["threads"], "hard");
    assert_eq!(kinds["max_active_workers"], "unsupported");
    assert_eq!(
        kinds["storage_allowance"],
        "hard-at-upload-reactive-otherwise"
    );
    // Host key only.
    let akey = h.app_key("notes").await;
    let (s, b) = h
        .get("/api/v1/host/status", "/api/v1/host/status", Some(&akey))
        .await;
    assert_eq!((s, code(&b)), (StatusCode::FORBIDDEN, "forbidden_scope"));
    // Per-app resources: live counters, a storage sample and the allowance.
    setting(&h, "notes", "PLATFORM_STORAGE_ALLOWANCE", "1048576").await;
    std::fs::write(
        h.p.app_dir("notes").join("pb_data").join("big"),
        vec![0u8; 2 * 1024 * 1024],
    )
    .unwrap();
    h.p.sample_resources(3).await;
    let (_, b) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/notes", Some(BOOTSTRAP))
        .await;
    let r = &b["resources"];
    assert_eq!(r["http_inflight"], 0);
    assert_eq!(r["sse_streams"], 0);
    assert_eq!(r["rss_bytes"], Value::Null, "no worker, no RSS");
    assert!(r["storage_bytes"]["data"].as_u64().unwrap() >= 2 * 1024 * 1024);
    assert_eq!(r["storage_allowance_bytes"], 1048576);
    assert_eq!(r["storage_over_allowance"], true);
    assert_eq!(r["last_activity_at"], Value::Null);
    let measured = h.p.stored_storage("notes").unwrap();
    let dir = h.close();
    let again = start(dir.path(), &[], Arc::new(FakeProvisioner::default()))
        .await
        .unwrap();
    assert_eq!(again.stored_storage("notes"), Some(measured));
}

#[tokio::test]
async fn upload_refuses_saturation_and_incomplete_storage_samples() {
    let h = Harness::new().await;
    h.create_app_with_base("notes").await;
    let slots = h.p.upload_slots.try_acquire_many(4).unwrap();
    let upload = || h.upload("notes", BOOTSTRAP, release_zip("1", "", &[]));
    let (s, b) = upload().await;
    assert_eq!((s, code(&b)), (StatusCode::SERVICE_UNAVAILABLE, "capacity"));
    drop(slots);
    setting(&h, "notes", "PLATFORM_STORAGE_ALLOWANCE", "10485760").await;
    let logs = h.p.app_dir("notes").join("logs");
    std::fs::remove_dir_all(&logs).unwrap();
    assert_eq!(upload().await.0, StatusCode::INTERNAL_SERVER_ERROR);
    std::fs::create_dir(logs).unwrap();
    assert_eq!(upload().await.0, StatusCode::CREATED);
}

#[tokio::test]
async fn upload_is_refused_past_the_allowance_and_floor_headroom_is_counted() {
    let h = Harness::new().await;
    h.create_app_with_base("notes").await;
    setting(&h, "notes", "PLATFORM_STORAGE_ALLOWANCE", "1048576").await;
    let big = noise(1_500_000);
    let zip = release_zip("1.0.0", "", &[("pb_public/big.bin", &big)]);
    let (s, b) = h.upload("notes", BOOTSTRAP, zip).await;
    assert_eq!(
        (s, code(&b)),
        (
            StatusCode::INSUFFICIENT_STORAGE,
            "storage_allowance_exceeded"
        ),
        "{b}"
    );
    assert_eq!(b["error"]["details"]["allowance_bytes"], 1048576);
    // Unlimited again: the same upload is accepted.
    setting(&h, "notes", "PLATFORM_STORAGE_ALLOWANCE", "unlimited").await;
    let zip = release_zip("1.0.0", "", &[("pb_public/big.bin", &big)]);
    assert_eq!(
        h.upload("notes", BOOTSTRAP, zip).await.0,
        StatusCode::CREATED
    );
    // A floor above the free space refuses uploads with the honest 507.
    let (s, _) = h
        .send(
            "PATCH",
            "/api/v1/host/settings",
            "/api/v1/host/settings",
            BOOTSTRAP,
            json!({"storage_floor_bytes": 1u64 << 49}),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let zip = release_zip("1.0.1", "", &[("pb_public/a.txt", b"a")]);
    let (s, b) = h.upload("notes", BOOTSTRAP, zip).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::INSUFFICIENT_STORAGE, "insufficient_storage"),
        "{b}"
    );
}

#[tokio::test]
async fn explicit_restart_needs_deploy_on_the_app_and_an_active_release() {
    let h = Harness::new().await;
    h.create_app_with_base("notes").await;
    let t = "/api/v1/apps/{id}/restart";
    let u = "/api/v1/apps/notes/restart";
    // D64: an app key restarts only an app on which it holds Deploy; an explicit
    // no-duty entry is refused, and the legacy Deploy bundle reaches the same handler a
    // host key does (this app has no active release).
    let (s, made) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": "no duty", "scope": {"type": "app", "app": "notes", "permissions": {}}}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{made}");
    let (s, _, b) = h
        .api("POST", t, u, Some(made["token"].as_str().unwrap()), None)
        .await;
    assert_eq!((s, code(&b)), (StatusCode::FORBIDDEN, "forbidden_scope"));
    let akey = h.app_key("notes").await;
    let (s, _, b) = h.api("POST", t, u, Some(&akey), None).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::CONFLICT, "app_undeployed"),
        "{b}"
    );
    let (s, _, b) = h
        .api(
            "POST",
            t,
            "/api/v1/apps/ghost/restart",
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert_eq!((s, code(&b)), (StatusCode::NOT_FOUND, "app_not_found"));
    let (s, _, b) = h.api("POST", t, u, Some(BOOTSTRAP), None).await;
    assert_eq!((s, code(&b)), (StatusCode::CONFLICT, "app_undeployed"));
    // Busy: the operation lock answers 409 immediately.
    let rt = h.p.existing_runtime("notes").unwrap();
    let guard = rt.op_lock.clone().try_lock_owned().unwrap();
    let (s, _, b) = h.api("POST", t, u, Some(BOOTSTRAP), None).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::CONFLICT, "operation_in_progress")
    );
    drop(guard);
}

// ------------------------------------------------------------------ lifecycle

#[tokio::test]
async fn transient_start_and_stop_act_on_the_worker_and_leave_the_mode_alone() {
    // D53: the dashboard's Start/Stop are runtime actions, not mode writes. Start wakes the
    // app the way a request does, Stop drains and stops the worker, and neither persists
    // anything, so the next request resumes the app's normal lifecycle.
    let h = Harness::new().await;
    h.create_app_with_base("notes").await;
    // `notes` stays undeployed: no active release, so it has nothing to start.

    // Start refuses an app with no active release, and says why.
    let (s, _, b) = h
        .api(
            "POST",
            "/api/v1/apps/{id}/start",
            "/api/v1/apps/notes/start",
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::CONFLICT, "app_not_startable"),
        "{b}"
    );

    // Stop on a stopped app is a no-op that still answers 200 (nothing to stop).
    let (s, _, b) = h
        .api(
            "POST",
            "/api/v1/apps/{id}/stop",
            "/api/v1/apps/notes/stop",
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["runtime"], "stopped");

    // With a worker running, Stop stops it and writes nothing about the app's mode.
    let running = seed_running(&h, "live", "on-demand").await;
    assert_eq!(running.runtime_name(), "running");
    let (s, _, b) = h
        .api(
            "POST",
            "/api/v1/apps/{id}/stop",
            "/api/v1/apps/live/stop",
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["runtime"], "stopped");
    assert_eq!(b["mode"], "on-demand", "Stop must not disable the app");
    assert!(running.worker.lock().await.is_none(), "the worker is gone");
    let mode =
        h.p.db
            .with({
                let id = "live".to_string();
                move |c| db::get_variable(c, &id, "PLATFORM_MODE")
            })
            .unwrap();
    assert_eq!(
        mode.as_deref(),
        Some("on-demand"),
        "Stop writes no PLATFORM_MODE change"
    );

    // A disabled app never starts, whatever the button says.
    seed_running(&h, "off", "disabled").await;
    let (s, _, b) = h
        .api(
            "POST",
            "/api/v1/apps/{id}/start",
            "/api/v1/apps/off/start",
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::CONFLICT, "app_not_startable"),
        "{b}"
    );
    assert_eq!(b["error"]["state"]["mode"], "disabled");

    // Explicit Stop must survive subsequent reconciliation passes.
    let always = seed_running(&h, "always", "always-on").await;
    let (s, _, b) = h
        .api(
            "POST",
            "/api/v1/apps/{id}/stop",
            "/api/v1/apps/always/stop",
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["mode"], "always-on");
    assert_eq!(b["runtime"], "stopped");
    h.p.reconcile_once().await;
    h.p.reconcile_once().await;
    assert_eq!(always.runtime_name(), "stopped");
    assert_eq!(always.cooldown.lock().unwrap().remaining(), None);

    // D64: both need Deploy on this app; a key with an explicit no-duty entry is refused.
    let (s, made) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": "no duty", "scope": {"type": "app", "app": "live", "permissions": {}}}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{made}");
    let akey = made["token"].as_str().unwrap().to_string();
    for verb in ["start", "stop"] {
        let template = if verb == "start" {
            "/api/v1/apps/{id}/start"
        } else {
            "/api/v1/apps/{id}/stop"
        };
        let (s, _, b) = h
            .api(
                "POST",
                template,
                &format!("/api/v1/apps/live/{verb}"),
                Some(&akey),
                None,
            )
            .await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::FORBIDDEN, "forbidden_scope"),
            "a key without Deploy cannot {verb} its app"
        );
    }
}

/// One app's lifecycle entries (newest first), as served by the logs API.
async fn lifecycle_entries(h: &Harness, app: &str) -> Vec<Value> {
    let (_, b) = h
        .get(
            "/api/v1/apps/{id}/logs",
            &format!("/api/v1/apps/{app}/logs?source=lifecycle"),
            Some(BOOTSTRAP),
        )
        .await;
    b["entries"].as_array().unwrap().clone()
}

fn entries_named<'a>(entries: &'a [Value], event: &str) -> Vec<&'a Value> {
    entries
        .iter()
        .filter(|e| e["fields"]["event"] == event)
        .collect()
}

#[tokio::test]
async fn lifecycle_reasons_name_the_initiator_once_per_transition() {
    // D55: the initiator of each actual start/stop is in `fields.reason` and
    // in the message; a no-op start/stop logs nothing.
    let h = Harness::new().await;
    // A routed request whose wake fails to launch (no release directory)
    // records the request as the initiator of the failed start.
    h.create_app_with_base("req").await;
    h.p.db.with(|c| {
        c.execute(
            "UPDATE apps SET lifecycle='deployed', active_version='1', health='ok' WHERE id='req'",
            [],
        )
        .unwrap()
    });
    h.p.reload_routes().await.unwrap();
    let (s, _, b) = from_peer(&h.shared, Some("203.0.113.5"), "req.apps.test", "/", &[]).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::SERVICE_UNAVAILABLE, "app_unavailable"),
        "{b}"
    );
    let entries = lifecycle_entries(&h, "req").await;
    let failed = entries_named(&entries, "app.start_failed");
    assert_eq!(failed.len(), 1, "{entries:?}");
    assert_eq!(failed[0]["fields"]["reason"], "request", "{}", failed[0]);
    assert!(
        failed[0]["message"].as_str().unwrap().contains("(request)"),
        "{}",
        failed[0]["message"]
    );

    // The transient start operation is its own initiator (`start_now`), even
    // through the same wake path.
    h.create_app_with_base("ops").await;
    h.p.db.with(|c| {
        c.execute(
            "UPDATE apps SET lifecycle='deployed', active_version='1', health='ok' WHERE id='ops'",
            [],
        )
        .unwrap()
    });
    h.p.reload_routes().await.unwrap();
    let (s, _, b) = h
        .api(
            "POST",
            "/api/v1/apps/{id}/start",
            "/api/v1/apps/ops/start",
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{b}");
    let entries = lifecycle_entries(&h, "ops").await;
    let failed = entries_named(&entries, "app.start_failed");
    assert_eq!(failed.len(), 1, "{entries:?}");
    assert_eq!(failed[0]["fields"]["reason"], "start_now", "{}", failed[0]);
    assert!(
        failed[0]["message"]
            .as_str()
            .unwrap()
            .contains("(start_now)"),
        "{}",
        failed[0]["message"]
    );

    // Start on a running worker and Stop on a stopped one are no-ops: no
    // entries. The one real stop is recorded once, as `stop_now`.
    let live = seed_running(&h, "live", "on-demand").await;
    let (s, _, b) = h
        .api(
            "POST",
            "/api/v1/apps/{id}/start",
            "/api/v1/apps/live/start",
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(live.generation.load(Ordering::Relaxed), 1, "not restarted");
    let entries = lifecycle_entries(&h, "live").await;
    assert!(
        entries_named(&entries, "app.worker_started").is_empty(),
        "{entries:?}"
    );
    assert!(
        entries_named(&entries, "app.start_failed").is_empty(),
        "{entries:?}"
    );
    for _ in 0..2 {
        let (s, _, b) = h
            .api(
                "POST",
                "/api/v1/apps/{id}/stop",
                "/api/v1/apps/live/stop",
                Some(BOOTSTRAP),
                None,
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{b}");
    }
    let entries = lifecycle_entries(&h, "live").await;
    let stopped = entries_named(&entries, "app.worker_stopped");
    assert_eq!(stopped.len(), 1, "{entries:?}");
    assert_eq!(stopped[0]["fields"]["reason"], "stop_now", "{}", stopped[0]);
    assert_eq!(stopped[0]["message"], "worker stopped (stop_now)");

    // A worker that exits on its own is a crash with its cause, never a
    // graceful stop.
    let dead = seed_running(&h, "dead", "on-demand").await;
    {
        let mut slot = dead.worker.lock().await;
        let w = slot.as_mut().unwrap();
        w.child.start_kill().unwrap();
        let _ = w.child.wait().await;
    }
    h.p.reconcile_once().await;
    assert_eq!(dead.runtime_name(), "stopped");
    let entries = lifecycle_entries(&h, "dead").await;
    let crashed = entries_named(&entries, "app.crashed");
    assert_eq!(crashed.len(), 1, "{entries:?}");
    assert_eq!(crashed[0]["fields"]["reason"], "crashed", "{}", crashed[0]);
    assert!(!crashed[0]["fields"]["status"].as_str().unwrap().is_empty());
    assert!(
        crashed[0]["message"]
            .as_str()
            .unwrap()
            .contains("worker exited on its own")
    );
    assert!(
        entries_named(&entries, "app.worker_stopped").is_empty(),
        "{entries:?}"
    );

    // An ordinary worker that idles out says `idle`.
    let idle_rt = seed_running(&h, "idleapp", "on-demand").await;
    setting(&h, "idleapp", "PLATFORM_IDLE_TIMEOUT", "1").await;
    h.p.reconcile_once().await;
    assert_eq!(idle_rt.runtime_name(), "stopped");
    let entries = lifecycle_entries(&h, "idleapp").await;
    let stopped = entries_named(&entries, "app.worker_stopped");
    assert_eq!(stopped.len(), 1, "{entries:?}");
    assert_eq!(stopped[0]["fields"]["reason"], "idle", "{}", stopped[0]);
}

#[tokio::test]
async fn eviction_takes_only_the_least_recently_used_genuinely_idle_worker() {
    let h = Harness::with(&[("MANAGEMENT_KEY", BOOTSTRAP.to_string())]).await;
    h.create_app_with_base("requester").await;
    let busy = seed_running(&h, "busy", "on-demand").await;
    let sse = seed_running(&h, "sse", "on-demand").await;
    let always = seed_running(&h, "always", "always-on").await;
    let locked = seed_running(&h, "locked", "on-demand").await;
    let fresh = seed_running(&h, "fresh", "on-demand").await;
    let newer = seed_running(&h, "newer", "on-demand").await;
    let older = seed_running(&h, "older", "on-demand").await;
    let requester = h.p.existing_runtime("requester").unwrap();
    // Cap: exactly what is running.
    h.p.capacity.max.store(7, Ordering::SeqCst);
    assert!(h.p.capacity.try_acquire().is_none(), "the host is full");
    busy.inflight.store(1, Ordering::SeqCst);
    busy.ordinary_inflight.store(1, Ordering::SeqCst);
    sse.inflight.store(1, Ordering::SeqCst); // an SSE stream: in flight, not ordinary
    let _op = locked.op_lock.clone().try_lock_owned().unwrap(); // transitioning
    // Served a request "just now" for the whole test (a future instant never counts as idle).
    *fresh.last.lock().unwrap() = Instant::now() + Duration::from_secs(600);
    *newer.last.lock().unwrap() = Instant::now() - Duration::from_secs(20);
    *older.last.lock().unwrap() = Instant::now() - Duration::from_secs(90);
    let _ = &always;
    let guard =
        h.p.evict_idle(&requester)
            .await
            .expect("an idle worker exists");
    assert_eq!(
        older.runtime_name(),
        "stopped",
        "the least recently used idle worker went"
    );
    for (name, rt) in [
        ("busy", &busy),
        ("sse", &sse),
        ("always", &always),
        ("locked", &locked),
        ("fresh", &fresh),
        ("newer", &newer),
    ] {
        assert_eq!(rt.runtime_name(), "running", "{name} must survive");
        assert!(rt.worker.lock().await.is_some(), "{name}");
    }
    assert!(older.worker.lock().await.is_none());
    drop(guard);
    // Next: only "newer" is both idle and old enough ("fresh" is too recent).
    let guard = h.p.evict_idle(&requester).await.expect("newer is idle");
    assert_eq!(newer.runtime_name(), "stopped");
    drop(guard);
    assert!(
        h.p.evict_idle(&requester).await.is_none(),
        "nothing else is eligible: 503, no queue"
    );
    // The eviction left lifecycle entries behind.
    let (_, b) = h
        .get(
            "/api/v1/apps/{id}/logs",
            "/api/v1/apps/older/logs?source=lifecycle",
            Some(BOOTSTRAP),
        )
        .await;
    let events: Vec<_> = b["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["fields"]["event"].as_str().unwrap().to_string())
        .collect();
    assert!(
        events.contains(&"app.evicted".to_string())
            && events.contains(&"app.worker_stopped".to_string()),
        "{events:?}"
    );
}

#[tokio::test]
async fn a_wake_at_capacity_with_no_idle_worker_answers_503_without_queueing() {
    let h = Harness::new().await;
    h.create_app_with_base("one").await;
    let busy = seed_running(&h, "busy", "on-demand").await;
    busy.inflight.store(1, Ordering::SeqCst);
    busy.ordinary_inflight.store(1, Ordering::SeqCst);
    let a = "UPDATE apps SET lifecycle='deployed', active_version='1', health='ok' WHERE id='one'";
    h.p.db.with(|c| c.execute(a, []).unwrap());
    h.p.reload_routes().await.unwrap();
    // The cap is one (set after the reload, which re-reads the host setting): the only worker is busy.
    h.p.capacity.max.store(1, Ordering::SeqCst);
    let started = Instant::now();
    let (s, _, b) = from_peer(&h.shared, Some("203.0.113.5"), "one.apps.test", "/", &[]).await;
    assert_eq!((s, code(&b)), (StatusCode::SERVICE_UNAVAILABLE, "capacity"));
    assert!(started.elapsed() < Duration::from_secs(2), "no queue");
    assert_eq!(busy.runtime_name(), "running");
}

#[tokio::test]
async fn failed_starts_begin_a_cooldown_that_wakes_and_always_on_both_respect() {
    let h = Harness::new().await;
    h.create_app_with_base("notes").await;
    h.p.db.with(|c| {
        c.execute("UPDATE apps SET lifecycle='deployed', active_version='1', health='ok' WHERE id='notes'", [])
            .unwrap()
    });
    h.p.reload_routes().await.unwrap();
    // The release directory does not exist, so the first wake fails to start.
    let (s, _, b) = from_peer(&h.shared, Some("203.0.113.5"), "notes.apps.test", "/", &[]).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::SERVICE_UNAVAILABLE, "app_unavailable")
    );
    let rt = h.p.existing_runtime("notes").unwrap();
    let c = rt
        .cooldown
        .lock()
        .unwrap()
        .remaining()
        .expect("cooling down");
    assert!(
        c <= Duration::from_secs(5) && c > Duration::from_secs(3),
        "{c:?}"
    );
    // During the cooldown nothing is started and Retry-After says when to come back.
    let (s, hd, b) = from_peer(&h.shared, Some("203.0.113.5"), "notes.apps.test", "/", &[]).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::SERVICE_UNAVAILABLE, "app_unavailable")
    );
    assert!(
        b["error"]["message"]
            .as_str()
            .unwrap()
            .contains("cooling down"),
        "{b}"
    );
    let retry: u64 = hd["retry-after"].to_str().unwrap().parse().unwrap();
    assert!((1..=6).contains(&retry), "{retry}");
    assert_eq!(rt.cooldown.lock().unwrap().failures, 1);
    // The lifecycle log records the failure and the cooldown.
    let (_, b) = h
        .get(
            "/api/v1/apps/{id}/logs",
            "/api/v1/apps/notes/logs?source=lifecycle",
            Some(BOOTSTRAP),
        )
        .await;
    let events: Vec<_> = b["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["fields"]["event"].as_str())
        .collect();
    assert!(
        events.contains(&"app.start_failed") && events.contains(&"app.cooldown_started"),
        "{events:?}"
    );
    // The always-on reconciler waits too: no second failure is counted while it cools down.
    setting(&h, "notes", "PLATFORM_MODE", "always-on").await;
    h.p.reconcile_once().await;
    h.p.reconcile_once().await;
    assert_eq!(rt.cooldown.lock().unwrap().failures, 1);
    // An explicit operator action clears it (D30); here the variable restart path does.
    rt.cooldown.lock().unwrap().clear();
    h.p.reconcile_once().await;
    assert_eq!(
        rt.cooldown.lock().unwrap().failures,
        1,
        "a fresh failure starts the count again"
    );
}

#[tokio::test]
async fn enable_and_disable_endpoints_switch_the_app_and_a_browser_gets_a_page() {
    let h = Harness::new().await;
    let rt = seed_running(&h, "notes", "always-on").await;
    let post = |verb: &'static str, key: Option<&'static str>| {
        let h = &h;
        async move {
            let template = format!("/api/v1/apps/{{id}}/{verb}");
            h.api(
                "POST",
                &template,
                &format!("/api/v1/apps/notes/{verb}"),
                key,
                None,
            )
            .await
        }
    };
    let (s, _, b) = post("disable", Some(BOOTSTRAP)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(
        (b["mode"].as_str(), b["runtime"].as_str()),
        (Some("disabled"), Some("stopped"))
    );
    assert!(rt.worker.lock().await.is_none());
    // Idempotent, and Start is refused while disabled.
    let (s, _, b) = post("disable", Some(BOOTSTRAP)).await;
    assert_eq!((s, b["mode"].as_str()), (StatusCode::OK, Some("disabled")));
    let (s, _, b) = post("start", Some(BOOTSTRAP)).await;
    assert_eq!((s, code(&b)), (StatusCode::CONFLICT, "app_not_startable"));
    // JSON for an API client, a plain HTML page for a browser; neither wakes anything.
    let (s, _, b) = from_peer(&h.shared, Some("203.0.113.5"), "notes.apps.test", "/", &[]).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::SERVICE_UNAVAILABLE, "app_disabled")
    );
    let (s, hd, b) = from_peer(
        &h.shared,
        Some("203.0.113.5"),
        "notes.apps.test",
        "/",
        &[("accept", "text/html,application/xhtml+xml")],
    )
    .await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
    assert!(
        hd["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/html")
    );
    assert!(b.as_str().unwrap().contains("Application disabled"), "{b}");
    assert!(rt.worker.lock().await.is_none());
    // Enable returns the app to on-demand and starts nothing.
    let (s, _, b) = post("enable", Some(BOOTSTRAP)).await;
    assert_eq!((s, b["mode"].as_str()), (StatusCode::OK, Some("on-demand")));
    let (s, _, b) = post("enable", Some(BOOTSTRAP)).await;
    assert_eq!((s, b["mode"].as_str()), (StatusCode::OK, Some("on-demand")));
    // An app key needs Deploy on this app.
    let (s, made) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": "no duty", "scope": {"type": "app", "app": "notes", "permissions": {}}}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{made}");
    let nokey: &'static str =
        Box::leak(made["token"].as_str().unwrap().to_string().into_boxed_str());
    let (s, _, b) = post("disable", Some(nokey)).await;
    assert_eq!((s, code(&b)), (StatusCode::FORBIDDEN, "forbidden_scope"));
    let (s, made) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": "deployer", "scope": {"type": "app", "app": "notes"}}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{made}");
    let dkey: &'static str =
        Box::leak(made["token"].as_str().unwrap().to_string().into_boxed_str());
    let (s, _, b) = post("disable", Some(dkey)).await;
    assert_eq!((s, b["mode"].as_str()), (StatusCode::OK, Some("disabled")));
    let (s, _, b) = post("enable", Some(dkey)).await;
    assert_eq!((s, b["mode"].as_str()), (StatusCode::OK, Some("on-demand")));
}

#[tokio::test]
async fn disabling_an_app_drains_ordinary_requests_then_stops_the_worker() {
    let h = Harness::new().await;
    let rt = seed_running(&h, "notes", "on-demand").await;
    // One ordinary request is in flight and finishes after ~600 ms.
    rt.inflight.store(1, Ordering::SeqCst);
    rt.ordinary_inflight.store(1, Ordering::SeqCst);
    let finishing = rt.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(600)).await;
        finishing.ordinary_inflight.store(0, Ordering::SeqCst);
        finishing.inflight.store(0, Ordering::SeqCst);
    });
    let started = Instant::now();
    let (s, b) = set_var(&h, "notes", "PLATFORM_MODE", json!({"value": "disabled"})).await;
    let took = started.elapsed();
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["restart"]["outcome"], "stopped");
    assert_eq!(b["state"]["mode"], "disabled");
    assert_eq!(b["state"]["runtime"], "stopped");
    assert_eq!(b["state"]["lifecycle"], "deployed");
    assert!(
        took >= Duration::from_millis(500) && took < Duration::from_secs(4),
        "{took:?}"
    );
    assert!(rt.worker.lock().await.is_none());
    // The hostname now answers `disabled`, and capacity is back.
    h.set_base_domain("apps.test").await;
    let (s, _, b) = from_peer(&h.shared, Some("203.0.113.5"), "notes.apps.test", "/", &[]).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::SERVICE_UNAVAILABLE, "app_disabled")
    );
    assert_eq!(h.p.capacity.active.load(Ordering::SeqCst), 0);
    // Re-enabling starts nothing by itself.
    let (s, b) = set_var(&h, "notes", "PLATFORM_MODE", json!({"value": "on-demand"})).await;
    assert_eq!(
        (s, b["restart"]["outcome"].as_str()),
        (StatusCode::OK, Some("dormant"))
    );
}

#[tokio::test]
async fn the_drain_is_bounded_at_five_seconds_and_sse_does_not_hold_it() {
    let h = Harness::new().await;
    let rt = seed_running(&h, "notes", "always-on").await;
    // One SSE stream (in flight, not ordinary) never delays the drain.
    rt.inflight.store(1, Ordering::SeqCst);
    let started = Instant::now();
    let (s, b) = set_var(&h, "notes", "PLATFORM_MODE", json!({"value": "disabled"})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    // A stuck ordinary request holds the drain for its 5 s bound and no longer.
    let rt = seed_running(&h, "stuck", "on-demand").await;
    rt.inflight.store(1, Ordering::SeqCst);
    rt.ordinary_inflight.store(1, Ordering::SeqCst);
    let started = Instant::now();
    let (s, _) = set_var(&h, "stuck", "PLATFORM_MODE", json!({"value": "disabled"})).await;
    let took = started.elapsed();
    assert_eq!(s, StatusCode::OK);
    assert!(
        took >= Duration::from_millis(4800) && took < Duration::from_secs(9),
        "{took:?}"
    );
}

#[tokio::test]
async fn the_reconciler_never_stops_a_worker_under_an_operation_and_stops_idle_ones() {
    let h = Harness::new().await;
    let rt = seed_running(&h, "notes", "on-demand").await;
    setting(&h, "notes", "PLATFORM_IDLE_TIMEOUT", "1").await;
    // Under the operation lock the reconciler leaves the worker alone, however idle.
    let guard = rt.op_lock.clone().try_lock_owned().unwrap();
    h.p.reconcile_once().await;
    assert_eq!(rt.runtime_name(), "running");
    drop(guard);
    // With a request in flight it also stays; once quiet it is stopped for being idle.
    rt.inflight.store(1, Ordering::SeqCst);
    h.p.reconcile_once().await;
    assert_eq!(rt.runtime_name(), "running");
    rt.inflight.store(0, Ordering::SeqCst);
    h.p.reconcile_once().await;
    assert_eq!(rt.runtime_name(), "stopped");
    let (_, b) = h
        .get(
            "/api/v1/apps/{id}/logs",
            "/api/v1/apps/notes/logs?source=lifecycle",
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(b["entries"][0]["fields"]["reason"], "idle", "{b}");
}

#[tokio::test]
async fn a_worker_that_dies_quickly_counts_against_the_cooldown() {
    let h = Harness::new().await;
    let rt = seed_running(&h, "notes", "on-demand").await;
    // The worker is killed by a signal (kill -9, an OOM kill) before it is stable. It was never
    // observed to fail a start and the request it died under is owed a respawn, so the death does
    // not cool the app down: a request after the kill must be able to start a fresh worker rather
    // than wait out a 503. The reconciler reaps it and leaves the restart to the next wake.
    {
        let mut slot = rt.worker.lock().await;
        let w = slot.as_mut().unwrap();
        w.child.start_kill().unwrap();
        let _ = w.child.wait().await;
    }
    h.p.reconcile_once().await;
    assert_eq!(rt.runtime_name(), "stopped");
    assert_eq!(
        rt.cooldown.lock().unwrap().failures,
        0,
        "a signal death is re-tried, not counted before the respawn"
    );
    // The respawn is what gets counted: a start that fails now cools the app down, so an
    // unrecoverable crash loop cannot start forever.
    h.p.note_start_failure(&rt);
    assert_eq!(rt.cooldown.lock().unwrap().failures, 1);
    assert!(rt.cooldown.lock().unwrap().remaining().is_some());
    rt.cooldown.lock().unwrap().clear();
    let (_, b) = h
        .get(
            "/api/v1/apps/{id}/logs",
            "/api/v1/apps/notes/logs?source=lifecycle",
            Some(BOOTSTRAP),
        )
        .await;
    let events: Vec<_> = b["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["fields"]["event"].as_str())
        .collect();
    assert!(events.contains(&"app.crashed"), "{events:?}");
}

#[tokio::test]
async fn unlimited_apps_refresh_hourly_and_after_changes() {
    let h = Harness::new().await;
    h.create_app_with_base("notes").await;
    h.p.sample_resources(3).await;
    let initial = h.p.stored_storage("notes").unwrap();
    let rt = h.p.existing_runtime("notes").unwrap();
    let age = |secs| {
        rt.sample.lock().unwrap().storage_enforced_at =
            Some(std::time::Instant::now() - Duration::from_secs(secs));
    };
    std::fs::write(h.p.app_dir("notes").join("pb_data/new"), [1; 100]).unwrap();
    age(120);
    h.p.sample_resources(7).await;
    assert_eq!(h.p.stored_storage("notes").unwrap(), initial);
    age(3601);
    h.p.sample_resources(11).await;
    assert_eq!(
        h.p.stored_storage("notes").unwrap().data,
        initial.data + 100
    );
    std::fs::remove_file(h.p.app_dir("notes").join("pb_data/new")).unwrap();
    rt.sample.lock().unwrap().pending_scan = Some("deploy");
    h.p.sample_resources(12).await;
    assert_eq!(h.p.stored_storage("notes").unwrap().data, initial.data);
}

#[tokio::test]
async fn websocket_uses_app_policy_and_stream_slots_until_worker_exit() {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
    };
    async fn head(io: &mut TcpStream) -> String {
        let mut data = Vec::new();
        while !data.ends_with(b"\r\n\r\n") {
            data.push(io.read_u8().await.unwrap());
        }
        String::from_utf8(data).unwrap().to_ascii_lowercase()
    }

    let h = Harness::new().await;
    let worker = TcpListener::bind("127.0.0.1:0").await.unwrap();
    h.p.runtime_for("chat", worker.local_addr().unwrap().port());
    let rt = seed_running(&h, "chat", "on-demand").await;
    let headers = [
        ("connection", "keep-alive, UpGrade"),
        ("upgrade", "WebSocket"),
        ("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ=="),
        ("sec-websocket-version", "13"),
    ];
    for (host, path, status) in [
        (MGMT, "/api/v1/info", StatusCode::BAD_REQUEST),
        ("other.apps.test", "/", StatusCode::NOT_FOUND),
        ("chat.apps.test", "/_/", StatusCode::FORBIDDEN),
    ] {
        assert_eq!(
            from_peer(&h.shared, None, host, path, &headers).await.0,
            status
        );
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = h.shared.clone();
    let server = tokio::spawn(async move {
        platform_gateway::server::serve_http1(listener, router)
            .await
            .unwrap()
    });
    let grant = platform_gateway::sessions::grant_cookie_name(true);
    let request = format!(
        "GET /chat?q=1 HTTP/1.1\r\nHost: chat.apps.test\r\n\
         Connection: Upgrade\r\nUpgrade: websocket\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\
         Sec-WebSocket-Protocol: chat\r\nOrigin: https://chat.apps.test\r\n\
         Authorization: Bearer sample\r\nCookie: {grant}=private; user=ok\r\n\
         X-Forwarded-For: spoofed\r\n\r\n"
    );
    let reply = "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
                 Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\
                 Sec-WebSocket-Protocol: chat\r\nSet-Cookie: a=b; Domain=apps.test\r\n\r\n";
    let host_slots = h.p.streams.available_permits();
    tokio::time::timeout(Duration::from_secs(5), async {
        for (expected, worker_exit) in [(502, false), (503, false), (101, false), (101, true)] {
            let full = (expected == 503).then(|| {
                rt.streams
                    .clone()
                    .try_acquire_many_owned(APP_STREAMS as u32)
                    .unwrap()
            });
            let mut client = TcpStream::connect(addr).await.unwrap();
            client.write_all(request.as_bytes()).await.unwrap();
            let (mut upstream, _) = worker.accept().await.unwrap();
            let sent = head(&mut upstream).await;
            for field in [
                "get /chat?q=1 ",
                "host: chat.apps.test",
                "authorization: bearer sample",
                "cookie: user=ok",
                "origin: https://chat.apps.test",
                "upgrade: websocket",
                "sec-websocket-protocol: chat",
            ] {
                assert!(sent.contains(field), "{sent}");
            }
            assert!(!sent.contains("private") && !sent.contains("spoofed"));
            let mut bytes = if expected == 502 {
                reply.replace("s3pP", "oops")
            } else {
                reply.to_owned()
            }
            .into_bytes();
            bytes.extend_from_slice(b"\x82\x02hi");
            upstream.write_all(&bytes).await.unwrap();
            let result = head(&mut client).await;
            assert!(
                result.starts_with(&format!("http/1.1 {expected} ")),
                "{result}"
            );
            drop(full);
            if expected == 503 {
                assert!(result.contains("retry-after: 5"));
            }
            if expected != 101 {
                assert_eq!(h.p.streams.available_permits(), host_slots);
                continue;
            }
            assert!(result.contains("sec-websocket-protocol: chat"));
            assert!(result.contains("set-cookie: a=b") && !result.contains("domain="));
            let mut frame = [0; 4];
            client.read_exact(&mut frame).await.unwrap();
            assert_eq!(&frame, b"\x82\x02hi");
            let ping = b"\x89\x80abcd";
            client.write_all(ping).await.unwrap();
            let mut got = [0; 6];
            upstream.read_exact(&mut got).await.unwrap();
            assert_eq!(&got, ping);
            assert_eq!(rt.streams.available_permits(), APP_STREAMS - 1);
            assert_eq!(rt.requests.available_permits(), APP_REQUESTS);
            assert_eq!(rt.ordinary_inflight.load(Ordering::Acquire), 0);
            assert_eq!(rt.inflight.load(Ordering::Acquire), 1);
            assert_eq!(h.p.streams.available_permits(), host_slots - 1);
            if worker_exit {
                rt.worker.lock().await.take();
                assert_eq!(client.read(&mut frame).await.unwrap(), 0);
            } else {
                // A normal close frame is relayed before the peer disconnects.
                upstream.write_all(b"\x88\x02\x03\xe8").await.unwrap();
                client.read_exact(&mut frame).await.unwrap();
                assert_eq!(&frame, b"\x88\x02\x03\xe8");
                drop(client);
                assert_eq!(upstream.read(&mut frame).await.unwrap(), 0);
            }
            assert_eq!(h.p.streams.available_permits(), host_slots);
            assert_eq!(rt.inflight.load(Ordering::Acquire), 0);
            assert_eq!(rt.streams.available_permits(), APP_STREAMS);
        }
    })
    .await
    .unwrap();
    server.abort();
}

/// D148: the listener serves HTTP/1 only. An HTTP/2 connection preface gets no HTTP/2
/// answer, an h2c upgrade request is refused, and an ordinary HTTP/1.1 request is served.
#[tokio::test]
async fn the_listener_speaks_http1_only() {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };
    let h = Harness::new().await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = h.shared.clone();
    let server = tokio::spawn(async move {
        platform_gateway::server::serve_http1(listener, router)
            .await
            .unwrap()
    });
    let raw = |bytes: &'static [u8]| async move {
        let mut io = tokio::net::TcpStream::connect(addr).await.unwrap();
        io.write_all(bytes).await.unwrap();
        let mut out = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(3), io.read_to_end(&mut out)).await;
        String::from_utf8_lossy(&out).into_owned()
    };
    // The HTTP/2 connection preface (h2c prior knowledge) is never answered in HTTP/2.
    let preface = raw(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n").await;
    assert!(
        !preface.starts_with("HTTP/2")
            && (preface.is_empty() || preface.starts_with("HTTP/1.1 400")),
        "{preface:?}"
    );
    // An h2c upgrade request is a malformed upgrade here, refused with 400.
    let upgrade = raw(b"GET /api/v1/info HTTP/1.1\r\nHost: manage.example.test\r\nConnection: Upgrade, HTTP2-Settings\r\nUpgrade: h2c\r\nHTTP2-Settings: AAMAAABkAAQAAP__\r\n\r\n").await;
    assert!(upgrade.starts_with("HTTP/1.1 400"), "{upgrade:?}");
    // HTTP/1.1 still works on the same listener.
    let ok =
        raw(b"GET /api/v1/info HTTP/1.1\r\nHost: manage.example.test\r\nConnection: close\r\n\r\n")
            .await;
    assert!(ok.starts_with("HTTP/1.1 200"), "{ok:?}");
    assert!(!ok.to_ascii_lowercase().contains("upgrade:"));
    server.abort();
}
