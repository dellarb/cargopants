//! Dashboard sessions (integration, D10): exchange, cookie flags, CSRF/Origin,
//! bearer precedence, idle/absolute expiry, key revocation/expiry, logout, and that an
//! ordinary TLS proxy needs no platform setting. In-process against a real `Platform`;
//! the real-browser run is `scripts/browser-test.sh`.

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

struct Session {
    cookie: String, // `name=value`
    csrf: String,
}

impl Session {
    fn headers(&self, csrf: bool) -> Vec<(&'static str, String)> {
        let mut v = vec![("cookie", self.cookie.clone())];
        if csrf {
            v.push((naming::CSRF_HEADER, self.csrf.clone()));
        }
        v
    }
}

async fn login(h: &Harness, key: &str) -> (Session, HeaderMap) {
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
    h.check_contract("POST", "/api/v1/sessions", s, &b);
    let set = headers.get("set-cookie").unwrap().to_str().unwrap();
    let cookie = set.split(';').next().unwrap().to_string();
    (
        Session {
            cookie,
            csrf: b["csrf_token"].as_str().unwrap().to_string(),
        },
        headers,
    )
}

fn secure_name() -> String {
    format!("{}=", naming::SESSION_COOKIE_SECURE)
}

/// D128: `COOKIE_SECURE=true` is the opt-in hardened mode, so these tests ask for it.
async fn hardened_harness() -> Harness {
    Harness::with(&[
        ("MANAGEMENT_KEY", BOOTSTRAP.to_string()),
        ("COOKIE_SECURE", "true".into()),
    ])
    .await
}

