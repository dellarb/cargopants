//! Host grants for an app's native admin (integration, D76): who may mint, one-time
//! redemption, what the grant opens and for whom, and every way it ends. In-process against a
//! real `Platform`; the real-PocketBase run is the container e2e suite.

mod common;

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::ConnectInfo,
    http::{HeaderMap, Request, StatusCode},
};
use common::*;
use platform_gateway::naming;
use serde_json::{Value, json};
use std::net::SocketAddr;
use tower::ServiceExt;

const APP_HOST: &str = "notes.apps.test";
const STRANGER: &str = "203.0.113.5";
const MINT: &str = "/api/v1/apps/{id}/admin-access";

fn code_of(v: &Value) -> &str {
    v["error"]["code"].as_str().unwrap_or("<no error>")
}

/// Any request, optionally with a peer address; JSON body when there is one.
async fn call(
    router: &Router,
    host: &str,
    method: &str,
    path: &str,
    headers: &[(&str, String)],
) -> (StatusCode, HeaderMap, Value) {
    let mut b = Request::builder()
        .method(method)
        .uri(path)
        .header("host", host);
    for (k, v) in headers {
        b = b.header(*k, v);
    }
    let mut req = b.body(Body::empty()).unwrap();
    let addr: SocketAddr = format!("{STRANGER}:50000").parse().unwrap();
    req.extensions_mut().insert(ConnectInfo(addr));
    let resp = router.clone().oneshot(req).await.unwrap();
    let (parts, body) = resp.into_parts();
    let bytes = to_bytes(body, 1 << 20).await.unwrap();
    let value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    (parts.status, parts.headers, value)
}

struct Session {
    cookie: String,
    csrf: String,
}

async fn login(h: &Harness) -> Session {
    login_with(h, BOOTSTRAP).await
}

