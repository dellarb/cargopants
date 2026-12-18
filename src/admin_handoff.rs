//! Spike only (opt-in `<ENV>_ADMIN_HANDOFF=on`, default off; no production rollout).
//!
//! One-click stock PocketBase admin for a trusted host administrator, reusing the D76
//! host-session, CSRF-protected, app-bound, one-use grant:
//!
//! 1. The host opens the app's native admin from the dashboard (D76 mint → `GET /_/grant/<code>`).
//!    The gateway redeems the code and sets the grant cookie exactly as D76 does.
//! 2. With the flag on, the redemption redirects to `/_/handoff/start` instead of `/_/`.
//! 3. `/_/handoff/start` sits inside the reserved `/_`: the D29 gate and the D76 grant cover it
//!    like any other native-admin path. On a live grant the gateway asks the app's PocketBase —
//!    through a host-owned hook composed next to the cron hooks — for a native superuser token
//!    minted by PocketBase's own JS VM (`newStaticAuthToken`): short-lived and non-refreshable,
//!    for the app's managed identity record. The token is held in memory only, never logged,
//!    never put in a URL.
//! 4. The gateway answers with a tiny bootstrap page whose script writes the stock bundle's own
//!    auth store entry (`localStorage["__pb_superusers__/_"]`, the bundle's own key for the dashboard) and navigates to `/_/`.
//!    The stock bundle is untouched; no auth call is rewritten or proxied. NOTE: this relies on
//!    the bundle's private storage key — the constraint that decides the feasibility verdict.
//! 5. Any failure (flag off, no managed identity, hook refuses, worker gone) falls back to the
//!    ordinary `/_/` sign-in: the named superuser's password (D76 unchanged).

use crate::naming;
use crate::platform::Platform;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::Value;
#[cfg(test)]
use serde_json::json;
use std::collections::HashMap;
use std::sync::Mutex;

/// How long a minted native token is usable: short. The hook mints exactly this many seconds.
pub const TOKEN_SECONDS: i64 = 120;

/// One minted native session, keyed by the grant cookie's hash (the value that backs the D76
/// grant). The token lives only in memory and dies with its grant or its own expiry.
#[derive(Clone)]
pub struct Session {
    pub token: String,
    pub record: Value,
    pub expires_at: i64,
    pub app: String,
}

#[derive(Default)]
pub struct Handoff {
    /// Per app: the random nonce of the latest worker start.
    workers: Mutex<HashMap<String, String>>,
    sessions: Mutex<HashMap<String, Session>>,
}

impl Handoff {
    /// Registers the per-start nonce and subject for an app; returns the two environment entries
    /// the launcher passes to the worker. A new start replaces the old nonce, so a worker from
    /// an earlier generation can no longer mint through the current nonce.
    pub fn note_start(&self, app: &str, subject: &str) -> [(String, String); 2] {
        let nonce = crate::crypto::random_hex::<32>();
        self.workers
            .lock()
            .expect("handoff workers")
            .insert(app.to_string(), nonce.clone());
        [
            (naming::ADMIN_HANDOFF_KEY_ENV.to_string(), nonce),
            (
                naming::ADMIN_HANDOFF_SUBJECT_ENV.to_string(),
                subject.to_string(),
            ),
        ]
    }

    /// Forgets the app's worker nonce (worker stopped or replaced) and its minted sessions.
    pub fn forget(&self, app: &str) {
        self.workers.lock().expect("handoff workers").remove(app);
        let now = db_now();
        let mut s = self.sessions.lock().expect("handoff sessions");
        s.retain(|_, v| v.expires_at > now && v.app != app);
    }

    fn worker(&self, app: &str) -> Option<String> {
        self.workers
            .lock()
            .expect("handoff workers")
            .get(app)
            .cloned()
    }

    fn put(&self, app: &str, hash: &str, session: Session) {
        let now = db_now();
        let mut s = self.sessions.lock().expect("handoff sessions");
        s.retain(|_, v| v.expires_at > now);
        s.insert(
            hash.to_string(),
            Session {
                app: app.to_string(),
                ..session
            },
        );
    }

    fn get(&self, hash: &str) -> Option<Session> {
        let now = db_now();
        let mut s = self.sessions.lock().expect("handoff sessions");
        s.retain(|_, v| v.expires_at > now);
        s.get(hash).cloned()
    }
}

fn db_now() -> i64 {
    crate::db::now().unix_timestamp()
}

