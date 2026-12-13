//! D71: the host-only PocketBase console, in-process against a real `Platform` with no
//! worker. This pins the gate: who may open it, what the single-use ticket does, the
//! console origin's own request rules, and that host logout, revocation and expiry end a
//! console. The real-PocketBase behaviour (automatic sign-in, fallback, scoping, no
//! credential in the browser) is the e2e group and `scripts/console-browser-test.sh`.

mod common;

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{HeaderMap, Request, StatusCode},
};
use common::*;
use platform_gateway::{db, naming};
use serde_json::{Value, json};
use tower::ServiceExt;

const CONSOLE: &str = "console.example.test";

type Headers = Vec<(&'static str, String)>;

async fn req(
    router: &Router,
    host: &str,
    method: &str,
    path: &str,
    headers: &[(&str, String)],
    body: Option<Value>,
) -> (StatusCode, HeaderMap, Value) {
    let mut b = Request::builder()
        .method(method)
        .uri(path)
        .header("host", host);
    for (k, v) in headers {
        b = b.header(*k, v);
    }
    let req = match body {
        Some(v) => b
            .header("content-type", "application/json")
            .body(Body::from(v.to_string()))
            .unwrap(),
        None => b.body(Body::empty()).unwrap(),
    };
    let resp = router.clone().oneshot(req).await.unwrap();
    let (parts, body) = resp.into_parts();
    let bytes = to_bytes(body, 8 * 1024 * 1024).await.unwrap();
    let value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    (parts.status, parts.headers, value)
}

fn code(v: &Value) -> &str {
    v["error"]["code"].as_str().unwrap_or("<no error>")
}

async fn console_harness() -> Harness {
    let h = Harness::with(&[
        ("BOOTSTRAP_KEY", BOOTSTRAP.to_string()),
        ("CONSOLE_HOST", CONSOLE.to_string()),
    ])
    .await;
    h.set_base_domain("example.test").await;
    h
}

/// An app with a recorded active release, as activation leaves it (no worker is started).
async fn deployed(h: &Harness, id: &str) {
    h.create_app(id).await;
    h.p.db.with(|c| {
        c.execute(
            "UPDATE apps SET lifecycle='deployed', active_version='1.0.0' WHERE id=?1",
            [id],
        )
        .unwrap()
    });
    h.p.reload_routes().await.unwrap();
}

struct Sess {
    cookie: String,
    csrf: String,
}

impl Sess {
    fn headers(&self, csrf: bool) -> Vec<(&'static str, String)> {
        let mut v = vec![("cookie", self.cookie.clone())];
        if csrf {
            v.push((naming::CSRF_HEADER, self.csrf.clone()));
        }
        v
    }
}

async fn login(h: &Harness, key: &str) -> Sess {
    let (s, headers, b) = req(
        &h.shared,
        MGMT,
        "POST",
        "/api/v1/sessions",
        &[],
        Some(json!({"key": key})),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let set = headers.get("set-cookie").unwrap().to_str().unwrap();
    Sess {
        cookie: set.split(';').next().unwrap().to_string(),
        csrf: b["csrf_token"].as_str().unwrap().to_string(),
    }
}

async fn open_ticket(h: &Harness, sess: &Sess, app: &str, login: &str) -> (StatusCode, Value) {
    let (s, _, b) = req(
        &h.shared,
        MGMT,
        "POST",
        &format!("/api/v1/apps/{app}/console"),
        &sess.headers(true),
        Some(json!({"login": login})),
    )
    .await;
    if s == StatusCode::CREATED {
        h.check_contract("POST", "/api/v1/apps/{id}/console", s, &b);
    }
    (s, b)
}

/// Same-origin browser headers as the console origin sees them on a fetch.
fn same_origin(cookie: &str) -> Vec<(&'static str, String)> {
    vec![
        ("cookie", cookie.to_string()),
        ("sec-fetch-site", "same-origin".into()),
        ("origin", format!("https://{CONSOLE}")),
    ]
}

/// Redeem a ticket the way the browser's top-level navigation does; returns the console
/// cookie (`name=value`) and the response headers.
async fn redeem(h: &Harness, ticket: &Value) -> (StatusCode, HeaderMap, Option<String>) {
    let (s, headers, _) = req(
        &h.shared,
        CONSOLE,
        "GET",
        ticket["path"].as_str().unwrap(),
        &[
            ("sec-fetch-site", "same-site".into()),
            ("sec-fetch-mode", "navigate".into()),
            ("sec-fetch-dest", "document".into()),
        ],
        None,
    )
    .await;
    let cookie = headers
        .get("set-cookie")
        .map(|v| v.to_str().unwrap().split(';').next().unwrap().to_string());
    (s, headers, cookie)
}

#[tokio::test]
async fn the_console_is_off_unless_a_console_host_is_configured() {
    let h = Harness::new().await;
    h.create_app("notes").await;
    let sess = login(&h, BOOTSTRAP).await;
    let (s, b) = open_ticket(&h, &sess, "notes", "automatic").await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::NOT_FOUND, "console_disabled"),
        "{b}"
    );
    let (_, _, info) = req(
        &h.shared,
        MGMT,
        "GET",
        "/api/v1/info",
        &sess.headers(false),
        None,
    )
    .await;
    assert_eq!(info["caller"]["console_enabled"], false);
    // Its hostname is not a console: nothing answers there.
    let (s, _, b) = req(&h.shared, CONSOLE, "GET", "/_/", &[], None).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::NOT_FOUND, "unknown_host"),
        "{b}"
    );
}

