//! D71: the optional host-only PocketBase console.
//!
//! A signed-in host admin asks the management API for a console on one app
//! (`POST /api/v1/apps/{id}/console`). The answer is a single-use, 60-second ticket for the
//! console origin (`CONSOLE_HOST`), a hostname that is neither the management host nor an
//! app's and that never serves app content. Redeeming it creates a console session bound to
//! that app and to the host session it came from. The stock dashboard is then reverse-proxied
//! to the app's worker.
//!
//! Two kinds of session exist:
//!
//! * **Adapter** (the default). The gateway logs in as the app's managed identity (D42) on
//!   the server, exchanges that login for a short non-refreshable impersonation token and
//!   keeps the token in memory beside the session. The browser holds only an HttpOnly cookie
//!   for the console session, plus a made-up "signed in" state the dashboard needs in order to
//!   render: a token-shaped value no PocketBase instance ever issued or accepts. Every
//!   request is authenticated upstream with the server-held token and anything the browser
//!   sends as credentials is discarded.
//! * **Native** (a manual choice, or the fallback when the automatic login failed or timed
//!   out). The dashboard is proxied unmodified behind the same gate and the operator signs in
//!   with their own native superuser account. The adapter, the managed identity and any
//!   credential of the platform are not involved.
//!
//! Both are checked against the dashboard session they came from on *every* request, close
//! when it ends (logout, revocation, expiry), and close on their own after
//! [`SESSION_TTL`]. Nothing here is stored: a restart ends every console session.

use crate::{
    api::{Caller, JsonBody},
    db,
    error::ApiError,
    logs::Level,
    naming::{CONSOLE_COOKIE_INSECURE, CONSOLE_COOKIE_SECURE},
    platform::Platform,
    proxy::{self, ConsoleForward},
    sessions,
};
use axum::{
    Extension, Json,
    body::{Body, to_bytes},
    extract::{Path, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::watch;
use zeroize::Zeroizing;

/// A ticket is redeemed within this long, once.
pub const TICKET_TTL: Duration = Duration::from_secs(60);
/// A console session never lasts longer than this, whatever the host session does.
pub const SESSION_TTL: Duration = Duration::from_secs(20 * 60);
/// The one automatic login attempt (worker start included) is abandoned after this.
pub const AUTO_LOGIN_TIMEOUT: Duration = Duration::from_secs(20);
/// How often live console sessions are re-checked against their host session.
pub const SWEEP_INTERVAL: Duration = Duration::from_secs(2);
const MAX_TICKETS: usize = 64;
const MAX_SESSIONS: usize = 64;
/// Paths the adapter answers itself; nothing under this prefix reaches a worker.
const OWN_PREFIX: &str = "/__console/";
const SEED_PATH: &str = "/__console/seed.js";
const STATUS_PATH: &str = "/__console/status";
/// PocketBase's fixed id for the `_superusers` collection.
const SUPERUSERS_ID: &str = "pbc_3142635823";
const SUPERUSERS: &str = "_superusers";
/// What the dashboard shows as the signed-in account in adapter mode.
const FAKE_RECORD_ID: &str = "hostconsole0001";
const FAKE_EMAIL: &str = "host-admin@platform.invalid";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Login {
    Automatic,
    Native,
}

impl Login {
    fn as_str(self) -> &'static str {
        match self {
            Login::Automatic => "automatic",
            Login::Native => "native",
        }
    }
}

struct Ticket {
    app: String,
    host_session: String,
    key_id: String,
    login: Login,
    expires: Instant,
}

enum Credentials {
    /// The server-held upstream token and the made-up signed-in state shown to the browser.
    Adapter {
        upstream: Zeroizing<String>,
        fake_token: String,
        fake_record: Value,
    },
    Native,
}

pub struct Session {
    /// Public, non-secret identifier (audit, and the "replaced by another console" guard).
    pub id: String,
    pub app: String,
    host_session: String,
    key_id: String,
    expires: Instant,
    credentials: Credentials,
    closed: watch::Sender<bool>,
}

#[derive(Default)]
struct Inner {
    tickets: HashMap<String, Ticket>,
    sessions: HashMap<String, Arc<Session>>,
}

/// The in-memory ticket and session tables.
#[derive(Default)]
pub struct Console {
    inner: Mutex<Inner>,
}

/// Why a console session ended (audit).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Closed {
    Logout,
    HostSessionEnded,
    Expired,
    Replaced,
    AppUnavailable,
    UpstreamRejected,
}

impl Closed {
    fn as_str(self) -> &'static str {
        match self {
            Closed::Logout => "logout",
            Closed::HostSessionEnded => "host_session_ended",
            Closed::Expired => "expired",
            Closed::Replaced => "replaced",
            Closed::AppUnavailable => "app_unavailable",
            Closed::UpstreamRejected => "upstream_rejected",
        }
    }
}

impl Console {
    fn issue(&self, ticket: Ticket) -> Option<String> {
        let mut inner = self.inner.lock().expect("console");
        let now = Instant::now();
        inner.tickets.retain(|_, t| t.expires > now);
        if inner.tickets.len() >= MAX_TICKETS {
            return None;
        }
        let token = sessions::new_token();
        inner.tickets.insert(sessions::hash(&token), ticket);
        Some(token)
    }

    /// Single use: a ticket that is found is gone.
    fn redeem(&self, token: &str) -> Option<Ticket> {
        let mut inner = self.inner.lock().expect("console");
        let ticket = inner.tickets.remove(&sessions::hash(token))?;
        (ticket.expires > Instant::now()).then_some(ticket)
    }

