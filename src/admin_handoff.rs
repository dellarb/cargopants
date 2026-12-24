//! D105/D119: one-click stock PocketBase admin for a trusted host administrator (native default
//! for eligible apps; no flag).
//!
//! The D76 host-session, CSRF-protected, app-bound, single-use grant is unchanged. For an
//! eligible app, redeeming it additionally issues a **ticket** (in memory, bound to the app and to
//! the new grant cookie, valid for [`TICKET_SECONDS`], consumed by its first use) and lands on
//! `/_/handoff/start` instead of `/_/`. That path sits inside the reserved `/_`, so the D29
//! gate and the D76 grant cover it like any other native-admin path. There the gateway:
//!
//! 1. consumes the ticket (none, spent, expired or another app's: fall back);
//! 2. requires the app's PocketBase to be a version this handoff was tested against;
//! 3. opens the app's platform-managed superuser credential (D119), only while managed access
//!    is on, settled and not mid-rotation;
//! 4. posts it to the worker's own `auth-with-password` over the worker loopback. That is
//!    PocketBase's ordinary sign-in: its password and MFA policy decide, and it issues its
//!    ordinary refreshable `auth` token for that managed superuser;
//! 5. answers with a tiny `no-store` page that writes the stock bundle's own auth-store entry
//!    and goes to `/_/`. The bundle is untouched; from there its own `auth-refresh` renews the
//!    session.
//!
//! Any other outcome (no managed account, unsupported version, MFA required, sign-in refused,
//! worker gone, spent ticket) falls back to the stock `/_/` sign-in. The credential is never
//! returned, logged, put in a URL, passed into a worker's environment or exported (D105). The
//! initiating dashboard session and key are recorded in the app log (D119), never a secret.

use crate::platform::Platform;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Mutex;
use zeroize::Zeroize;

/// How long a redeemed grant may take to reach `/_/handoff/start`.
pub const TICKET_SECONDS: i64 = 30;

/// PocketBase versions whose stock dashboard bundle this handoff was verified against (the
/// bundle's auth-store key and record shape are the one integration point). Any other
/// runtime falls back to the stock sign-in.
pub const TESTED_VERSIONS: &[&str] = &["0.43.1", "0.43.3"];

/// The stock dashboard's own auth-store key for the `_superusers` store at `/_` (0.43.1).
const STORE_KEY: &str = "__pb_superusers__/_";

/// Single-use handoff tickets, keyed by the hash of the grant cookie they were issued with.
#[derive(Default)]
pub struct Handoff {
    tickets: Mutex<HashMap<String, (String, i64)>>,
}

impl Handoff {
    /// Issued when a grant is redeemed; dies by use, by expiry, or with the gateway.
    pub fn issue(&self, grant_hash: &str, app: &str) {
        let now = now();
        let mut t = self.tickets.lock().expect("handoff tickets");
        t.retain(|_, (_, exp)| *exp > now);
        t.insert(
            grant_hash.to_string(),
            (app.to_string(), now + TICKET_SECONDS),
        );
    }

    /// True once, for the app and grant the ticket was issued for, before it expires.
    fn take(&self, grant_hash: &str, app: &str) -> bool {
        let now = now();
        let mut t = self.tickets.lock().expect("handoff tickets");
        t.retain(|_, (_, exp)| *exp > now);
        matches!(t.remove(grant_hash), Some((a, _)) if a == app)
    }
}

fn now() -> i64 {
    crate::db::now().unix_timestamp()
}

/// Remembers the named superuser just provisioned for the app (one credential per app; the
/// latest wins). The password is sealed and bound to the app. Since D119 the sign-in uses the
/// managed superuser instead and does not read this.
pub async fn remember(p: &Platform, app: &str, email: &str, password: &str) {
    let mut plain = serde_json::json!({"email": email, "password": password}).to_string();
    let sealed = p
        .crypto
        .seal(plain.as_bytes(), &crate::crypto::aad(app, "admin-handoff"));
    plain.zeroize();
    let key = crate::db::handoff_key(app);
    let _ =
        p.db.run(move |c| crate::db::meta_set(c, &key, &sealed))
            .await;
}