#[tokio::test]
async fn the_console_host_must_be_a_separate_hostname() {
    let dir = tempfile::tempdir().unwrap();
    let err = start(
        dir.path(),
        &[("CONSOLE_HOST", MGMT.to_string())],
        std::sync::Arc::new(FakeProvisioner::default()),
    )
    .await
    .err()
    .expect("refused")
    .to_string();
    assert!(err.contains("CONSOLE_HOST must differ"), "{err}");
}

#[tokio::test]
async fn only_a_dashboard_session_opens_a_console_and_no_key_does() {
    let h = console_harness().await;
    deployed(&h, "notes").await;
    let sess = login(&h, BOOTSTRAP).await;

    let (_, _, info) = req(
        &h.shared,
        MGMT,
        "GET",
        "/api/v1/info",
        &sess.headers(false),
        None,
    )
    .await;
    assert_eq!(info["caller"]["console_enabled"], true);

    let (s, b) = open_ticket(&h, &sess, "notes", "automatic").await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert_eq!(b["host"], CONSOLE);
    assert!(b["path"].as_str().unwrap().starts_with("/open?ticket="));
    let (s, b) = open_ticket(&h, &sess, "notes", "native").await;
    assert_eq!(
        (s, b["login"].as_str()),
        (StatusCode::CREATED, Some("native"))
    );

    // A bearer host key has no sign-in to tie a console to.
    let (s, b) = h
        .send(
            "POST",
            "/api/v1/apps/{id}/console",
            "/api/v1/apps/notes/console",
            BOOTSTRAP,
            json!({}),
        )
        .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::FORBIDDEN, "session_required"),
        "{b}"
    );

    // No scoped key reaches it: single-app, app-set, and Full Admin ("administer_app").
    let admin = {
        let (s, b) = h
            .send(
                "POST",
                "/api/v1/keys",
                "/api/v1/keys",
                BOOTSTRAP,
                json!({"name": "full admin", "scope": {"type": "app", "app": "notes",
                    "permissions": {"administer_app": true}}}),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
        b["token"].as_str().unwrap().to_string()
    };
    let set = {
        let (s, b) = h
            .send(
                "POST",
                "/api/v1/keys",
                "/api/v1/keys",
                BOOTSTRAP,
                json!({"name": "set", "scope": {"type": "apps", "apps": [
                    {"app": "notes", "permissions": {"administer_app": true}}]}}),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
        b["token"].as_str().unwrap().to_string()
    };
    for key in [admin, set, h.app_key("notes").await] {
        let (s, b) = h
            .send(
                "POST",
                "/api/v1/apps/{id}/console",
                "/api/v1/apps/notes/console",
                &key,
                json!({}),
            )
            .await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::FORBIDDEN, "forbidden_scope"),
            "{b}"
        );
    }

    // Cookie-authenticated writes still need the CSRF token.
    let (s, _, b) = req(
        &h.shared,
        MGMT,
        "POST",
        "/api/v1/apps/notes/console",
        &sess.headers(false),
        Some(json!({})),
    )
    .await;
    assert_eq!((s, code(&b)), (StatusCode::FORBIDDEN, "csrf_failed"));

    // Unknown login choices and missing apps are refused.
    let (s, b) = open_ticket(&h, &sess, "notes", "root").await;
    assert!(s.is_client_error(), "{s} {b}");
    let (s, b) = open_ticket(&h, &sess, "ghost", "automatic").await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::NOT_FOUND, "app_not_found"),
        "{b}"
    );
}