    /// Insert a new session, closing every older one of the same host session (one console
    /// per browser sign-in: the console origin has a single cookie).
    fn insert(
        &self,
        token: &str,
        session: Session,
    ) -> Result<(Arc<Session>, Vec<Arc<Session>>), ()> {
        let mut inner = self.inner.lock().expect("console");
        let now = Instant::now();
        let dead: Vec<_> = inner
            .sessions
            .iter()
            .filter(|(_, s)| s.expires <= now)
            .map(|(k, _)| k.clone())
            .collect();
        let mut replaced: Vec<Arc<Session>> = Vec::new();
        for k in dead {
            replaced.extend(inner.sessions.remove(&k));
        }
        let older: Vec<_> = inner
            .sessions
            .iter()
            .filter(|(_, s)| s.host_session == session.host_session)
            .map(|(k, _)| k.clone())
            .collect();
        for k in older {
            replaced.extend(inner.sessions.remove(&k));
        }
        if inner.sessions.len() >= MAX_SESSIONS {
            return Err(());
        }
        let session = Arc::new(session);
        inner
            .sessions
            .insert(sessions::hash(token), session.clone());
        Ok((session, replaced))
    }

    fn lookup(&self, token: &str) -> Option<Arc<Session>> {
        let inner = self.inner.lock().expect("console");
        inner
            .sessions
            .get(&sessions::hash(token))
            .filter(|s| s.expires > Instant::now())
            .cloned()
    }

    fn remove(&self, session: &Session) -> bool {
        let mut inner = self.inner.lock().expect("console");
        let before = inner.sessions.len();
        inner.sessions.retain(|_, s| s.id != session.id);
        let _ = session.closed.send(true);
        inner.sessions.len() != before
    }

    /// Close every console session opened from one host session. Returns them for audit.
    pub fn close_host_session(&self, host_session: &str) -> Vec<Arc<Session>> {
        let mut inner = self.inner.lock().expect("console");
        let keys: Vec<_> = inner
            .sessions
            .iter()
            .filter(|(_, s)| s.host_session == host_session)
            .map(|(k, _)| k.clone())
            .collect();
        let mut out = Vec::new();
        for k in keys {
            if let Some(s) = inner.sessions.remove(&k) {
                let _ = s.closed.send(true);
                out.push(s);
            }
        }
        inner.tickets.retain(|_, t| t.host_session != host_session);
        out
    }

    fn snapshot(&self) -> Vec<Arc<Session>> {
        let inner = self.inner.lock().expect("console");
        inner.sessions.values().cloned().collect()
    }

    /// (pending tickets, live sessions); for tests and diagnostics.
    pub fn counts(&self) -> (usize, usize) {
        let inner = self.inner.lock().expect("console");
        (inner.tickets.len(), inner.sessions.len())
    }
}

// ---------------------------------------------------------------- audit

/// D71: who (the host key and its dashboard session) did what on which app, never a
/// credential, token, cookie or ticket.
fn audit(p: &Platform, app: &str, event: &str, actor: &str, host_session: &str, extra: Value) {
    if crate::validate::app_id(app).is_err() {
        return;
    }
    let mut fields = json!({
        "event": "app.console",
        "operation": event,
        "actor_key_id": actor,
        "host_session_id": host_session,
    });
    if let (Value::Object(dst), Value::Object(src)) = (&mut fields, extra) {
        dst.extend(src);
    }
    p.logs.lifecycle(
        app,
        Level::Info,
        format!("PocketBase console {event}"),
        fields,
    );
}

fn audit_closed(p: &Platform, s: &Session, why: Closed) {
    audit(
        p,
        &s.app,
        "console.closed",
        &s.key_id,
        &s.host_session,
        json!({"console_session": s.id, "reason": why.as_str(), "login": s.login().as_str()}),
    );
}

impl Session {
    fn login(&self) -> Login {
        match self.credentials {
            Credentials::Adapter { .. } => Login::Automatic,
            Credentials::Native => Login::Native,
        }
    }
}

// ---------------------------------------------------------------- management API

#[derive(Deserialize, Default, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum LoginReq {
    #[default]
    Automatic,
    Native,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenReq {
    #[serde(default)]
    login: LoginReq,
}

/// `POST /api/v1/apps/{id}/console`: host scope, dashboard session only.
pub async fn open(
    State(p): State<Arc<Platform>>,
    Path(id): Path<String>,
    Extension(caller): Extension<Caller>,
    JsonBody(req): JsonBody<OpenReq>,
) -> Result<Response, ApiError> {
    let Some(console_host) = p.cfg.console_host.clone() else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "console_disabled",
            "the PocketBase console is not enabled on this host",
        ));
    };
    // A console is a browser surface tied to a sign-in: a bearer host key has none to tie to.
    let Caller::Host {
        key_id,
        session: Some(session),
        ..
    } = caller
    else {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "session_required",
            "the PocketBase console opens only from a signed-in dashboard session",
        ));
    };
    p.app_row(&id).await?;
    let usable = p
        .route_for_app(&id)
        .await
        .is_some_and(|r| r.lifecycle == "deployed" && r.mode != crate::platform::Mode::Disabled);
    if !usable {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "console_unavailable",
            "the app has no running release to open a console on",
        ));
    }
    let login = match req.login {
        LoginReq::Automatic => Login::Automatic,
        LoginReq::Native => Login::Native,
    };
    let ticket = Ticket {
        app: id.clone(),
        host_session: session.id.clone(),
        key_id: key_id.clone(),
        login,
        expires: Instant::now() + TICKET_TTL,
    };
    let Some(token) = p.console.issue(ticket) else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "console_busy",
            "too many console openings are pending; try again shortly",
        ));
    };
    audit(
        &p,
        &id,
        "console.requested",
        &key_id,
        &session.id,
        json!({"login": login.as_str()}),
    );
    let expires = db::fmt(db::now() + time::Duration::seconds(TICKET_TTL.as_secs() as i64));
    let mut resp = (
        StatusCode::CREATED,
        Json(json!({
            "host": console_host,
            "path": format!("/open?ticket={token}"),
            "login": login.as_str(),
            "expires_at": expires,
        })),
    )
        .into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}