/// True when a click can start a session: healthy managed access and a tested PocketBase
/// version. Anything else keeps the stock `/_/` sign-in without waking the worker for the handoff.
pub async fn eligible(p: &Platform, app: &str) -> bool {
    let Ok(row) = p.app_row(app).await else {
        return false;
    };
    TESTED_VERSIONS.contains(&row.pocketbase.as_str())
        && crate::delegated::handoff_login(p, app).await.is_some()
}

/// Drops the app's stored credential (superuser edited or deleted, sign-in refused, app deleted).
pub async fn forget(p: &Platform, app: &str) {
    let app = app.to_string();
    let _ = p.db.run(move |c| crate::db::handoff_forget(c, &app)).await;
}

/// Serves `/_/handoff/start` for a live D76 grant (the caller has checked the gate and has the
/// grant cookie's hash). `None`: nothing was started and the caller falls back to `/_/`.
pub async fn start(p: &Platform, app: &str, port: u16, grant_hash: &str) -> Option<Response> {
    if !p.handoff.take(grant_hash, app) {
        return None;
    }
    let row = p.app_row(app).await.ok()?;
    if !TESTED_VERSIONS.contains(&row.pocketbase.as_str()) {
        eprintln!("app {app}: handoff fallback: PocketBase version not tested for it");
        audit(p, app, grant_hash, None, "version_not_tested").await;
        return None;
    }
    let Some(login) = crate::delegated::handoff_login(p, app).await else {
        eprintln!("app {app}: handoff fallback: managed access is not available");
        audit(p, app, grant_hash, None, "managed_access_unavailable").await;
        return None;
    };
    let url = format!("http://127.0.0.1:{port}/api/collections/_superusers/auth-with-password");
    let sent = p
        .client
        .post(url)
        .json(&serde_json::json!({"identity": login.email, "password": *login.password}))
        .timeout(std::time::Duration::from_secs(8))
        .send()
        .await;
    let managed_id = login.id.clone();
    drop(login);
    let resp = match sent {
        Ok(r) => r,
        Err(_) => {
            eprintln!("app {app}: handoff fallback: the sign-in request failed");
            audit(p, app, grant_hash, None, "sign_in_request_failed").await;
            return None;
        }
    };
    let status = resp.status();
    if status != StatusCode::OK {
        // 401 with an MFA id is PocketBase asking for a second factor: the stock sign-in does.
        // A refusal changes nothing stored: the managed account is repaired by its own flows.
        eprintln!("app {app}: handoff fallback: sign-in answered {status}");
        audit(p, app, grant_hash, None, "sign_in_refused").await;
        return None;
    }
    let body: Value = resp.json().await.ok()?;
    let token = body.get("token")?.as_str()?;
    let record = body.get("record")?;
    if token.is_empty()
        || record.get("collectionName")?.as_str()? != "_superusers"
        || record.get("id")?.as_str()? != managed_id
    {
        audit(p, app, grant_hash, None, "unexpected_account").await;
        return None;
    }
    eprintln!("app {app}: native admin session started through the normal superuser sign-in");
    audit(p, app, grant_hash, Some(200), "").await;
    Some(page(token, record))
}

/// D119: one app-log entry per attempt naming the dashboard key and session that opened the
/// grant (ids only, never a credential or token). `status` is `Some(200)` for a started session,
/// otherwise the attempt fell back to the stock sign-in for `reason`.
async fn audit(p: &Platform, app: &str, grant_hash: &str, status: Option<u16>, reason: &str) {
    let (hash, id) = (grant_hash.to_owned(), app.to_owned());
    let actor =
        p.db.run(move |c| crate::db::admin_grant_actor(c, &hash, &id))
            .await
            .ok()
            .flatten();
    let mut fields = serde_json::json!({
        "event": "app.pocketbase_delegation",
        "operation": "admin_signin",
        "status": status.unwrap_or(303),
    });
    if let Some((session, key)) = actor {
        fields["actor_key_id"] = key.into();
        fields["actor_session_id"] = session.into();
    }
    if status.is_none() {
        fields["reason"] = reason.into();
    }
    let (level, message) = if status.is_some() {
        (
            crate::logs::Level::Info,
            "native admin signed in as the managed superuser",
        )
    } else {
        (
            crate::logs::Level::Warn,
            "native admin sign-in fell back to the stock login",
        )
    };
    p.logs.lifecycle(app, level, message.into(), fields);
}

