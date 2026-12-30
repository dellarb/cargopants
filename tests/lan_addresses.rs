//! D152: temporary LAN addresses when nothing about the address is configured.

mod common;

use axum::{Router, body::Body, http::Request};
use common::*;
use platform_gateway::config::{Config, DEFAULT_MANAGEMENT_HOST};
use platform_gateway::platform::Platform;
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};

const IP: &str = "192.168.1.20";
const LAN: &str = "192-168-1-20.sslip.io";

async fn start_with(dir: &Path, extra: &[(&str, &str)]) -> (Arc<Platform>, Router) {
    let mut vars = vec![
        ("DATA_DIR".to_string(), dir.display().to_string()),
        ("LISTEN".to_string(), "127.0.0.1:0".to_string()),
        ("MANAGEMENT_KEY".to_string(), BOOTSTRAP.to_string()),
    ];
    vars.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    seed_runtimes(dir);
    let p = platform_gateway::startup::build(
        Config::from_pairs(&vars).unwrap(),
        paths(dir),
        Arc::new(FakeProvisioner::default()),
    )
    .await
    .unwrap();
    let router = Harness::shared_router(&p);
    (p, router)
}

/// (status, headers, JSON body or null)
async fn call(
    router: &Router,
    method: &str,
    host: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Value,
) -> (u16, axum::http::HeaderMap, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header("host", host)
        .header("content-type", "application/json");
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let req = req.body(Body::from(body.to_string())).unwrap();
    let resp = tower::ServiceExt::oneshot(router.clone(), req)
        .await
        .unwrap();
    let (parts, body) = resp.into_parts();
    let bytes = axum::body::to_bytes(body, 1 << 20).await.unwrap();
    (
        parts.status.as_u16(),
        parts.headers,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

/// Signs in at `host`; returns the session cookie and CSRF token.
async fn sign_in(router: &Router, host: &str) -> (String, String) {
    let (s, h, b) = call(
        router,
        "POST",
        host,
        "/api/v1/sessions",
        &[],
        json!({"key": BOOTSTRAP}),
    )
    .await;
    assert_eq!(s, 201, "{b}");
    let cookie = h["set-cookie"].to_str().unwrap();
    assert!(!cookie.to_ascii_lowercase().contains("domain="), "{cookie}");
    (
        cookie.split(';').next().unwrap().to_string(),
        b["csrf_token"].as_str().unwrap().to_string(),
    )
}

async fn status(router: &Router, host: &str) -> (u16, Value) {
    let (s, _, b) = call(router, "GET", host, "/api/v1/info", &[], json!({})).await;
    (s, b["error"]["code"].clone())
}

#[tokio::test]
async fn a_signed_in_lan_visit_names_apps_under_the_address_and_nothing_else_does() {
    let dir = tempfile::tempdir().unwrap();
    let (p, router) = start_with(dir.path(), &[]).await;
    // D128: the advice for a permanent install names the secure cookie, not only the domain.
    let notice = platform_gateway::startup::address_notice(&p);
    assert!(notice.contains("COOKIE_SECURE=true"), "{notice}");
    let settings = "/api/v1/host/settings";
    let bearer = format!("Bearer {BOOTSTRAP}");
    let auth: &[(&str, &str)] = &[("authorization", &bearer)];
    let (s, _, b) = call(
        &router,
        "POST",
        DEFAULT_MANAGEMENT_HOST,
        "/api/v1/apps",
        auth,
        json!({"id": "alpha"}),
    )
    .await;
    assert_eq!(s, 201, "{b}");

    for host in [
        DEFAULT_MANAGEMENT_HOST,
        "localhost:8080",
        "127.0.0.1:8080",
        IP,
        "10.0.0.5:81",
        "172.16.9.1",
    ] {
        assert_eq!(status(&router, host).await.0, 200, "{host}");
    }
    for host in [
        "8.8.8.8",
        "100.64.0.1",
        "169.254.1.1",
        "172.32.0.1",
        "evil.test",
        "192.168.1.20.evil.test",
        LAN,
    ] {
        assert_eq!(
            status(&router, host).await,
            (404, json!("unknown_host")),
            "{host}"
        );
    }

    let alias = format!("alpha.{LAN}");
    let app = |router: Router, host: String| async move { status(&router, &host).await };
    // Nothing is inferred before a session visit: not anonymously, not by a bearer key,
    // not from forwarded headers or a loopback visit.
    assert_eq!(
        call(&router, "GET", IP, settings, &[], json!({})).await.0,
        401
    );
    let (s, _, b) = call(&router, "GET", IP, settings, auth, json!({})).await;
    assert_eq!((s, &b["lan_base"]), (200, &Value::Null));
    let (cookie, _) = sign_in(&router, DEFAULT_MANAGEMENT_HOST).await;
    let forwarded: &[(&str, &str)] = &[("cookie", &cookie), ("x-forwarded-host", IP)];
    let (_, _, b) = call(&router, "GET", "127.0.0.1", settings, forwarded, json!({})).await;
    assert_eq!(b["lan_base"], Value::Null);
    assert_eq!(app(router.clone(), alias.clone()).await.1, "unknown_host");

    let (cookie, csrf) = sign_in(&router, IP).await;
    let session: &[(&str, &str)] = &[("cookie", &cookie)];
    let (s, _, b) = call(&router, "GET", IP, settings, session, json!({})).await;
    assert_eq!((s, &b["lan_base"]), (200, &json!(LAN)), "{b}");
    // D158: the activation/preview URL names the LAN address the dashboard links to, on the
    // published port and over plain HTTP, for a `.localhost` primary. D72's worker URL
    // (`https://<primary>`) is untouched by this: `primary_public_url` still gives it.
    let primary = platform_gateway::db::HostnameRow {
        hostname: "alpha.localhost".into(),
        kind: "generated".into(),
        primary: true,
    };
    assert_eq!(
        p.app_url(std::slice::from_ref(&primary)),
        format!("http://alpha.{LAN}:{}", p.cfg.listen.port())
    );
    assert_eq!(
        platform_gateway::lifecycle::primary_public_url(std::slice::from_ref(&primary)),
        "https://alpha.localhost"
    );
    // A configured name (or a custom host) is never rewritten to a LAN address.
    let custom = platform_gateway::db::HostnameRow {
        hostname: "notes.example.test".into(),
        kind: "custom".into(),
        primary: true,
    };
    assert_eq!(
        p.app_url(std::slice::from_ref(&custom)),
        "https://notes.example.test"
    );
    assert_eq!(b["base_domain"], Value::Null, "not stored as a base domain");
    assert_eq!(app(router.clone(), alias.clone()).await.1, "app_undeployed");
    assert_eq!(
        app(router.clone(), "alpha.localhost".into()).await.1,
        "app_undeployed"
    );
    assert!(p.in_host_range(&alias) && p.in_host_range("x.10-0-0-1.sslip.io"));
    assert!(!p.in_host_range("x.8-8-8-8.sslip.io"));
    // The app's name is not the dashboard, and a new app gets its alias at once.
    let (_, _, b) = call(&router, "GET", &alias, settings, session, json!({})).await;
    assert_eq!(b["error"]["code"], "app_undeployed");

    // Cookie writes: the origin must be the name the request used, with its CSRF token.
    let post = async |origin: &str, token: &str, id: &str| {
        let h: &[(&str, &str)] = &[
            ("cookie", &cookie),
            ("origin", origin),
            ("x-csrf-token", token),
        ];
        call(&router, "POST", IP, "/api/v1/apps", h, json!({"id": id}))
            .await
            .0
    };
    let same = format!("http://{IP}:8080");
    assert_eq!(post(&format!("http://{alias}"), &csrf, "x1").await, 403);
    assert_eq!(post("http://cargopants.localhost", &csrf, "x2").await, 403);
    assert_eq!(post(&same, "wrong", "x3").await, 403);
    assert_eq!(post(&same, &csrf, "beta").await, 201);
    assert_eq!(
        app(router.clone(), format!("beta.{LAN}")).await.1,
        "app_undeployed"
    );

    // Storing a base from the address it would close is refused.
    let h: &[(&str, &str)] = &[("cookie", &cookie), ("x-csrf-token", &csrf)];
    let base = json!({"base_domain": "apps.example.com"});
    let (s, _, b) = call(&router, "PATCH", IP, settings, h, base.clone()).await;
    assert_eq!((s, &b["error"]["code"]), (409, &json!("temporary_address")));

    // The temporary base survives a restart.
    drop((p, router));
    let (p, router) = start_with(dir.path(), &[]).await;
    assert_eq!(app(router.clone(), alias.clone()).await.1, "app_undeployed");

    // A deliberate base ends automatic mode: LAN names and literals are unknown again.
    let (s, _, b) = call(
        &router,
        "PATCH",
        DEFAULT_MANAGEMENT_HOST,
        settings,
        auth,
        base,
    )
    .await;
    assert_eq!(s, 200, "{b}");
    for host in [IP, "127.0.0.1", "localhost", alias.as_str()] {
        assert_eq!(status(&router, host).await.1, "unknown_host", "{host}");
    }
    drop((p, router));
}

#[tokio::test]
async fn configured_installs_never_answer_at_a_lan_address() {
    for extra in [
        ("BASE_DOMAIN", "example.org"),
        ("MANAGEMENT_HOST", "manage.example.test"),
        ("COOKIE_SECURE", "true"),
        ("MANAGEMENT_LISTEN", "127.0.0.1:1"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (p, router) = start_with(dir.path(), &[extra]).await;
        for host in [IP, "127.0.0.1", "localhost"] {
            assert_eq!(status(&router, host).await.1, "unknown_host", "{extra:?}");
        }
        // D158: a configured install keeps the https primary URL.
        let primary = platform_gateway::db::HostnameRow {
            hostname: "alpha.localhost".into(),
            kind: "generated".into(),
            primary: true,
        };
        assert_eq!(
            p.app_url(std::slice::from_ref(&primary)),
            "https://alpha.localhost",
            "{extra:?}"
        );
        drop((p, router));
    }
}