/// Dashboard logout: every console opened from this sign-in closes with it.
pub fn close_for_logout(p: &Platform, host_session: &str) {
    for s in p.console.close_host_session(host_session) {
        audit_closed(p, &s, Closed::Logout);
    }
}

// ---------------------------------------------------------------- liveness

/// Is the host session a console session came from still a live host sign-in? The same
/// conditions as the dashboard's own session check (D10).
async fn host_session_alive(p: &Platform, host_session: &str) -> bool {
    let id = host_session.to_string();
    let Ok(Some(row)) = p.db.run(move |c| db::session_by_id(c, &id)).await else {
        return false;
    };
    let now = db::now();
    let idle = time::Duration::seconds(sessions::IDLE_TIMEOUT_SECONDS);
    db::parse_time(&row.expires_at).is_some_and(|t| t > now)
        && db::parse_time(&row.last_seen_at).is_some_and(|t| t + idle > now)
        && row.key.scope_type == "host"
        && row.key.check_active().is_ok()
}

/// Background check: sessions whose host sign-in ended (a revoked key deletes its dashboard
/// sessions) or whose own lifetime ran out close promptly, which also ends open streams.
pub async fn sweep_loop(p: Arc<Platform>) {
    let mut tick = tokio::time::interval(SWEEP_INTERVAL);
    loop {
        tick.tick().await;
        if p.stopping.load(std::sync::atomic::Ordering::Acquire) {
            return;
        }
        sweep_once(&p).await;
    }
}

pub async fn sweep_once(p: &Platform) {
    let now = Instant::now();
    for s in p.console.snapshot() {
        let why = if s.expires <= now {
            Some(Closed::Expired)
        } else if !host_session_alive(p, &s.host_session).await {
            Some(Closed::HostSessionEnded)
        } else {
            None
        };
        if let Some(why) = why
            && p.console.remove(&s)
        {
            audit_closed(p, &s, why);
        }
    }
}

// ---------------------------------------------------------------- console origin

fn cookie_name(secure: bool) -> &'static str {
    if secure {
        CONSOLE_COOKIE_SECURE
    } else {
        CONSOLE_COOKIE_INSECURE
    }
}

fn cookie_attrs(secure: bool) -> &'static str {
    if secure {
        "; HttpOnly; SameSite=Strict; Path=/; Secure"
    } else {
        "; HttpOnly; SameSite=Strict; Path=/"
    }
}

fn set_cookie(token: &str, secure: bool, max_age: u64) -> String {
    format!(
        "{}={token}{}; Max-Age={max_age}",
        cookie_name(secure),
        cookie_attrs(secure)
    )
}

fn clear_cookie(secure: bool) -> String {
    format!(
        "{}={}; Max-Age=0",
        cookie_name(secure),
        cookie_attrs(secure)
    )
}

fn cookie_token(headers: &HeaderMap, secure: bool) -> Option<String> {
    let name = cookie_name(secure);
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.trim().to_string())
        .filter(|t| sessions::plausible_token(t))
}

/// The management origin as this browser reached the gateway: same scheme rule as the
/// cookie, and the port the console was reached on (the two share a listener or a proxy).
fn management_url(p: &Platform, headers: &HeaderMap) -> String {
    let scheme = if p.cfg.cookie_secure { "https" } else { "http" };
    let port = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .and_then(|h| h.rsplit_once(':'))
        .map(|(_, port)| port)
        .filter(|port| {
            !port.is_empty() && port.len() <= 5 && port.bytes().all(|b| b.is_ascii_digit())
        });
    match port {
        Some(port) => format!("{scheme}://{}:{port}/", p.cfg.management_host),
        None => format!("{scheme}://{}/", p.cfg.management_host),
    }
}

fn plain(status: StatusCode, code: &'static str, message: &'static str) -> Response {
    let mut r = ApiError::new(status, code, message).into_response();
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

fn wants_document(method: &Method, headers: &HeaderMap) -> bool {
    *method == Method::GET
        && (headers
            .get("sec-fetch-mode")
            .is_some_and(|v| v == "navigate")
            || (!headers.contains_key("sec-fetch-mode")
                && headers
                    .get(header::ACCEPT)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|a| a.contains("text/html"))))
}

/// The session is over for this request: documents go back to the dashboard sign-in, never to a
/// console page; everything else gets a `401`. The stale cookie is cleared either way.
fn ended(p: &Platform, req_method: &Method, headers: &HeaderMap) -> Response {
    let mut resp = if wants_document(req_method, headers) {
        let mut r = Response::new(Body::empty());
        *r.status_mut() = StatusCode::SEE_OTHER;
        if let Ok(v) = HeaderValue::from_str(&management_url(p, headers)) {
            r.headers_mut().insert(header::LOCATION, v);
        }
        r
    } else {
        plain(
            StatusCode::UNAUTHORIZED,
            "console_session_ended",
            "the console session has ended; open it again from the dashboard",
        )
    };
    let h = resp.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Ok(v) = HeaderValue::from_str(&clear_cookie(p.cfg.cookie_secure)) {
        h.insert(header::SET_COOKIE, v);
    }
    resp
}