#[tokio::test]
async fn login_sets_a_host_only_hardened_cookie_and_the_session_acts_as_host() {
    let h = hardened_harness().await;
    let (sess, headers) = login(&h, BOOTSTRAP).await;
    let set = headers.get("set-cookie").unwrap().to_str().unwrap();
    assert!(set.starts_with(&secure_name()), "{set}");
    for flag in ["HttpOnly", "SameSite=Strict", "Path=/", "Secure"] {
        assert!(set.contains(flag), "{set}");
    }
    assert!(!set.contains("Domain"), "{set}");
    assert_eq!(headers["cache-control"], "no-store");

    // Host scope through the cookie: reads work without any CSRF header.
    let (s, _, b) = req(
        &h.shared,
        MGMT,
        "GET",
        "/api/v1/apps",
        &sess.headers(false),
        None,
    )
    .await;
    assert_eq!((s, b["apps"].is_array()), (StatusCode::OK, true), "{b}");
    let (s, _, b) = req(
        &h.shared,
        MGMT,
        "GET",
        "/api/v1/keys",
        &sess.headers(false),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");

    // Discovery reports the session and hands back the CSRF token for a reloaded page.
    let (s, _, info) = req(
        &h.shared,
        MGMT,
        "GET",
        "/api/v1/info",
        &sess.headers(false),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    h.check_contract("GET", "/api/v1/info", s, &info);
    assert_eq!(info["caller"]["via"], "session");
    assert_eq!(info["caller"]["scope"]["type"], "host");
    assert_eq!(info["caller"]["csrf_token"], json!(sess.csrf));

    // Only hashes are stored: neither the cookie token nor the CSRF token is in the table.
    let token = sess.cookie.split_once('=').unwrap().1.to_string();
    let dump = h.p.db.with(|c| {
        c.query_row(
            "SELECT group_concat(id||token_hash||key_id||created_at||expires_at||last_seen_at) FROM sessions",
            [],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    });
    assert!(
        !dump.contains(&token) && !dump.contains(&sess.csrf),
        "{dump}"
    );

    // Anonymous discovery stays credential-free.
    let (_, _, anon) = req(&h.shared, MGMT, "GET", "/api/v1/info", &[], None).await;
    assert!(anon.get("caller").is_none());
}

#[tokio::test]
async fn cookie_writes_need_the_csrf_token_and_the_management_origin() {
    let h = hardened_harness().await;
    h.set_base_domain("example.test").await;
    let (sess, _) = login(&h, BOOTSTRAP).await;
    let create = |id: &str| json!({"id": id, "superuser": {"email": "a@example.test", "password": "synthetic-pass-123"}});

    // Missing and wrong token.
    let (s, _, b) = req(
        &h.shared,
        MGMT,
        "POST",
        "/api/v1/apps",
        &sess.headers(false),
        Some(create("alpha")),
    )
    .await;
    assert_eq!((s, code(&b)), (StatusCode::FORBIDDEN, "csrf_failed"), "{b}");
    let mut wrong = sess.headers(false);
    wrong.push((naming::CSRF_HEADER, "not-the-token".into()));
    let (s, _, b) = req(
        &h.shared,
        MGMT,
        "POST",
        "/api/v1/apps",
        &wrong,
        Some(create("alpha")),
    )
    .await;
    assert_eq!((s, code(&b)), (StatusCode::FORBIDDEN, "csrf_failed"));

    // Right token, wrong or `null` Origin, an HTTPS Origin while cookies are plain-HTTP
    // (D128 default), and a look-alike host.
    for origin in [
        "https://evil.example",
        "null",
        "http://manage.example.test",
        "https://manage.example.test.evil.example",
    ] {
        let mut hs = sess.headers(true);
        hs.push(("origin", origin.into()));
        let (s, _, b) = req(
            &h.shared,
            MGMT,
            "POST",
            "/api/v1/apps",
            &hs,
            Some(create("alpha")),
        )
        .await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::FORBIDDEN, "csrf_failed"),
            "{origin}"
        );
    }
    // Nothing was created by the refused writes.
    let (_, _, b) = req(
        &h.shared,
        MGMT,
        "GET",
        "/api/v1/apps",
        &sess.headers(false),
        None,
    )
    .await;
    assert_eq!(b["apps"].as_array().unwrap().len(), 0);

    // The browser behind an ordinary HTTPS proxy: Origin is https, the request reaches the
    // platform as plain HTTP, and no forwarding header is present (or a misleading one).
    for extra in [
        vec![],
        vec![
            ("x-forwarded-proto", "http".to_string()),
            ("x-forwarded-for", "203.0.113.9".to_string()),
        ],
    ] {
        let id = if extra.is_empty() { "alpha" } else { "bravo" };
        let mut hs = sess.headers(true);
        hs.push(("origin", format!("https://{MGMT}")));
        hs.extend(extra);
        let (s, _, b) = req(
            &h.shared,
            MGMT,
            "POST",
            "/api/v1/apps",
            &hs,
            Some(create(id)),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
    }
    // A non-browser client with the token and no Origin works too.
    let (s, _, b) = req(
        &h.shared,
        MGMT,
        "POST",
        "/api/v1/apps",
        &sess.headers(true),
        Some(create("charlie")),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
}

#[tokio::test]
async fn bearer_wins_over_a_cookie_and_needs_no_csrf() {
    let h = Harness::new().await;
    let (sess, _) = login(&h, BOOTSTRAP).await;
    // A bearer-authenticated write ignores the cookie: no CSRF token needed.
    let mut hs = sess.headers(false);
    hs.push(("authorization", format!("Bearer {BOOTSTRAP}")));
    let (s, _, b) = req(
        &h.shared,
        MGMT,
        "PATCH",
        "/api/v1/host/settings",
        &hs,
        Some(json!({"max_active_workers": 7})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    // A bad bearer key is not rescued by a valid cookie.
    let mut hs = sess.headers(true);
    hs.push((
        "authorization",
        "Bearer not-a-real-key-0123456789-0123456789".into(),
    ));
    let (s, _, b) = req(&h.shared, MGMT, "GET", "/api/v1/apps", &hs, None).await;
    assert_eq!((s, code(&b)), (StatusCode::UNAUTHORIZED, "invalid_key"));
    // Plain bearer use is unchanged and reports `bearer`.
    let (_, _, info) = req(
        &h.shared,
        MGMT,
        "GET",
        "/api/v1/info",
        &[("authorization", format!("Bearer {BOOTSTRAP}"))],
        None,
    )
    .await;
    assert_eq!(info["caller"]["via"], "bearer");
    assert!(info["caller"].get("csrf_token").is_none());
}

#[tokio::test]
async fn only_host_keys_make_sessions_and_bad_keys_are_refused() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    h.create_app("alpha").await;
    let (s, k) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": "app key", "scope": {"type": "app", "app": "alpha"}}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED);
    let app_token = k["token"].as_str().unwrap().to_string();
    let attempt = |key: String| {
        let r = h.shared.clone();
        async move {
            req(
                &r,
                MGMT,
                "POST",
                "/api/v1/sessions",
                &[],
                Some(json!({"key": key})),
            )
            .await
        }
    };
    let (s, hd, b) = attempt(app_token).await;
    assert_eq!((s, code(&b)), (StatusCode::FORBIDDEN, "forbidden_scope"));
    assert!(hd.get("set-cookie").is_none());
    let (s, _, b) = attempt("synthetic-unknown-key-0123456789-abcdefgh".into()).await;
    assert_eq!((s, code(&b)), (StatusCode::UNAUTHORIZED, "invalid_key"));
    let (s, _, b) = attempt("has spaces and is not a token".into()).await;
    assert_eq!((s, code(&b)), (StatusCode::UNAUTHORIZED, "invalid_key"));
    // Strict body.
    let (s, _, _) = req(
        &h.shared,
        MGMT,
        "POST",
        "/api/v1/sessions",
        &[],
        Some(json!({"key": BOOTSTRAP, "extra": 1})),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // Not in the URL either.
    let (s, _, _) = req(
        &h.shared,
        MGMT,
        "POST",
        &format!("/api/v1/sessions?key={BOOTSTRAP}"),
        &[],
        None,
    )
    .await;
    assert_ne!(s, StatusCode::CREATED);
}

#[tokio::test]
async fn logout_ends_the_session_and_clears_the_cookie() {
    let h = Harness::new().await;
    let (sess, _) = login(&h, BOOTSTRAP).await;
    // Logout is a cookie write: it needs the CSRF token.
    let (s, _, b) = req(
        &h.shared,
        MGMT,
        "DELETE",
        "/api/v1/sessions/current",
        &sess.headers(false),
        None,
    )
    .await;
    assert_eq!((s, code(&b)), (StatusCode::FORBIDDEN, "csrf_failed"));
    // A bearer-only caller has no session to end.
    let (s, _, b) = req(
        &h.shared,
        MGMT,
        "DELETE",
        "/api/v1/sessions/current",
        &[("authorization", format!("Bearer {BOOTSTRAP}"))],
        None,
    )
    .await;
    assert_eq!((s, code(&b)), (StatusCode::UNAUTHORIZED, "unauthorized"));
    let (s, hd, _) = req(
        &h.shared,
        MGMT,
        "DELETE",
        "/api/v1/sessions/current",
        &sess.headers(true),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let set = hd["set-cookie"].to_str().unwrap();
    assert!(
        set.contains("Max-Age=0") && !set.contains("Secure"),
        "{set}"
    );
    // The old cookie is dead, and the response clears it again.
    let (s, hd, b) = req(
        &h.shared,
        MGMT,
        "GET",
        "/api/v1/apps",
        &sess.headers(false),
        None,
    )
    .await;
    assert_eq!((s, code(&b)), (StatusCode::UNAUTHORIZED, "session_expired"));
    assert!(hd["set-cookie"].to_str().unwrap().contains("Max-Age=0"));
    // The key itself is untouched.
    let (s, _, _) = req(
        &h.shared,
        MGMT,
        "GET",
        "/api/v1/apps",
        &[("authorization", format!("Bearer {BOOTSTRAP}"))],
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn rotating_a_key_ends_the_sessions_minted_from_it_and_keeps_the_dashboard_working() {
    let h = Harness::new().await;
    // A second host key, so the dashboard can be signed in with one and rotate the other.
    let (s, _, made) = req(
        &h.shared,
        MGMT,
        "POST",
        "/api/v1/keys",
        &[("authorization", format!("Bearer {BOOTSTRAP}"))],
        Some(json!({"name": "shared", "scope": {"type": "host"}})),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{made}");
    let target = made["id"].as_str().unwrap().to_string();
    let old_token = made["token"].as_str().unwrap().to_string();
    let (old_session, _) = login(&h, &old_token).await;
    let (sess, _) = login(&h, BOOTSTRAP).await;

    // A cookie write needs the CSRF token; the rotation is a write like any other.
    let (s, headers, rotated) = req(
        &h.shared,
        MGMT,
        "POST",
        &format!("/api/v1/keys/{target}/rotate"),
        &[
            ("cookie", sess.cookie.clone()),
            (naming::CSRF_HEADER, sess.csrf.clone()),
        ],
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{rotated}");
    h.check_contract("POST", "/api/v1/keys/{key_id}/rotate", s, &rotated);
    assert!(
        headers.get("set-cookie").is_none(),
        "the caller's session is untouched"
    );
    let fresh = rotated["token"].as_str().unwrap().to_string();

    // The old session and the old token are gone; the rotating session is not.
    let (s, _, b) = req(
        &h.shared,
        MGMT,
        "GET",
        "/api/v1/apps",
        &old_session.headers(false),
        None,
    )
    .await;
    assert_eq!((s, code(&b)), (StatusCode::UNAUTHORIZED, "session_expired"));
    let (s, _, b) = req(
        &h.shared,
        MGMT,
        "GET",
        "/api/v1/apps",
        &[("authorization", format!("Bearer {old_token}"))],
        None,
    )
    .await;
    assert_eq!((s, code(&b)), (StatusCode::UNAUTHORIZED, "invalid_key"));
    let (s, _, b) = req(
        &h.shared,
        MGMT,
        "GET",
        "/api/v1/apps",
        &sess.headers(false),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    // The new token signs in normally.
    let (s, _, b) = req(
        &h.shared,
        MGMT,
        "POST",
        "/api/v1/sessions",
        &[],
        Some(json!({"key": fresh})),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
}

#[tokio::test]
async fn sessions_expire_when_idle_absolute_or_their_key_goes() {
    let h = Harness::new().await;
    let get = |sess: &Session| {
        let (r, hs) = (h.shared.clone(), sess.headers(false));
        async move { req(&r, MGMT, "GET", "/api/v1/apps", &hs, None).await }
    };
    let set = |col: &'static str, delta_s: i64| {
        let t = db::fmt(db::now() + time::Duration::seconds(delta_s));
        h.p.db.with(|c| {
            c.execute(&format!("UPDATE sessions SET {col} = ?1"), [t])
                .unwrap()
        });
    };

    // Passive app-list reads check expiry without resetting the idle timer.
    let (a, _) = login(&h, BOOTSTRAP).await;
    let mut passive = a.headers(false);
    passive.push(("X-Session-Activity", "passive".into()));
    set("last_seen_at", -(23 * 3600));
    let last_seen = || {
        h.p.db.with(|c| {
            c.query_row("SELECT last_seen_at FROM sessions", [], |r| {
                r.get::<_, String>(0)
            })
            .unwrap()
        })
    };
    let before = last_seen();
    let (s, _, _) = req(&h.shared, MGMT, "GET", "/api/v1/apps", &passive, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(last_seen(), before);
    assert_eq!(get(&a).await.0, StatusCode::OK);
    assert_ne!(last_seen(), before);
    // Saved at most once a minute (D10).
    set("last_seen_at", -30);
    let recent = last_seen();
    assert_eq!(get(&a).await.0, StatusCode::OK);
    assert_eq!(last_seen(), recent);
    set("last_seen_at", -(25 * 3600));
    let (s, _, b) = req(&h.shared, MGMT, "GET", "/api/v1/apps", &passive, None).await;
    assert_eq!((s, code(&b)), (StatusCode::UNAUTHORIZED, "session_expired"));
    assert_eq!(
        get(&a).await.0,
        StatusCode::UNAUTHORIZED,
        "the row is gone for good"
    );

    // Absolute: 7 days, however active.
    let (b2, _) = login(&h, BOOTSTRAP).await;
    set("expires_at", -1);
    let (s, _, b) = get(&b2).await;
    assert_eq!((s, code(&b)), (StatusCode::UNAUTHORIZED, "session_expired"));

    // Absolute lifetime and idle timeout are the documented ones.
    let (c, _) = login(&h, BOOTSTRAP).await;
    let (exp, seen): (String, String) = h.p.db.with(|c| {
        c.query_row("SELECT expires_at,last_seen_at FROM sessions", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap()
    });
    let life = db::parse_time(&exp).unwrap() - db::parse_time(&seen).unwrap();
    assert!((life.whole_seconds() - 7 * 24 * 3600).abs() <= 2, "{life}");
    assert_eq!(get(&c).await.0, StatusCode::OK);

    // Revoking the key ends the session at once.
    let (s, k) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": "second host key", "scope": {"type": "host"}}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED);
    let (d, _) = login(&h, k["token"].as_str().unwrap()).await;
    assert_eq!(get(&d).await.0, StatusCode::OK);
    let (s, _, _) = h
        .api(
            "DELETE",
            "/api/v1/keys/{key_id}",
            &format!("/api/v1/keys/{}", k["id"].as_str().unwrap()),
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let (s, _, b) = get(&d).await;
    assert_eq!((s, code(&b)), (StatusCode::UNAUTHORIZED, "session_expired"));
    // ... and a revoked key can no longer start one.
    let (s, _, b) = req(
        &h.shared,
        MGMT,
        "POST",
        "/api/v1/sessions",
        &[],
        Some(json!({"key": k["token"]})),
    )
    .await;
    assert_eq!((s, code(&b)), (StatusCode::UNAUTHORIZED, "key_revoked"));

    // A key that expires takes its sessions with it.
    let (s, k2) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": "short lived", "scope": {"type": "host"}, "expires_at": in_days(1)}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED);
    let (e, _) = login(&h, k2["token"].as_str().unwrap()).await;
    assert_eq!(get(&e).await.0, StatusCode::OK);
    let past = db::fmt(db::now() - time::Duration::seconds(5));
    let id = k2["id"].as_str().unwrap().to_string();
    h.p.db.with(|c| {
        c.execute("UPDATE keys SET expires_at = ?1 WHERE id = ?2", [past, id])
            .unwrap()
    });
    let (s, _, b) = get(&e).await;
    assert_eq!((s, code(&b)), (StatusCode::UNAUTHORIZED, "session_expired"));
}

#[tokio::test]
async fn garbage_cookies_are_stale_sessions_not_server_errors() {
    let h = Harness::new().await;
    let name = format!("{}=", naming::SESSION_COOKIE_INSECURE);
    for cookie in [
        format!("{name}garbage"),
        format!("{name}{}", "A".repeat(43)),
        name.clone(),
    ] {
        let (s, hd, b) = req(
            &h.shared,
            MGMT,
            "GET",
            "/api/v1/apps",
            &[("cookie", cookie)],
            None,
        )
        .await;
        assert_eq!((s, code(&b)), (StatusCode::UNAUTHORIZED, "session_expired"));
        assert!(hd.get("set-cookie").is_some());
    }
    // The other mode's cookie name is not ours.
    let (s, _, b) = req(
        &h.shared,
        MGMT,
        "GET",
        "/api/v1/apps",
        &[("cookie", format!("{}=x", naming::SESSION_COOKIE_SECURE))],
        None,
    )
    .await;
    assert_eq!((s, code(&b)), (StatusCode::UNAUTHORIZED, "unauthorized"));
    // Static documents ignore credentials entirely, including a stale cookie.
    let (s, _, _) = req(
        &h.shared,
        MGMT,
        "GET",
        "/openapi.json",
        &[("cookie", format!("{name}garbage"))],
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn the_default_plain_http_cookie_and_http_origin() {
    let h = Harness::new().await;
    let (sess, headers) = login(&h, BOOTSTRAP).await;
    let set = headers["set-cookie"].to_str().unwrap();
    assert!(
        set.starts_with(&format!("{}=", naming::SESSION_COOKIE_INSECURE)),
        "{set}"
    );
    assert!(
        set.contains("HttpOnly") && set.contains("SameSite=Strict") && !set.contains("Secure"),
        "{set}"
    );
    let mut hs = sess.headers(true);
    hs.push(("origin", format!("http://{MGMT}:8080")));
    let (s, _, b) = req(
        &h.shared,
        MGMT,
        "PATCH",
        "/api/v1/host/settings",
        &hs,
        Some(json!({"max_active_workers": 5})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    // D128: the plain-HTTP default accepts an http Origin; an HTTPS Origin is the
    // hardened mode's and is not accepted here.
    let mut hs = sess.headers(true);
    hs.push(("origin", format!("https://{MGMT}")));
    let (s, _, b) = req(
        &h.shared,
        MGMT,
        "PATCH",
        "/api/v1/host/settings",
        &hs,
        Some(json!({"max_active_workers": 6})),
    )
    .await;
    assert_ne!(code(&b), "csrf_failed", "{b:?}");
    assert_eq!(s, StatusCode::OK, "{b}");
}

#[tokio::test]
async fn sessions_live_on_the_management_host_only() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    h.create_app("alpha").await;
    let (sess, _) = login(&h, BOOTSTRAP).await;
    // The app hostname never reaches the management router, with or without the cookie.
    for (m, path) in [
        ("POST", "/api/v1/sessions"),
        ("DELETE", "/api/v1/sessions/current"),
        ("GET", "/api/v1/info"),
    ] {
        let (s, hd, b) = req(
            &h.shared,
            "alpha.example.test",
            m,
            path,
            &sess.headers(true),
            Some(json!({"key": BOOTSTRAP})),
        )
        .await;
        assert_ne!(s, StatusCode::CREATED, "{m} {path} {b}");
        assert!(hd.get("set-cookie").is_none(), "{m} {path}");
        assert!(
            b.get("csrf_token").is_none() && b["caller"].is_null(),
            "{m} {path} {b}"
        );
    }
    // Separate-port mode: the app listener has no sessions either.
    let (main, only) = Harness::separate_routers(&h.p);
    let (s, _, _) = req(
        &main,
        MGMT,
        "POST",
        "/api/v1/sessions",
        &[],
        Some(json!({"key": BOOTSTRAP})),
    )
    .await;
    assert_ne!(s, StatusCode::CREATED);
    let (s, _, b) = req(
        &only,
        MGMT,
        "POST",
        "/api/v1/sessions",
        &[],
        Some(json!({"key": BOOTSTRAP})),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
}

/// Every state-changing operation in the contract that a cookie session can reach is refused
/// without the session's CSRF token and with a foreign Origin, before it reads a body, looks
/// up a resource or changes anything. Driven by the contract, so a new write route is
/// covered the moment it is added.
#[tokio::test]
async fn csrf_protection_covers_every_write_operation_in_the_contract() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    let (sess, _) = login(&h, BOOTSTRAP).await;
    let mut swept = 0;
    for (template, ops) in h.spec["paths"].as_object().unwrap() {
        for (method, _) in ops.as_object().unwrap() {
            if !matches!(method.as_str(), "post" | "put" | "patch" | "delete") {
                continue;
            }
            // Login itself carries no session yet.
            if template == "/api/v1/sessions" {
                continue;
            }
            let path = template
                .replace("{id}", "alpha")
                .replace("{hostname}", "a.example.test")
                .replace("{key_id}", "key_x")
                .replace("{version}", "1.0.0")
                .replace("{backup}", &"a".repeat(64))
                .replace("{schedule}", "bs_0000000000000000")
                .replace("{collection}", "things")
                .replace("{record}", "rec_x");
            assert!(!path.contains('{'), "unfilled parameter in {template}");
            let m = method.to_uppercase();
            let body = || Some(json!({}));
            // D159: the claim ignores cookies, so a session alone redeems nothing.
            if template == "/api/v1/keys/claim" {
                let (s, _, b) = req(&h.shared, MGMT, &m, &path, &sess.headers(true), None).await;
                assert_eq!(
                    (s, code(&b)),
                    (StatusCode::UNAUTHORIZED, "invalid_claim"),
                    "{b}"
                );
                continue;
            }
            let (s, _, b) = req(&h.shared, MGMT, &m, &path, &sess.headers(false), body()).await;
            assert_eq!(
                (s, code(&b)),
                (StatusCode::FORBIDDEN, "csrf_failed"),
                "{m} {template}: no token {b}"
            );
            let mut wrong = sess.headers(false);
            wrong.push((naming::CSRF_HEADER, "not-the-token".into()));
            let (s, _, b) = req(&h.shared, MGMT, &m, &path, &wrong, body()).await;
            assert_eq!(
                (s, code(&b)),
                (StatusCode::FORBIDDEN, "csrf_failed"),
                "{m} {template}: wrong token"
            );
            let mut cross = sess.headers(true);
            cross.push(("origin", "https://evil.example".into()));
            let (s, _, b) = req(&h.shared, MGMT, &m, &path, &cross, body()).await;
            assert_eq!(
                (s, code(&b)),
                (StatusCode::FORBIDDEN, "csrf_failed"),
                "{m} {template}: foreign origin"
            );
            // The same request with the token and the management origin gets past CSRF (it
            // then fails or succeeds on its own merits), so the sweep is not vacuous.
            // (Logout would end the session this sweep is using.)
            if template != "/api/v1/sessions/current" {
                let mut good = sess.headers(true);
                good.push(("origin", format!("http://{MGMT}")));
                let (s, _, b) = req(&h.shared, MGMT, &m, &path, &good, body()).await;
                assert_ne!(code(&b), "csrf_failed", "{m} {template}: {s}");
            }
            swept += 1;
        }
    }
    assert!(swept >= 30, "swept only {swept} write operations");
}