#[tokio::test]
async fn an_app_without_a_release_has_no_console() {
    let h = console_harness().await;
    h.create_app("fresh").await;
    let sess = login(&h, BOOTSTRAP).await;
    let (s, b) = open_ticket(&h, &sess, "fresh", "automatic").await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::CONFLICT, "console_unavailable"),
        "{b}"
    );
}

#[tokio::test]
async fn the_console_origin_has_no_page_without_a_session() {
    let h = console_harness().await;
    deployed(&h, "notes").await;
    // A fetch gets a JSON 401; a page navigation goes to the dashboard sign-in, never to a
    // console page of its own.
    let (s, hd, b) = req(&h.shared, CONSOLE, "GET", "/api/settings", &[], None).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNAUTHORIZED, "console_session_ended"),
        "{b}"
    );
    assert!(hd["set-cookie"].to_str().unwrap().contains("Max-Age=0"));
    let (s, hd, _) = req(
        &h.shared,
        CONSOLE,
        "GET",
        "/_/",
        &[("sec-fetch-mode", "navigate".into())],
        None,
    )
    .await;
    assert_eq!(s, StatusCode::SEE_OTHER);
    assert_eq!(hd["location"], format!("https://{MGMT}/"));
    // The management API and dashboard are not on the console origin.
    for path in ["/api/v1/info", "/", "/assets/app.js"] {
        let (s, _, _) = req(&h.shared, CONSOLE, "GET", path, &[], None).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{path}");
    }
}

#[tokio::test]
async fn a_ticket_opens_one_console_once_with_a_hardened_cookie() {
    let h = console_harness().await;
    deployed(&h, "notes").await;
    let sess = login(&h, BOOTSTRAP).await;
    let (_, ticket) = open_ticket(&h, &sess, "notes", "native").await;

    let (s, hd, cookie) = redeem(&h, &ticket).await;
    assert_eq!(s, StatusCode::SEE_OTHER);
    assert_eq!(hd["location"], "/_/");
    assert_eq!(hd["referrer-policy"], "no-referrer");
    assert_eq!(hd["cache-control"], "no-store");
    let set = hd["set-cookie"].to_str().unwrap();
    assert!(
        set.starts_with(&format!("{}=", naming::CONSOLE_COOKIE_SECURE)),
        "{set}"
    );
    for flag in ["HttpOnly", "SameSite=Strict", "Path=/", "Secure"] {
        assert!(set.contains(flag), "{set}");
    }
    assert!(!set.contains("Domain"), "{set}");
    // The console cookie is not the dashboard's and the two are different names.
    assert_ne!(naming::CONSOLE_COOKIE_SECURE, naming::SESSION_COOKIE_SECURE);
    assert!(cookie.is_some());

    // Used up.
    let (s, _, _) = redeem(&h, &ticket).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _, b) = req(
        &h.shared,
        CONSOLE,
        "GET",
        "/open?ticket=nonsense",
        &[],
        None,
    )
    .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::FORBIDDEN, "console_ticket_invalid"),
        "{b}"
    );
    let (s, _, b) = req(&h.shared, CONSOLE, "GET", "/open", &[], None).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::FORBIDDEN, "console_ticket_invalid"),
        "{b}"
    );
}