/// JSON safe to embed in a script element.
fn embed(v: &Value) -> String {
    v.to_string().replace('<', "\\u003c")
}

fn page(token: &str, record: &Value) -> Response {
    let nonce = crate::crypto::random_hex::<16>();
    let session = embed(&serde_json::json!({"token": token, "record": record}));
    let body = format!(
        "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\n\
         <meta name=\"referrer\" content=\"no-referrer\">\n\
         <title>Opening PocketBase</title></head><body>\n\
         <script nonce=\"{nonce}\">\n\
         try {{ localStorage.setItem('{STORE_KEY}', JSON.stringify({session})); }} catch (e) {{}}\n\
         location.replace('/_/');\n\
         </script>\n\
         <noscript><a href=\"/_/\">Open PocketBase</a></noscript>\n\
         </body></html>\n"
    );
    let mut r = (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        body,
    )
        .into_response();
    let h = r.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_str(&format!(
            "default-src 'none'; script-src 'nonce-{nonce}'; base-uri 'none'; frame-ancestors 'none'"
        ))
        .expect("nonce is hex"),
    );
    r
}

/// The fallback when no session can be started: the stock admin sign-in (D76).
pub fn fallback_redirect() -> Response {
    let mut r = Response::new(axum::body::Body::empty());
    *r.status_mut() = StatusCode::SEE_OTHER;
    let h = r.headers_mut();
    h.insert(header::LOCATION, HeaderValue::from_static("/_/"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn record() -> Value {
        json!({"id": "r1", "collectionName": "_superusers", "email": "a<b>@example.test"})
    }

    #[test]
    fn the_page_carries_the_token_and_the_bundle_key_only() {
        let r = page("tok.en.value", &record());
        let csp = r.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
            .to_string();
        assert_eq!(r.headers()[header::CACHE_CONTROL], "no-store");
        let body =
            futures_util::FutureExt::now_or_never(axum::body::to_bytes(r.into_body(), 1 << 20))
                .unwrap()
                .unwrap();
        let body = String::from_utf8(body.to_vec()).unwrap();
        assert!(body.contains(&format!("localStorage.setItem('{STORE_KEY}'")));
        assert!(body.contains("\"tok.en.value\""));
        assert!(body.contains("location.replace('/_/')"));
        assert!(
            !body.contains("a<b>"),
            "script-embedded JSON never carries a raw <"
        );
        let nonce = csp
            .split("'nonce-")
            .nth(1)
            .unwrap()
            .split('\'')
            .next()
            .unwrap();
        assert!(body.contains(&format!("<script nonce=\"{nonce}\">")));
    }

    #[test]
    fn a_ticket_is_single_use_app_bound_and_expires() {
        let h = Handoff::default();
        h.issue("g1", "notes");
        assert!(
            !h.take("g1", "other"),
            "another app cannot use it (and it is spent)"
        );
        assert!(!h.take("g1", "notes"), "a wrong-app attempt spent it");
        h.issue("g1", "notes");
        assert!(!h.take("g2", "notes"), "another grant has no ticket");
        assert!(h.take("g1", "notes"));
        assert!(!h.take("g1", "notes"), "single use");
        h.tickets
            .lock()
            .unwrap()
            .insert("g3".into(), ("notes".into(), now() - 1));
        assert!(!h.take("g3", "notes"), "expired");
    }

    #[test]
    fn only_catalogued_versions_are_listed_as_tested() {
        for v in TESTED_VERSIONS {
            assert!(
                crate::runtime::is_supported(v),
                "{v} is not a supported runtime"
            );
        }
    }
}