/// Cross-site request defence for the console origin. SameSite does not separate sibling
/// subdomains, and an app served under one is untrusted code: a state-changing request must
/// name this origin, and a request the browser says came from elsewhere may only be a
/// top-level page navigation.
fn request_origin_ok(p: &Platform, console_host: &str, req: &Request) -> bool {
    let secure = p.cfg.cookie_secure;
    let headers = req.headers();
    let safe = matches!(*req.method(), Method::GET | Method::HEAD);
    match headers.get(header::ORIGIN) {
        Some(o) => {
            if !o
                .to_str()
                .is_ok_and(|o| sessions::origin_ok(o, console_host, secure))
            {
                return false;
            }
        }
        None if !safe => return false,
        None => {}
    }
    match headers.get("sec-fetch-site").and_then(|v| v.to_str().ok()) {
        None | Some("same-origin") | Some("none") => true,
        Some(_) => {
            *req.method() == Method::GET
                && headers
                    .get("sec-fetch-mode")
                    .is_some_and(|v| v == "navigate")
                && headers
                    .get("sec-fetch-dest")
                    .is_some_and(|v| v == "document")
        }
    }
}

/// Everything addressed to the console hostname.
pub async fn handle(p: Arc<Platform>, peer: Option<std::net::IpAddr>, req: Request) -> Response {
    let Some(console_host) = p.cfg.console_host.clone() else {
        return plain(
            StatusCode::NOT_FOUND,
            "unknown_host",
            "no application is served on this host",
        );
    };
    if !request_origin_ok(&p, &console_host, &req) {
        return plain(
            StatusCode::FORBIDDEN,
            "console_cross_site",
            "the console does not answer requests that come from another site",
        );
    }
    let path = req.uri().path().to_string();
    if path == "/open" {
        return redeem(&p, req).await;
    }
    let secure = p.cfg.cookie_secure;
    let headers = req.headers().clone();
    let method = req.method().clone();
    let Some(session) = cookie_token(&headers, secure).and_then(|token| p.console.lookup(&token))
    else {
        return ended(&p, &method, &headers);
    };
    // Active host authorization on every request (D71): the sign-in this console came from
    // must still be live, and the app must still be one that can answer.
    if !host_session_alive(&p, &session.host_session).await {
        if p.console.remove(&session) {
            audit_closed(&p, &session, Closed::HostSessionEnded);
        }
        return ended(&p, &method, &headers);
    }
    let Some(route) = p.route_for_app(&session.app).await else {
        if p.console.remove(&session) {
            audit_closed(&p, &session, Closed::AppUnavailable);
        }
        return ended(&p, &method, &headers);
    };
    if let Some(answer) = proxy::state_answer(&route) {
        return answer;
    }
    if path.starts_with(OWN_PREFIX) {
        return own_path(&p, &session, &path, &headers);
    }
    match &session.credentials {
        Credentials::Native => {
            let fwd = ConsoleForward {
                bearer: None,
                closed: session.closed.subscribe(),
                inject: None,
            };
            let host = route.hostname.clone();
            proxy::forward(p, host, route, peer, req, Some(fwd)).await
        }
        Credentials::Adapter {
            upstream,
            fake_token,
            fake_record,
        } => {
            let segments = match segments(&path) {
                Some(s) => s,
                None => return refused(),
            };
            // The dashboard's own sign-in calls are answered here with the made-up state;
            // whatever credentials the browser put in them are dropped unread.
            if method == Method::POST && is_login_call(&segments) {
                return Json(json!({"token": fake_token, "record": fake_record})).into_response();
            }
            let managed = crate::delegated::managed_identity_id(&p, &session.app).await;
            let (parts, body) = req.into_parts();
            let body = match to_bytes(body, proxy::MAX_REQUEST).await {
                Ok(b) => b,
                Err(_) => {
                    return plain(
                        StatusCode::PAYLOAD_TOO_LARGE,
                        "payload_too_large",
                        "request body rejected",
                    );
                }
            };
            if !allowed(&parts.method, &segments, &body, managed.as_deref()) {
                return refused();
            }
            let inject = is_dashboard_document(&parts.method, &segments)
                .then(|| format!("<script src=\"{SEED_PATH}\"></script>"));
            let fwd = ConsoleForward {
                bearer: Some(upstream.clone()),
                closed: session.closed.subscribe(),
                inject,
            };
            let req = Request::from_parts(parts, Body::from(body));
            let host = route.hostname.clone();
            let resp = proxy::forward(p.clone(), host, route, peer, req, Some(fwd)).await;
            if resp.status() == StatusCode::UNAUTHORIZED {
                // The upstream no longer accepts the server-held token (identity rotated,
                // token lapsed): end the session rather than present a half-signed-in page.
                if p.console.remove(&session) {
                    audit_closed(&p, &session, Closed::UpstreamRejected);
                }
                return ended(&p, &method, &headers);
            }
            resp
        }
    }
}

fn refused() -> Response {
    plain(
        StatusCode::FORBIDDEN,
        "console_forbidden",
        "the console does not allow this PocketBase operation",
    )
}