#[tokio::test]
async fn a_ticket_is_useless_after_its_host_session_ends() {
    let h = console_harness().await;
    deployed(&h, "notes").await;
    let sess = login(&h, BOOTSTRAP).await;
    let (_, ticket) = open_ticket(&h, &sess, "notes", "native").await;
    let (s, _, _) = req(
        &h.shared,
        MGMT,
        "DELETE",
        "/api/v1/sessions/current",
        &sess.headers(true),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _, cookie) = redeem(&h, &ticket).await;
    assert_ne!(
        s,
        StatusCode::SEE_OTHER,
        "no console from a signed-out dashboard"
    );
    assert!(
        cookie.as_ref().is_none_or(|c| c.ends_with('=')),
        "{cookie:?}"
    );
}

#[tokio::test]
async fn host_logout_closes_the_console_at_once() {
    let h = console_harness().await;
    deployed(&h, "notes").await;
    let sess = login(&h, BOOTSTRAP).await;
    let (_, ticket) = open_ticket(&h, &sess, "notes", "native").await;
    let (_, _, cookie) = redeem(&h, &ticket).await;
    let cookie = cookie.unwrap();

    // The gate passes: the request reaches the app, which has no worker here.
    let (s, _, b) = req(
        &h.shared,
        CONSOLE,
        "GET",
        "/api/settings",
        &same_origin(&cookie),
        None,
    )
    .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::SERVICE_UNAVAILABLE, "app_unavailable"),
        "{b}"
    );

    let (s, _, _) = req(
        &h.shared,
        MGMT,
        "DELETE",
        "/api/v1/sessions/current",
        &sess.headers(true),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(h.p.console.counts(), (0, 0));
    let (s, _, b) = req(
        &h.shared,
        CONSOLE,
        "GET",
        "/api/settings",
        &same_origin(&cookie),
        None,
    )
    .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNAUTHORIZED, "console_session_ended"),
        "{b}"
    );
    let mut nav = same_origin(&cookie);
    nav.push(("sec-fetch-mode", "navigate".into()));
    let (s, hd, _) = req(&h.shared, CONSOLE, "GET", "/_/", &nav, None).await;
    assert_eq!(
        (s, hd["location"].to_str().unwrap()),
        (StatusCode::SEE_OTHER, "https://manage.example.test/")
    );
}

#[tokio::test]
async fn revoking_the_host_key_ends_the_console_on_its_next_request_and_in_the_sweep() {
    let h = console_harness().await;
    deployed(&h, "notes").await;
    let (s, b) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": "second host", "scope": {"type": "host"}}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let (second, second_id) = (
        b["token"].as_str().unwrap().to_string(),
        b["id"].as_str().unwrap().to_string(),
    );
    let sess = login(&h, &second).await;
    let (_, t1) = open_ticket(&h, &sess, "notes", "native").await;
    let (_, _, cookie) = redeem(&h, &t1).await;
    let cookie = cookie.unwrap();
    let (s, _, b) = req(
        &h.shared,
        CONSOLE,
        "GET",
        "/api/settings",
        &same_origin(&cookie),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{b}");

    let (s, _, b) = h
        .api(
            "DELETE",
            "/api/v1/keys/{key_id}",
            &format!("/api/v1/keys/{second_id}"),
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert!(s.is_success(), "{s} {b}");
    // The very next request is refused...
    let (s, _, b) = req(
        &h.shared,
        CONSOLE,
        "GET",
        "/api/settings",
        &same_origin(&cookie),
        None,
    )
    .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNAUTHORIZED, "console_session_ended"),
        "{b}"
    );

    // ...and the sweep closes a console nobody is asking through (streams included).
    let (_, t2) = {
        let keep = login(&h, BOOTSTRAP).await;
        let t = open_ticket(&h, &keep, "notes", "native").await;
        let (_, _, c) = redeem(&h, &t.1).await;
        assert!(c.is_some());
        (keep, t)
    };
    let _ = t2;
    assert_eq!(h.p.console.counts().1, 1);
    h.p.db
        .with(|c| c.execute("DELETE FROM sessions", []).unwrap());
    platform_gateway::console::sweep_once(&h.p).await;
    assert_eq!(h.p.console.counts(), (0, 0));
}