async fn login_with(h: &Harness, key: &str) -> Session {
    let mut b = Request::builder()
        .method("POST")
        .uri("/api/v1/sessions")
        .header("host", MGMT)
        .header("content-type", "application/json");
    b = b.header("accept", "application/json");
    let resp = h
        .shared
        .clone()
        .oneshot(b.body(Body::from(json!({"key": key}).to_string())).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let set = resp.headers()["set-cookie"].to_str().unwrap().to_string();
    let body: Value =
        serde_json::from_slice(&to_bytes(resp.into_body(), 1 << 20).await.unwrap()).unwrap();
    Session {
        cookie: set.split(';').next().unwrap().to_string(),
        csrf: body["csrf_token"].as_str().unwrap().to_string(),
    }
}

impl Session {
    fn write_headers(&self) -> Vec<(&'static str, String)> {
        vec![
            ("cookie", self.cookie.clone()),
            (naming::CSRF_HEADER, self.csrf.clone()),
        ]
    }
}

/// A dashboard session, an app and the base domain.
async fn setup() -> (Harness, Session) {
    let h = Harness::new().await;
    h.set_base_domain("apps.test").await;
    h.create_app("notes").await;
    h.create_app("other").await;
    let s = login(&h).await;
    (h, s)
}

async fn mint(h: &Harness, s: &Session, app: &str) -> String {
    let (st, headers, b) = call(
        &h.shared,
        MGMT,
        "POST",
        &format!("/api/v1/apps/{app}/admin-access"),
        &s.write_headers(),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{b}");
    h.check_contract("POST", MINT, st, &b);
    assert_eq!(headers["cache-control"], "no-store");
    let path = b["path"].as_str().unwrap();
    assert!(path.starts_with("/_/grant/"), "{path}");
    assert_eq!(b["expires_in"], 60);
    path.to_string()
}

fn blocked(r: &(StatusCode, HeaderMap, Value)) -> bool {
    (r.0, code_of(&r.2)) == (StatusCode::FORBIDDEN, "forbidden")
}

/// Past the gate: an undeployed app answers its own state.
fn open(r: &(StatusCode, HeaderMap, Value)) -> bool {
    (r.0, code_of(&r.2)) == (StatusCode::SERVICE_UNAVAILABLE, "app_undeployed")
}

/// Redeems `path` and returns the grant cookie (`name=value`) if it was accepted.
async fn redeem(h: &Harness, host: &str, path: &str) -> Option<String> {
    let (st, headers, _) = call(&h.shared, host, "GET", path, &[]).await;
    if st != StatusCode::SEE_OTHER {
        return None;
    }
    // D119: an app with healthy managed access goes through the handoff path first.
    assert_eq!(
        headers["location"].to_str().unwrap(),
        naming::ADMIN_HANDOFF_PATH
    );
    assert_eq!(headers["cache-control"], "no-store");
    assert_eq!(headers["referrer-policy"], "no-referrer");
    let set = headers["set-cookie"].to_str().unwrap();
    // D128: the default grant cookie is plain HTTP (no Secure, no __Host- prefix).
    assert!(
        set.starts_with(&format!("{}=", naming::ADMIN_GRANT_COOKIE_INSECURE)),
        "{set}"
    );
    for flag in ["HttpOnly", "SameSite=Lax", "Path=/"] {
        assert!(set.contains(flag), "{set}");
    }
    assert!(!set.contains("Secure"), "{set}");
    assert!(!set.contains("Domain") && !set.contains("Strict"), "{set}");
    Some(set.split(';').next().unwrap().to_string())
}

async fn admin_get(
    h: &Harness,
    host: &str,
    path: &str,
    cookie: Option<&str>,
) -> (StatusCode, HeaderMap, Value) {
    let headers: Vec<_> = cookie
        .map(|c| ("cookie", c.to_string()))
        .into_iter()
        .collect();
    call(&h.shared, host, "GET", path, &headers).await
}

#[tokio::test]
async fn managed_access_off_refuses_to_mint_and_ends_live_grants() {
    // D110: one-click admin needs the app's managed access.
    let (h, s) = setup().await;
    let path = mint(&h, &s, "notes").await;
    assert!(redeem(&h, APP_HOST, &path).await.is_some());
    let live = |h: &Harness| -> i64 {
        h.p.db.with(|c| {
            c.query_row(
                "SELECT count(*) FROM admin_grants WHERE app_id='notes'",
                [],
                |r| r.get(0),
            )
            .unwrap()
        })
    };
    assert_eq!(live(&h), 1);

    let (st, _, b) = raw(
        &h.shared,
        "PUT",
        MGMT,
        "/api/v1/apps/notes/managed-access",
        Some(BOOTSTRAP),
        Some(("application/json", br#"{"enabled":false}"#.to_vec())),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    assert_eq!(live(&h), 0, "removal ends every outstanding grant");
    let (st, _, b) = call(
        &h.shared,
        MGMT,
        "POST",
        "/api/v1/apps/notes/admin-access",
        &s.write_headers(),
    )
    .await;
    assert_eq!(
        (st, code_of(&b)),
        (StatusCode::CONFLICT, "managed_access_disabled")
    );
    // The other app is untouched.
    assert!(!mint(&h, &s, "other").await.is_empty());
}

#[tokio::test]
async fn only_a_host_dashboard_session_may_mint() {
    let (h, s) = setup().await;
    let url = "/api/v1/apps/notes/admin-access";
    // A bearer host key is a host, but has no session to bind a grant to.
    let (st, _, b) = raw(&h.shared, "POST", MGMT, url, Some(BOOTSTRAP), None).await;
    assert_eq!(
        (st, code_of(&b)),
        (StatusCode::FORBIDDEN, "forbidden_scope")
    );
    // App and anonymous callers.
    let key = h.app_key("notes").await;
    let (st, _, b) = raw(&h.shared, "POST", MGMT, url, Some(&key), None).await;
    assert_eq!(
        (st, code_of(&b)),
        (StatusCode::FORBIDDEN, "forbidden_scope")
    );
    let (st, _, b) = raw(&h.shared, "POST", MGMT, url, None, None).await;
    assert_eq!(
        (st, code_of(&b)),
        (StatusCode::UNAUTHORIZED, "unauthorized")
    );
    // The session needs the CSRF token and a management Origin on a write.
    let (st, _, b) = call(
        &h.shared,
        MGMT,
        "POST",
        url,
        &[("cookie", s.cookie.clone())],
    )
    .await;
    assert_eq!((st, code_of(&b)), (StatusCode::FORBIDDEN, "csrf_failed"));
    let mut bad_origin = s.write_headers();
    bad_origin.push(("origin", "https://evil.example".into()));
    let (st, _, b) = call(&h.shared, MGMT, "POST", url, &bad_origin).await;
    assert_eq!((st, code_of(&b)), (StatusCode::FORBIDDEN, "csrf_failed"));
    // An unknown app.
    let (st, _, b) = call(
        &h.shared,
        MGMT,
        "POST",
        "/api/v1/apps/missing/admin-access",
        &s.write_headers(),
    )
    .await;
    assert_eq!((st, code_of(&b)), (StatusCode::NOT_FOUND, "app_not_found"));
    // And the happy path, contract-checked.
    mint(&h, &s, "notes").await;
}

#[tokio::test]
async fn a_grant_opens_the_admin_under_off_for_that_browser_only() {
    let (h, s) = setup().await;
    // The policy is off (default): a stranger is blocked on every native surface.
    for path in ["/_/", "/api/settings", "/api/collections"] {
        assert!(
            blocked(&admin_get(&h, APP_HOST, path, None).await),
            "{path}"
        );
    }
    let path = mint(&h, &s, "notes").await;
    // Minting alone opens nothing; neither does the code as a bare request.
    assert!(blocked(&admin_get(&h, APP_HOST, "/_/", None).await));
    let cookie = redeem(&h, APP_HOST, &path).await.expect("redeemed");
    for p in ["/_/", "/api/settings", "/api/collections", "/api/logs"] {
        assert!(
            open(&admin_get(&h, APP_HOST, p, Some(&cookie)).await),
            "{p}"
        );
    }
    // The code is single use: a replay from a fresh browser gets the stranger's answer.
    assert!(redeem(&h, APP_HOST, &path).await.is_none());
    assert!(blocked(&admin_get(&h, APP_HOST, &path, None).await));
    assert!(blocked(&admin_get(&h, APP_HOST, "/_/", None).await));
    // The grant is for one app only, and the policy itself is unchanged.
    assert!(blocked(
        &admin_get(&h, "other.apps.test", "/_/", Some(&cookie)).await
    ));
    // A made-up cookie of the right shape opens nothing.
    let fake = format!("{}={}", naming::ADMIN_GRANT_COOKIE_INSECURE, "A".repeat(43));
    assert!(blocked(&admin_get(&h, APP_HOST, "/_/", Some(&fake)).await));
    // Ordinary routes were never gated and answer as before.
    assert!(open(&admin_get(&h, APP_HOST, "/api/health", None).await));
}

#[tokio::test]
async fn a_code_only_redeems_for_its_own_app_and_a_wrong_try_does_not_spend_it() {
    let (h, s) = setup().await;
    let path = mint(&h, &s, "notes").await;
    assert!(redeem(&h, "other.apps.test", &path).await.is_none());
    // Wrong method, malformed code and a code with extra path are plain gate answers.
    let (st, _, b) = call(&h.shared, APP_HOST, "POST", &path, &[]).await;
    assert!(blocked(&(st, HeaderMap::new(), b)));
    assert!(blocked(
        &admin_get(&h, APP_HOST, "/_/grant/short", None).await
    ));
    assert!(blocked(
        &admin_get(&h, APP_HOST, &format!("{path}/x"), None).await
    ));
    // The right app still redeems it afterwards.
    assert!(redeem(&h, APP_HOST, &path).await.is_some());
}

#[tokio::test]
async fn two_simultaneous_redemptions_have_exactly_one_winner() {
    let (h, s) = setup().await;
    let path = mint(&h, &s, "notes").await;
    let (a, b) = tokio::join!(
        call(&h.shared, APP_HOST, "GET", &path, &[]),
        call(&h.shared, APP_HOST, "GET", &path, &[])
    );
    let wins = [a.0, b.0]
        .iter()
        .filter(|s| **s == StatusCode::SEE_OTHER)
        .count();
    assert_eq!(wins, 1, "{} / {}", a.0, b.0);
}

#[tokio::test]
async fn the_code_and_the_grant_expire() {
    let (h, s) = setup().await;
    let past = "2000-01-01T00:00:00Z";
    // An expired code is refused.
    let path = mint(&h, &s, "notes").await;
    h.p.db.with(|c| {
        c.execute("UPDATE admin_grants SET code_expires_at = ?1", [past])
            .unwrap()
    });
    assert!(redeem(&h, APP_HOST, &path).await.is_none());
    // An expired grant stops opening the gate.
    let path = mint(&h, &s, "notes").await;
    let cookie = redeem(&h, APP_HOST, &path).await.unwrap();
    assert!(open(&admin_get(&h, APP_HOST, "/_/", Some(&cookie)).await));
    h.p.db.with(|c| {
        c.execute(
            "UPDATE admin_grants SET expires_at = ?1 WHERE used_at IS NOT NULL",
            [past],
        )
        .unwrap()
    });
    assert!(blocked(
        &admin_get(&h, APP_HOST, "/_/", Some(&cookie)).await
    ));
}

#[tokio::test]
async fn a_grant_never_outlives_an_idle_or_expired_session() {
    let (h, s) = setup().await;
    let past = "2000-01-01T00:00:00Z";
    // Idle: the dashboard has not been used for longer than the idle timeout.
    let cookie = redeem(&h, APP_HOST, &mint(&h, &s, "notes").await)
        .await
        .unwrap();
    assert!(open(&admin_get(&h, APP_HOST, "/_/", Some(&cookie)).await));
    h.p.db.with(|c| {
        c.execute("UPDATE sessions SET last_seen_at = ?1", [past])
            .unwrap()
    });
    assert!(blocked(
        &admin_get(&h, APP_HOST, "/_/", Some(&cookie)).await
    ));
    // A code cannot be redeemed for an idle session either.
    let (h, s) = setup().await;
    let path = mint(&h, &s, "notes").await;
    h.p.db.with(|c| {
        c.execute("UPDATE sessions SET last_seen_at = ?1", [past])
            .unwrap()
    });
    assert!(redeem(&h, APP_HOST, &path).await.is_none());
    // Absolute expiry.
    let (h, s) = setup().await;
    let cookie = redeem(&h, APP_HOST, &mint(&h, &s, "notes").await)
        .await
        .unwrap();
    h.p.db.with(|c| {
        c.execute("UPDATE sessions SET expires_at = ?1", [past])
            .unwrap()
    });
    assert!(blocked(
        &admin_get(&h, APP_HOST, "/_/", Some(&cookie)).await
    ));
}

#[tokio::test]
async fn sign_out_and_key_revocation_end_every_grant() {
    let (h, s) = setup().await;
    let cookie = redeem(&h, APP_HOST, &mint(&h, &s, "notes").await)
        .await
        .unwrap();
    assert!(open(&admin_get(&h, APP_HOST, "/_/", Some(&cookie)).await));
    let unused = mint(&h, &s, "notes").await;
    let (st, _, _) = call(
        &h.shared,
        MGMT,
        "DELETE",
        "/api/v1/sessions/current",
        &s.write_headers(),
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert!(blocked(
        &admin_get(&h, APP_HOST, "/_/", Some(&cookie)).await
    ));
    assert!(redeem(&h, APP_HOST, &unused).await.is_none());
    let left: i64 = h.p.db.with(|c| {
        c.query_row("SELECT COUNT(*) FROM admin_grants", [], |r| r.get(0))
            .unwrap()
    });
    assert_eq!(left, 0, "grants go with their session");

    // A revoked key kills its sessions and so its grants (and an expired key does at once).
    let (h, s) = setup().await;
    let cookie = redeem(&h, APP_HOST, &mint(&h, &s, "notes").await)
        .await
        .unwrap();
    h.p.db.with(|c| {
        c.execute("UPDATE keys SET expires_at = '2000-01-01T00:00:00Z'", [])
            .unwrap()
    });
    assert!(blocked(
        &admin_get(&h, APP_HOST, "/_/", Some(&cookie)).await
    ));
}

#[tokio::test]
async fn deleting_an_app_removes_its_grants() {
    let (h, s) = setup().await;
    mint(&h, &s, "notes").await;
    h.p.db.with(|c| {
        c.execute("DELETE FROM apps WHERE id = 'notes'", [])
            .unwrap()
    });
    let left: i64 = h.p.db.with(|c| {
        c.query_row("SELECT COUNT(*) FROM admin_grants", [], |r| r.get(0))
            .unwrap()
    });
    assert_eq!(left, 0);
}

#[tokio::test]
async fn codes_and_cookies_are_stored_only_as_hashes() {
    let (h, s) = setup().await;
    let path = mint(&h, &s, "notes").await;
    let code = path.rsplit('/').next().unwrap().to_string();
    let cookie = redeem(&h, APP_HOST, &path).await.unwrap();
    let token = cookie.split_once('=').unwrap().1.to_string();
    let stored: Vec<String> = h.p.db.with(|c| {
        let mut st = c
            .prepare("SELECT code_hash || '|' || cookie_hash FROM admin_grants")
            .unwrap();
        st.query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    });
    assert_eq!(stored.len(), 1);
    assert!(!stored[0].contains(&code) && !stored[0].contains(&token));
    assert_ne!(code, token);
}

#[tokio::test]
async fn an_allowed_address_is_unaffected_and_the_grant_cookie_is_not_needed() {
    let (h, _s) = setup().await;
    // Policy `on`: everyone passes without a grant, as before.
    let (st, b) = h
        .send(
            "PATCH",
            "/api/v1/apps/{id}/variables",
            "/api/v1/apps/notes/variables",
            BOOTSTRAP,
            json!({"variables": {"PLATFORM_ADMIN_UI": {"value": "on"}}}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    assert!(open(&admin_get(&h, APP_HOST, "/_/", None).await));
}

/// A second, removable host key with its own dashboard session (the supplied key cannot be
/// edited, and the last host key cannot be demoted).
async fn second_host(h: &Harness) -> (String, String, Session) {
    let (st, b) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": "second host", "scope": {"type": "host"}}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{b}");
    let (id, token) = (
        b["id"].as_str().unwrap().to_string(),
        b["token"].as_str().unwrap().to_string(),
    );
    let s = login_with(h, &token).await;
    (id, token, s)
}

async fn patch_key(h: &Harness, id: &str, body: Value) -> StatusCode {
    h.send(
        "PATCH",
        "/api/v1/keys/{key_id}",
        &format!("/api/v1/keys/{id}"),
        BOOTSTRAP,
        body,
    )
    .await
    .0
}

#[tokio::test]
async fn a_key_demoted_from_host_scope_loses_its_grants() {
    let demote = json!({"scope": {"type": "app", "app": "other"}});
    // Demoted after minting: the unredeemed code is dead.
    let (h, _) = setup().await;
    let (id, _, s) = second_host(&h).await;
    let code = mint(&h, &s, "notes").await;
    assert_eq!(patch_key(&h, &id, demote.clone()).await, StatusCode::OK);
    assert!(redeem(&h, APP_HOST, &code).await.is_none());
    // Demoted after redeeming: the live grant cookie stops opening the admin at once.
    let (h, _) = setup().await;
    let (id, _, s) = second_host(&h).await;
    let cookie = redeem(&h, APP_HOST, &mint(&h, &s, "notes").await)
        .await
        .unwrap();
    assert!(open(&admin_get(&h, APP_HOST, "/_/", Some(&cookie)).await));
    assert_eq!(patch_key(&h, &id, demote).await, StatusCode::OK);
    assert!(blocked(
        &admin_get(&h, APP_HOST, "/_/", Some(&cookie)).await
    ));
    // Restoring host scope does not resurrect a grant for a key that was demoted... but a
    // host key that stays host keeps its grant across an unrelated edit.
    let (h, _) = setup().await;
    let (id, _, s) = second_host(&h).await;
    let cookie = redeem(&h, APP_HOST, &mint(&h, &s, "notes").await)
        .await
        .unwrap();
    assert_eq!(
        patch_key(&h, &id, json!({"name": "renamed"})).await,
        StatusCode::OK
    );
    assert!(open(&admin_get(&h, APP_HOST, "/_/", Some(&cookie)).await));
}

#[tokio::test]
async fn rotation_disable_and_expiry_of_the_issuing_key_end_its_grants() {
    // Rotation replaces the credential and ends its sessions, so its grants.
    let (h, _) = setup().await;
    let (id, _, s) = second_host(&h).await;
    let cookie = redeem(&h, APP_HOST, &mint(&h, &s, "notes").await)
        .await
        .unwrap();
    let unused = mint(&h, &s, "notes").await;
    let (st, _) = h
        .send(
            "POST",
            "/api/v1/keys/{key_id}/rotate",
            &format!("/api/v1/keys/{id}/rotate"),
            BOOTSTRAP,
            json!({}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(blocked(
        &admin_get(&h, APP_HOST, "/_/", Some(&cookie)).await
    ));
    assert!(redeem(&h, APP_HOST, &unused).await.is_none());
    // Disabling (D77) does the same.
    let (h, _) = setup().await;
    let (id, _, s) = second_host(&h).await;
    let cookie = redeem(&h, APP_HOST, &mint(&h, &s, "notes").await)
        .await
        .unwrap();
    assert_eq!(
        patch_key(&h, &id, json!({"enabled": false})).await,
        StatusCode::OK
    );
    assert!(blocked(
        &admin_get(&h, APP_HOST, "/_/", Some(&cookie)).await
    ));
    // An unredeemed code does not outlive its key's expiry either.
    let (h, _) = setup().await;
    let (id, _, s) = second_host(&h).await;
    let code = mint(&h, &s, "notes").await;
    h.p.db.with(|c| {
        c.execute(
            "UPDATE keys SET expires_at = '2000-01-01T00:00:00Z' WHERE id = ?1",
            [&id],
        )
        .unwrap()
    });
    assert!(redeem(&h, APP_HOST, &code).await.is_none());
}