/// The page served for a live grant: it primes the stock dashboard's own auth store and goes
/// to `/_/`. The storage key and record shape are what the pinned bundle (0.43.1) reads:
/// `__pb_superusers__/_` (the `_superusers` store for the dashboard path `/_`) and an auth record.
fn bootstrap_page(session: &Session) -> String {
    let token = serde_json::to_string(&session.token).expect("token is a string");
    let record = serde_json::to_string(&session.record).expect("record is JSON");
    format!(
        "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\n\
         <meta name=\"referrer\" content=\"no-referrer\">\n\
         <title>Opening PocketBase</title></head><body>\n\
         <script>\n\
         (function(){{\n\
         try {{\n\
         localStorage.setItem('__pb_superusers__/_', JSON.stringify({{token: {token}, record: {record}}}));\n\
         }} catch (e) {{}}\n\
         location.replace('/_/');\n\
         }})();\n\
         </script>\n\
         <noscript><a href=\"/_/\">Open PocketBase</a></noscript>\n\
         </body></html>\n"
    )
}

/// Serves `/_/handoff/start` for a live D76 grant (the caller has already checked the gate and
/// the grant): mints a native token through the host-owned hook, holds it for this grant
/// cookie only, and answers with the bootstrap page. `None` means no token could be minted;
/// the caller then redirects to the ordinary `/_/` sign-in.
pub async fn start(p: &Platform, app: &str, port: u16, grant_hash: &str) -> Option<Response> {
    if let Some(session) = p.handoff.get(grant_hash) {
        return Some(page(&session));
    }
    let nonce = p.handoff.worker(app)?;
    let minted = request_token(p, port, &nonce).await?;
    let token = minted.get("token")?.as_str()?.to_string();
    let record = minted.get("record")?.clone();
    let seconds = minted
        .get("expires_in")
        .and_then(Value::as_i64)
        .unwrap_or(TOKEN_SECONDS)
        .clamp(1, TOKEN_SECONDS);
    let session = Session {
        token,
        record,
        expires_at: db_now() + seconds,
        app: app.to_string(),
    };
    p.handoff.put(app, grant_hash, session.clone());
    eprintln!("app {app}: native admin handoff session minted ({seconds} s)");
    Some(page(&session))
}

fn page(session: &Session) -> Response {
    let body = bootstrap_page(session);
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
    r
}

/// Asks the app's worker (the host-owned hook) for a native superuser token. The nonce is the
/// gateway's per-start secret and the subject comes from the worker's own environment; the
/// request carries no app input.
async fn request_token(p: &Platform, port: u16, nonce: &str) -> Option<Value> {
    let url = format!("http://127.0.0.1:{port}/_/handoff/token");
    let resp = p
        .client
        .post(url)
        .header(naming::ADMIN_HANDOFF_HEADER, nonce)
        .timeout(std::time::Duration::from_secs(8))
        .send()
        .await
        .ok()?;
    if resp.status() != StatusCode::OK {
        return None;
    }
    resp.json::<Value>().await.ok()
}

/// The fallback `Location` when no handoff page can be served: the stock admin sign-in (D76).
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

/// The record shape the hook returns for the dashboard's auth store.
#[cfg(test)]
pub(crate) fn test_record(id: &str) -> Value {
    json!({"id": id, "collectionId": "pbc_3142635823", "collectionName": "_superusers", "email": "x@example.test", "verified": true})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bootstrap_page_carries_the_token_and_the_bundle_key_only() {
        let s = Session {
            token: "tok.en.value".into(),
            record: test_record("r1"),
            expires_at: db_now() + 60,
            app: "notes".into(),
        };
        let page = bootstrap_page(&s);
        assert!(page.contains("localStorage.setItem('__pb_superusers__/_'"));
        assert!(page.contains("\"tok.en.value\""));
        assert!(page.contains("location.replace('/_/')"));
        assert!(!page.contains("href=\"/_/?"), "no token in a link");
    }

    #[test]
    fn a_new_start_replaces_the_nonce_and_forget_clears_it() {
        let h = Handoff::default();
        let [k1, s1] = h.note_start("notes", "rec1");
        assert_eq!(k1.0, naming::ADMIN_HANDOFF_KEY_ENV);
        assert_eq!(s1.1, "rec1");
        let [k2, _] = h.note_start("notes", "rec1");
        assert_ne!(k1.1, k2.1);
        assert_eq!(h.worker("notes").unwrap(), k2.1);
        h.forget("notes");
        assert!(h.worker("notes").is_none());
    }

    #[test]
    fn minted_sessions_expire_and_are_dropped() {
        let h = Handoff::default();
        h.put(
            "notes",
            "hash1",
            Session {
                token: "t".into(),
                record: test_record("r1"),
                expires_at: db_now() - 1,
                app: "notes".into(),
            },
        );
        assert!(h.get("hash1").is_none());
        h.put(
            "notes",
            "hash1",
            Session {
                token: "t".into(),
                record: test_record("r1"),
                expires_at: db_now() + 60,
                app: "notes".into(),
            },
        );
        assert!(h.get("hash1").is_some());
        h.forget("notes");
        assert!(h.get("hash1").is_none());
    }
}