#[tokio::test]
async fn one_console_per_sign_in_so_a_session_never_serves_two_apps() {
    let h = console_harness().await;
    deployed(&h, "notes").await;
    deployed(&h, "other").await;
    let sess = login(&h, BOOTSTRAP).await;
    let (_, a) = open_ticket(&h, &sess, "notes", "native").await;
    let (_, b) = open_ticket(&h, &sess, "other", "native").await;
    let (_, _, ca) = redeem(&h, &a).await;
    let (_, _, cb) = redeem(&h, &b).await;
    let (ca, cb) = (ca.unwrap(), cb.unwrap());
    assert_eq!(
        h.p.console.counts().1,
        1,
        "the second console replaced the first"
    );
    let (s, _, r) = req(
        &h.shared,
        CONSOLE,
        "GET",
        "/api/settings",
        &same_origin(&ca),
        None,
    )
    .await;
    assert_eq!(
        (s, code(&r)),
        (StatusCode::UNAUTHORIZED, "console_session_ended")
    );
    let (s, _, _) = req(
        &h.shared,
        CONSOLE,
        "GET",
        "/api/settings",
        &same_origin(&cb),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn requests_from_other_sites_cannot_use_the_console_cookie() {
    let h = console_harness().await;
    deployed(&h, "notes").await;
    let sess = login(&h, BOOTSTRAP).await;
    let (_, t) = open_ticket(&h, &sess, "notes", "native").await;
    let (_, _, cookie) = redeem(&h, &t).await;
    let cookie = cookie.unwrap();
    let hdr = |extra: &[(&'static str, &str)]| {
        let mut v = vec![("cookie", cookie.clone())];
        v.extend(extra.iter().map(|(k, val)| (*k, val.to_string())));
        v
    };
    let cases: Vec<(&str, &str, Headers)> = vec![
        // A write with no Origin, or another site's, is refused.
        ("POST", "/api/collections/posts/records", hdr(&[])),
        (
            "POST",
            "/api/collections/posts/records",
            hdr(&[("origin", "https://app.example.test")]),
        ),
        (
            "DELETE",
            "/api/collections/posts/records/x",
            hdr(&[("origin", "null")]),
        ),
        (
            "PATCH",
            "/api/settings",
            hdr(&[("origin", "http://console.example.test")]),
        ),
        // A sibling subdomain's script, or a hidden frame, reading with the cookie.
        (
            "GET",
            "/api/settings",
            hdr(&[("sec-fetch-site", "same-site"), ("sec-fetch-mode", "cors")]),
        ),
        (
            "GET",
            "/api/settings",
            hdr(&[
                ("sec-fetch-site", "cross-site"),
                ("sec-fetch-mode", "no-cors"),
            ]),
        ),
        (
            "GET",
            "/_/",
            hdr(&[
                ("sec-fetch-site", "same-site"),
                ("sec-fetch-mode", "navigate"),
                ("sec-fetch-dest", "iframe"),
            ]),
        ),
        (
            "GET",
            "/api/settings",
            hdr(&[("origin", "https://app.example.test")]),
        ),
        (
            "OPTIONS",
            "/api/settings",
            hdr(&[("origin", "https://app.example.test")]),
        ),
    ];
    for (method, path, headers) in cases {
        let (s, _, b) = req(&h.shared, CONSOLE, method, path, &headers, None).await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::FORBIDDEN, "console_cross_site"),
            "{method} {path} {headers:?}"
        );
    }
    // The same requests from the console itself pass the gate.
    let mut ok = same_origin(&cookie);
    let (s, _, b) = req(
        &h.shared,
        CONSOLE,
        "POST",
        "/api/collections/posts/records",
        &ok,
        Some(json!({})),
    )
    .await;
    assert_ne!(code(&b), "console_cross_site", "{s}");
    // A link to the console from another site is only ever a top-level navigation.
    ok.push(("sec-fetch-mode", "navigate".into()));
    let (s, _, _) = req(
        &h.shared,
        CONSOLE,
        "GET",
        "/_/",
        &hdr(&[
            ("sec-fetch-site", "cross-site"),
            ("sec-fetch-mode", "navigate"),
            ("sec-fetch-dest", "document"),
        ]),
        None,
    )
    .await;
    assert_ne!(s, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn the_console_hostname_never_reaches_an_app_on_any_listener() {
    let h = console_harness().await;
    deployed(&h, "notes").await;
    let (main, only) = Harness::separate_routers(&h.p);
    // The listener that does not serve the management host does not serve the console.
    let (s, _, b) = req(&main, CONSOLE, "GET", "/_/", &[], None).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::MISDIRECTED_REQUEST, "misdirected_request"),
        "{b}"
    );
    let (s, _, b) = req(&only, CONSOLE, "GET", "/api/settings", &[], None).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNAUTHORIZED, "console_session_ended"),
        "{b}"
    );
}