/// `/__console/…`: the seed script and the liveness probe, both session-gated already.
fn own_path(p: &Platform, session: &Session, path: &str, headers: &HeaderMap) -> Response {
    match path {
        STATUS_PATH => {
            let left = session.expires.saturating_duration_since(Instant::now());
            let mut r = Json(json!({"console_session": session.id, "expires_in": left.as_secs()}))
                .into_response();
            r.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            r
        }
        SEED_PATH => {
            let Credentials::Adapter {
                fake_token,
                fake_record,
                ..
            } = &session.credentials
            else {
                return plain(StatusCode::NOT_FOUND, "not_found", "no such endpoint");
            };
            let js = seed_script(
                fake_token,
                fake_record,
                &session.id,
                &management_url(p, headers),
            );
            let mut r = Response::new(Body::from(js));
            let h = r.headers_mut();
            h.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/javascript; charset=utf-8"),
            );
            h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            h.insert(
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            );
            r
        }
        _ => plain(StatusCode::NOT_FOUND, "not_found", "no such endpoint"),
    }
}

/// The script placed ahead of the stock dashboard bundle. It seeds the dashboard's own
/// per-path auth store with the made-up signed-in state, hands a replaced tab back to the
/// dashboard sign-in, and sends the page there as soon as the session ends. It holds no
/// credential: every value in it is either made up or public.
fn seed_script(
    fake_token: &str,
    fake_record: &Value,
    session_id: &str,
    management: &str,
) -> String {
    let state = json!({"token": fake_token, "record": fake_record}).to_string();
    format!(
        r#"(function () {{
  var MGMT = {management};
  var SID = {sid};
  var MARK = "__console_session";
  try {{
    var path = location.pathname;
    if (path.length > 1 && path.slice(-1) === "/") path = path.slice(0, -1);
    localStorage.setItem("__pb_superusers__" + path, {state_literal});
    localStorage.setItem(MARK, SID);
  }} catch (e) {{}}
  function leave() {{ location.replace(MGMT); }}
  function replaced() {{
    try {{ if (localStorage.getItem(MARK) !== SID) leave(); }} catch (e) {{}}
  }}
  window.addEventListener("storage", function (e) {{ if (e.key === MARK) replaced(); }});
  window.addEventListener("focus", replaced);
  document.addEventListener("visibilitychange", function () {{ if (!document.hidden) replaced(); }});
  setInterval(function () {{
    fetch("{STATUS_PATH}", {{ credentials: "same-origin", cache: "no-store" }})
      .then(function (r) {{ if (r.status === 401) leave(); }})
      .catch(function () {{}});
  }}, 5000);
}})();
"#,
        management = json!(management),
        sid = json!(session_id),
        state_literal = json!(state),
    )
}

// ---------------------------------------------------------------- ticket redemption

async fn redeem(p: &Arc<Platform>, req: Request) -> Response {
    let secure = p.cfg.cookie_secure;
    let headers = req.headers().clone();
    let query = req.uri().query().unwrap_or("");
    let ticket_token = query
        .split('&')
        .find_map(|kv| kv.strip_prefix("ticket="))
        .filter(|t| sessions::plausible_token(t))
        .map(str::to_string);
    let invalid = || {
        plain(
            StatusCode::FORBIDDEN,
            "console_ticket_invalid",
            "this console link is not valid any more; open the console from the dashboard again",
        )
    };
    if *req.method() != Method::GET {
        return plain(
            StatusCode::METHOD_NOT_ALLOWED,
            "method_not_allowed",
            "method not allowed for this endpoint",
        );
    }
    let Some(ticket) = ticket_token.and_then(|t| p.console.redeem(&t)) else {
        return invalid();
    };
    if !host_session_alive(p, &ticket.host_session).await {
        return ended(p, &Method::GET, &headers);
    }
    let Some(route) = p.route_for_app(&ticket.app).await else {
        return invalid();
    };
    if let Some(answer) = proxy::state_answer(&route) {
        return answer;
    }

    // Try the automatic login once. The attempt either yields a server-held upstream token
    // or is dropped whole: nothing of a failed attempt outlives it, and the operator lands
    // on the unmodified PocketBase login behind this same gate.
    let mut fallback: Option<&'static str> = None;
    let mut credentials = Credentials::Native;
    if ticket.login == Login::Automatic {
        let ttl = SESSION_TTL;
        match tokio::time::timeout(AUTO_LOGIN_TIMEOUT, mint(p, &route, &ticket.app, ttl)).await {
            Ok(Ok(upstream)) => {
                credentials = Credentials::Adapter {
                    upstream,
                    fake_token: fake_token(unix_now() + ttl.as_secs() as i64),
                    fake_record: json!({
                        "collectionId": SUPERUSERS_ID,
                        "collectionName": SUPERUSERS,
                        "id": FAKE_RECORD_ID,
                        "email": FAKE_EMAIL,
                        "verified": true,
                    }),
                };
            }
            Ok(Err(reason)) => fallback = Some(reason),
            Err(_) => fallback = Some("timeout"),
        }
    }
    let token = sessions::new_token();
    let session = Session {
        id: sessions::new_id().replacen("s_", "c_", 1),
        app: ticket.app.clone(),
        host_session: ticket.host_session.clone(),
        key_id: ticket.key_id.clone(),
        expires: Instant::now() + SESSION_TTL,
        credentials,
        closed: watch::channel(false).0,
    };
    let login = session.login();
    let id = session.id.clone();
    let Ok((_, replaced)) = p.console.insert(&token, session) else {
        return plain(
            StatusCode::SERVICE_UNAVAILABLE,
            "console_busy",
            "too many console sessions are open",
        );
    };
    for old in replaced {
        let _ = old.closed.send(true);
        audit_closed(p, &old, Closed::Replaced);
    }
    if let Some(reason) = fallback {
        audit(
            p,
            &ticket.app,
            "console.fallback",
            &ticket.key_id,
            &ticket.host_session,
            json!({"console_session": id, "reason": reason}),
        );
    }
    audit(
        p,
        &ticket.app,
        "console.opened",
        &ticket.key_id,
        &ticket.host_session,
        json!({"console_session": id, "login": login.as_str(), "requested": ticket.login.as_str()}),
    );
    let mut resp = Response::new(Body::empty());
    *resp.status_mut() = StatusCode::SEE_OTHER;
    let h = resp.headers_mut();
    h.insert(header::LOCATION, HeaderValue::from_static("/_/"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    if let Ok(v) = HeaderValue::from_str(&set_cookie(&token, secure, SESSION_TTL.as_secs())) {
        h.insert(header::SET_COOKIE, v);
    }
    resp
}

fn unix_now() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

/// The made-up token shape the dashboard needs: a JWT whose payload says "superuser, not
/// refreshable, expires with this session" and whose signature is random bytes. No
/// PocketBase instance issued it or would accept it.
fn fake_token(exp: i64) -> String {
    let header = B64.encode(br#"{"alg":"HS256","typ":"JWT"}"#);
    let claims = json!({
        "collectionId": SUPERUSERS_ID,
        "exp": exp,
        "id": FAKE_RECORD_ID,
        "refreshable": false,
        "type": "auth",
    });
    let payload = B64.encode(claims.to_string());
    let signature = B64.encode(crate::crypto::random::<32>());
    format!("{header}.{payload}.{signature}")
}

/// Log in as the managed identity on the server, exchange that login for a non-refreshable
/// impersonation token that lasts as long as the console session, and drop the login.
/// Failure reasons are fixed words: never a response body, never a credential.
async fn mint(
    p: &Arc<Platform>,
    route: &Arc<crate::platform::AppRoute>,
    app: &str,
    ttl: Duration,
) -> Result<Zeroizing<String>, &'static str> {
    let Ok(Some((email, password, record))) = crate::delegated::console_credentials(p, app).await
    else {
        return Err("no_managed_identity");
    };
    let global = p
        .requests
        .clone()
        .try_acquire_owned()
        .map_err(|_| "capacity")?;
    let local = route
        .runtime
        .requests
        .clone()
        .try_acquire_owned()
        .map_err(|_| "capacity")?;
    // Detached, as for ordinary traffic: a start in progress survives this task being
    // abandoned at the timeout, and the per-app lock deduplicates starts.
    let _lease = tokio::spawn(p.clone().acquire(route.clone(), global, local))
        .await
        .map_err(|_| "start_failed")?
        .map_err(|_| "start_failed")?;
    let base = format!("http://127.0.0.1:{}", route.runtime.port);
    let call = |path: String, token: Option<String>, body: Value| {
        let mut r = p
            .client
            .post(format!("{base}{path}"))
            .timeout(Duration::from_secs(8))
            .json(&body);
        if let Some(t) = token {
            r = r.bearer_auth(t);
        }
        r
    };
    let login: Value = {
        let resp = call(
            format!("/api/collections/{SUPERUSERS}/auth-with-password"),
            None,
            json!({"identity": email.as_str(), "password": password.as_str()}),
        )
        .send()
        .await
        .map_err(|_| "login_failed")?;
        if resp.status() != reqwest::StatusCode::OK {
            return Err("login_failed");
        }
        resp.json().await.map_err(|_| "login_failed")?
    };
    let login_token = Zeroizing::new(login["token"].as_str().ok_or("login_failed")?.to_string());
    if login["record"]["id"] != record.as_str() {
        return Err("login_failed");
    }
    drop(login);
    let resp = call(
        format!("/api/collections/{SUPERUSERS}/impersonate/{record}"),
        Some(login_token.as_str().to_string()),
        json!({"duration": ttl.as_secs()}),
    )
    .send()
    .await
    .map_err(|_| "impersonate_failed")?;
    if resp.status() != reqwest::StatusCode::OK {
        return Err("impersonate_failed");
    }
    let minted: Value = resp.json().await.map_err(|_| "impersonate_failed")?;
    let token = minted["token"].as_str().ok_or("impersonate_failed")?;
    Ok(Zeroizing::new(token.to_string()))
}

// ---------------------------------------------------------------- what an adapter session may do

/// Decode and split a request path into segments, refusing anything that could name a
/// different route than the one it appears to (dot segments, undecodable escapes).
fn segments(path: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    for raw in path.split('/').filter(|s| !s.is_empty()) {
        let mut bytes = Vec::with_capacity(raw.len());
        let mut it = raw.bytes();
        while let Some(b) = it.next() {
            if b == b'%' {
                let hi = it.next()?;
                let lo = it.next()?;
                let hex = [hi, lo];
                let v = u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?;
                bytes.push(v);
            } else {
                bytes.push(b);
            }
        }
        let seg = String::from_utf8(bytes).ok()?;
        if seg == "." || seg == ".." || seg.contains('/') || seg.contains('\\') {
            return None;
        }
        out.push(seg);
    }
    Some(out)
}

fn is_superusers(segment: &str) -> bool {
    segment == SUPERUSERS || segment == SUPERUSERS_ID
}

fn is_login_call(s: &[String]) -> bool {
    matches!(s, [a, b, c, d]
        if a == "api" && b == "collections" && is_superusers(c)
            && (d == "auth-refresh" || d == "auth-with-password"))
}

fn is_dashboard_document(method: &Method, s: &[String]) -> bool {
    *method == Method::GET && matches!(s, [d] if d == "_")
}

/// The fixed rule for an adapter session. It is deliberately narrow around two things:
/// no route may mint or return a native credential of the superusers collection, and the
/// managed identity record (which the console itself runs as) cannot be changed or removed
/// from inside the console. The same rule is applied to each request of a batch.
fn allowed(method: &Method, s: &[String], body: &[u8], managed: Option<&str>) -> bool {
    match s {
        [api, files, token] if api == "api" && files == "files" && token == "token" => false,
        [api, batch] if api == "api" && batch == "batch" => {
            let Ok(v) = serde_json::from_slice::<Value>(body) else {
                return false;
            };
            let Some(list) = v.get("requests").and_then(Value::as_array) else {
                return false;
            };
            list.iter().all(|r| {
                let (Some(m), Some(url)) = (
                    r.get("method").and_then(Value::as_str),
                    r.get("url").and_then(Value::as_str),
                ) else {
                    return false;
                };
                let (Ok(m), url) = (m.to_ascii_uppercase().parse::<Method>(), url) else {
                    return false;
                };
                let path = url.split(['?', '#']).next().unwrap_or("");
                let path = if path.starts_with('/') {
                    path.to_string()
                } else {
                    format!("/{path}")
                };
                match segments(&path) {
                    // A batch may not nest or carry the adapter's own prefix.
                    Some(inner) => {
                        !matches!(inner.as_slice(), [api, batch] if api == "api" && batch == "batch")
                            && allowed(&m, &inner, &[], managed)
                    }
                    None => false,
                }
            })
        }
        [api, collections, c, rest @ ..]
            if api == "api" && collections == "collections" && is_superusers(c) =>
        {
            match rest {
                [] => *method == Method::GET,
                [auth] if auth == "auth-methods" => *method == Method::GET,
                [records] if records == "records" => {
                    matches!(*method, Method::GET | Method::POST)
                }
                [records, id] if records == "records" => {
                    if matches!(*method, Method::GET) {
                        true
                    } else if matches!(*method, Method::PATCH | Method::PUT | Method::DELETE) {
                        managed != Some(id.as_str()) && managed.is_some()
                    } else {
                        false
                    }
                }
                // auth-with-*, impersonate, OTP, password reset, external auths, …
                _ => false,
            }
        }
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segs(path: &str) -> Vec<String> {
        segments(path).expect("segments")
    }

    fn ok(method: Method, path: &str, managed: Option<&str>) -> bool {
        allowed(&method, &segs(path), &[], managed)
    }

    const M: &str = "managedrecord01";

    #[test]
    fn superuser_credentials_never_come_out_of_adapter_routes() {
        for path in [
            "/api/collections/_superusers/auth-with-password",
            "/api/collections/_superusers/auth-refresh",
            "/api/collections/_superusers/impersonate/abc",
            "/api/collections/_superusers/request-otp",
            "/api/collections/_superusers/auth-with-oauth2",
            "/api/collections/pbc_3142635823/impersonate/abc",
            "/api/collections/%5Fsuperusers/impersonate/abc",
            "/api//collections/_superusers/impersonate/abc",
            "/api/files/token",
        ] {
            for m in [Method::GET, Method::POST] {
                assert!(!ok(m.clone(), path, Some(M)), "{m} {path}");
            }
        }
        // Other collections are ordinary dashboard business.
        assert!(ok(
            Method::POST,
            "/api/collections/users/impersonate/abc",
            Some(M)
        ));
        assert!(ok(
            Method::GET,
            "/api/collections/_superusers/records",
            Some(M)
        ));
        assert!(ok(
            Method::POST,
            "/api/collections/_superusers/records",
            Some(M)
        ));
        assert!(ok(
            Method::GET,
            "/api/collections/_superusers/auth-methods",
            Some(M)
        ));
        assert!(ok(Method::GET, "/api/settings", Some(M)));
    }

    #[test]
    fn the_managed_identity_record_is_read_only_from_the_console() {
        let own = format!("/api/collections/_superusers/records/{M}");
        let by_id = format!("/api/collections/pbc_3142635823/records/{M}");
        for path in [&own, &by_id] {
            assert!(ok(Method::GET, path, Some(M)));
            for m in [Method::PATCH, Method::PUT, Method::DELETE] {
                assert!(!ok(m.clone(), path, Some(M)), "{m} {path}");
            }
        }
        let other = "/api/collections/_superusers/records/humanrecord001";
        assert!(ok(Method::PATCH, other, Some(M)));
        assert!(ok(Method::DELETE, other, Some(M)));
        // Without a known identity the rule cannot tell, so writes to records fail closed.
        assert!(!ok(Method::DELETE, other, None));
        // The collection definition itself is read-only.
        assert!(!ok(Method::PATCH, "/api/collections/_superusers", Some(M)));
        assert!(ok(Method::GET, "/api/collections/_superusers", Some(M)));
    }

    #[test]
    fn a_batch_cannot_smuggle_a_refused_route() {
        let body = |url: &str, method: &str| {
            json!({"requests": [{"method": method, "url": url}]})
                .to_string()
                .into_bytes()
        };
        let s = segs("/api/batch");
        assert!(allowed(
            &Method::POST,
            &s,
            &body("/api/collections/posts/records", "POST"),
            Some(M)
        ));
        for (url, m) in [
            ("/api/collections/_superusers/impersonate/x", "POST"),
            (
                &format!("/api/collections/_superusers/records/{M}"),
                "DELETE",
            ),
            ("/api/files/token", "GET"),
            ("api/collections/_superusers/auth-with-password", "post"),
            ("/api/batch", "POST"),
        ] {
            assert!(
                !allowed(&Method::POST, &s, &body(url, m), Some(M)),
                "{m} {url}"
            );
        }
        assert!(!allowed(&Method::POST, &s, b"not json", Some(M)));
        assert!(!allowed(&Method::POST, &s, b"{}", Some(M)));
    }

    #[test]
    fn paths_that_hide_their_route_are_refused() {
        assert!(segments("/api/../x").is_none());
        assert!(segments("/api/%2e%2e/x").is_none());
        assert!(segments("/api/a%2Fb").is_none());
        assert!(segments("/api/%zz").is_none());
        assert_eq!(segs("//api///collections/"), ["api", "collections"]);
    }

    #[test]
    fn only_the_dashboards_own_sign_in_calls_are_answered_locally() {
        for d in ["auth-refresh", "auth-with-password"] {
            assert!(is_login_call(&segs(&format!(
                "/api/collections/_superusers/{d}"
            ))));
            assert!(is_login_call(&segs(&format!(
                "/api/collections/pbc_3142635823/{d}"
            ))));
            assert!(!is_login_call(&segs(&format!(
                "/api/collections/users/{d}"
            ))));
        }
        assert!(!is_login_call(&segs(
            "/api/collections/_superusers/auth-with-otp"
        )));
    }

    #[test]
    fn the_fake_token_is_shaped_like_the_dashboards_but_is_not_a_credential() {
        let t = fake_token(2_000_000_000);
        let parts: Vec<_> = t.split('.').collect();
        assert_eq!(parts.len(), 3);
        let claims: Value = serde_json::from_slice(&B64.decode(parts[1]).unwrap()).unwrap();
        assert_eq!(claims["exp"], 2_000_000_000);
        assert_eq!(claims["refreshable"], false);
        assert_eq!(claims["type"], "auth");
        assert_ne!(
            fake_token(1),
            fake_token(1),
            "the signature is fresh random bytes"
        );
    }

    fn ticket(host: &str, ttl: Duration) -> Ticket {
        Ticket {
            app: "notes".into(),
            host_session: host.into(),
            key_id: "k".into(),
            login: Login::Automatic,
            expires: Instant::now() + ttl,
        }
    }

    fn session(host: &str, ttl: Duration) -> Session {
        Session {
            id: format!("c_{host}"),
            app: "notes".into(),
            host_session: host.into(),
            key_id: "k".into(),
            expires: Instant::now() + ttl,
            credentials: Credentials::Native,
            closed: watch::channel(false).0,
        }
    }

    #[test]
    fn a_ticket_works_once_and_only_while_it_lives() {
        let c = Console::default();
        let t = c.issue(ticket("h1", Duration::from_secs(30))).unwrap();
        assert!(c.redeem(&t).is_some());
        assert!(c.redeem(&t).is_none(), "single use");
        let late = c.issue(ticket("h1", Duration::ZERO)).unwrap();
        assert!(c.redeem(&late).is_none(), "expired");
        assert!(c.redeem("nonsense").is_none());
    }

    #[test]
    fn a_new_console_closes_the_older_one_of_the_same_sign_in() {
        let c = Console::default();
        let (first, _) = c
            .insert("a", session("h1", Duration::from_secs(60)))
            .unwrap();
        let mut watch = first.closed.subscribe();
        let (_, replaced) = c
            .insert("b", session("h1", Duration::from_secs(60)))
            .unwrap();
        assert_eq!(replaced.len(), 1);
        let _ = replaced[0].closed.send(true);
        assert!(*watch.borrow_and_update());
        assert!(c.lookup("a").is_none());
        assert!(c.lookup("b").is_some());
        // Another sign-in is untouched.
        let (_, replaced) = c
            .insert("c", session("h2", Duration::from_secs(60)))
            .unwrap();
        assert!(replaced.is_empty());
        assert!(c.lookup("b").is_some());
    }

    #[test]
    fn closing_a_host_session_closes_its_consoles_and_pending_tickets() {
        let c = Console::default();
        let (s, _) = c
            .insert("a", session("h1", Duration::from_secs(60)))
            .unwrap();
        let rx = s.closed.subscribe();
        let t = c.issue(ticket("h1", Duration::from_secs(30))).unwrap();
        let other = c.issue(ticket("h2", Duration::from_secs(30))).unwrap();
        assert_eq!(c.close_host_session("h1").len(), 1);
        assert!(*rx.borrow());
        assert!(c.lookup("a").is_none());
        assert!(c.redeem(&t).is_none());
        assert!(c.redeem(&other).is_some());
        assert_eq!(c.counts(), (0, 0));
    }

    #[test]
    fn a_session_past_its_lifetime_is_not_found() {
        let c = Console::default();
        c.insert("a", session("h1", Duration::ZERO)).unwrap();
        assert!(c.lookup("a").is_none());
    }
}