#[tokio::test]
async fn startup_refuses_an_app_that_already_routes_the_console_hostname() {
    let dir = tempfile::tempdir().unwrap();
    let prov = std::sync::Arc::new(FakeProvisioner::default());
    {
        let p = start(
            dir.path(),
            &[("BOOTSTRAP_KEY", BOOTSTRAP.to_string())],
            prov.clone(),
        )
        .await
        .unwrap();
        let (mgmt, _) = platform_gateway::api::router(p.clone());
        let _ = mgmt;
        let h_router = Harness::shared_router(&p);
        let (s, _, b) = raw(
            &h_router,
            "POST",
            MGMT,
            "/api/v1/apps",
            Some(BOOTSTRAP),
            Some((
                "application/json",
                json!({"id": "clash", "hostnames": [CONSOLE],
                    "superuser": {"email": "a@example.test", "password": "correct-horse-battery"}})
                .to_string()
                .into_bytes(),
            )),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
    }
    let err = start(dir.path(), &[("CONSOLE_HOST", CONSOLE.to_string())], prov)
        .await
        .err()
        .expect("refused")
        .to_string();
    assert!(err.contains("routes the console hostname"), "{err}");
}

#[tokio::test]
async fn the_audit_trail_names_operator_and_app_and_never_a_credential() {
    let h = console_harness().await;
    deployed(&h, "notes").await;
    let sess = login(&h, BOOTSTRAP).await;
    let (_, ticket) = open_ticket(&h, &sess, "notes", "native").await;
    let (_, _, cookie) = redeem(&h, &ticket).await;
    let (s, _, _) = req(
        &h.shared,
        MGMT,
        "DELETE",
        "/api/v1/sessions/current",
        &sess.headers(true),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    h.p.logs.flush_blocking();
    let (s, _, logs) = req(
        &h.shared,
        MGMT,
        "GET",
        "/api/v1/apps/notes/logs?limit=200",
        &[("authorization", format!("Bearer {BOOTSTRAP}"))],
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{logs}");
    let text = logs.to_string();
    for needle in [
        "app.console",
        "console.requested",
        "console.opened",
        "console.closed",
        "\"reason\":\"logout\"",
        "actor_key_id",
        "host_session_id",
    ] {
        assert!(text.contains(needle), "missing {needle}: {text}");
    }
    let ticket_token = ticket["path"].as_str().unwrap().split('=').nth(1).unwrap();
    let cookie_value = cookie.unwrap();
    let cookie_value = cookie_value.split('=').nth(1).unwrap();
    for secret in [ticket_token, cookie_value, sess.csrf.as_str(), BOOTSTRAP] {
        assert!(!text.contains(secret), "a credential reached the log");
    }
    let _ = db::now();
}
