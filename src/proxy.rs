//! App-hostname traffic: host routing, state-dependent answers, and the streaming
//! reverse proxy to a worker (ported from the PB2 spike). Nothing here knows any
//! management path: on an app host every path goes to PocketBase (D19, I1).

pub(crate) mod websocket;

use crate::{error::ApiError, platform::*};
use axum::{
    body::{Body, HttpBody, to_bytes},
    http::{HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::{Stream, StreamExt};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot},
    time::timeout,
};

/// D90: GET and HEAD bodies are held in memory, so they keep this fixed bound whatever the
/// host setting `request_body_max_bytes` says. D121: small, because `HOST_REQUESTS` of them can
/// be held at once and real GET requests have no body.
pub const BUFFERED_MAX: usize = 64 * 1024;
/// D89: a buffered (GET/HEAD) body must arrive within this; a streamed body may pause this
/// long between chunks.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// D91: a streamed body must keep up this rate (bytes per second) on top of a fixed
/// allowance, so a trickle of one byte per idle period cannot hold request slots for ever.
const BODY_MIN_RATE: u64 = 32 * 1024;
const BODY_GRACE: Duration = Duration::from_secs(120);

const BODY_TOO_LARGE: u8 = 1;
const BODY_IDLE: u8 = 2;

/// D89: forward a request body as it arrives instead of holding it in memory. Past `limit`
/// bytes (D90), or after `REQUEST_TIMEOUT` without data, the stream fails and records why in
/// `failure`. `sent` is dropped when the stream ends, which starts the response deadline.
fn bounded_body(
    body: Body,
    limit: usize,
    failure: Arc<AtomicU8>,
    sent: oneshot::Sender<()>,
) -> impl Stream<Item = Result<axum::body::Bytes, std::io::Error>> {
    async_stream::stream! {
        let _sent = sent;
        let mut source = body.into_data_stream();
        let mut seen = 0usize;
        let started = tokio::time::Instant::now();
        loop {
            // D91: the whole body is due by `BODY_GRACE` plus `seen` at `BODY_MIN_RATE`.
            let due = started + BODY_GRACE + Duration::from_secs(seen as u64 / BODY_MIN_RATE);
            let wait = REQUEST_TIMEOUT.min(due.saturating_duration_since(tokio::time::Instant::now()));
            match timeout(wait, source.next()).await {
                Err(_) => {
                    failure.store(BODY_IDLE, Ordering::Release);
                    yield Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "request body idle"));
                    break;
                }
                Ok(None) => break,
                Ok(Some(Err(e))) => { yield Err(std::io::Error::other(e)); break; }
                Ok(Some(Ok(chunk))) => {
                    seen += chunk.len();
                    if seen > limit {
                        failure.store(BODY_TOO_LARGE, Ordering::Release);
                        yield Err(std::io::Error::other("request body too large"));
                        break;
                    }
                    yield Ok(chunk);
                }
            }
        }
    }
}

/// D121: pass a worker's response on through `out`. The worker may pause for at most `idle`
/// between chunks. The client may leave one chunk unread for at most `BODY_GRACE`, and in total
/// may hold the response up by `BODY_GRACE` plus what it has taken at `BODY_MIN_RATE`; time spent
/// waiting for the worker is not counted against it. Realtime streams (`sse`) have none of these
/// bounds. Returns, and so releases the worker, at the end, at a bound, or when the client leaves.
///
/// This is a task of its own, not the body stream itself: the server stops polling a body while
/// the client is not reading, so a stalled client could never be timed out from inside it.
async fn relay<S, E>(mut source: S, out: Relay, idle: Duration, sse: bool)
where
    S: Stream<Item = Result<axum::body::Bytes, E>> + Unpin,
    E: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    let timed_out = |m| std::io::Error::new(std::io::ErrorKind::TimedOut, m);
    let (mut taken, mut blocked) = (0u64, Duration::ZERO);
    loop {
        let next = tokio::select! {
            () = out.closed() => return,
            next = async {
                if sse { Ok(source.next().await) } else { timeout(idle, source.next()).await }
            } => next,
        };
        let chunk = match next {
            Ok(Some(Ok(chunk))) => chunk,
            Ok(None) => return,
            // A failure waits for room like any chunk, so what came before it is delivered.
            Ok(Some(Err(e))) => {
                let _ = timeout(BODY_GRACE, out.send(Err(std::io::Error::other(e)))).await;
                return;
            }
            Err(_) => {
                let _ = timeout(BODY_GRACE, out.send(Err(timed_out("response idle")))).await;
                return;
            }
        };
        let size = chunk.len() as u64;
        if sse {
            if out.send(Ok(chunk)).await.is_err() {
                return;
            }
            continue;
        }
        let credit = BODY_GRACE + Duration::from_secs(taken / BODY_MIN_RATE);
        let waiting = tokio::time::Instant::now();
        // Dropping `out` with the response unfinished would look like its normal end, so the
        // cut is recorded where the body stream reads it once the client drains what it has.
        match timeout(
            BODY_GRACE.min(credit.saturating_sub(blocked)),
            out.send(Ok(chunk)),
        )
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(_)) => return,
            Err(_) => {
                out.cut.store(true, Ordering::Release);
                return;
            }
        }
        blocked += waiting.elapsed();
        taken += size;
    }
}

/// The sending half of a relayed response body, and the mark that it was cut short.
struct Relay {
    tx: mpsc::Sender<Result<axum::body::Bytes, std::io::Error>>,
    cut: Arc<AtomicBool>,
}

impl std::ops::Deref for Relay {
    type Target = mpsc::Sender<Result<axum::body::Bytes, std::io::Error>>;
    fn deref(&self) -> &Self::Target {
        &self.tx
    }
}

fn relayed() -> (
    Relay,
    impl Stream<Item = Result<axum::body::Bytes, std::io::Error>>,
) {
    let (tx, mut rx) = mpsc::channel(1);
    let cut = Arc::new(AtomicBool::new(false));
    let seen = cut.clone();
    let body = async_stream::stream! {
        while let Some(item) = rx.recv().await {
            yield item;
        }
        if seen.load(Ordering::Acquire) {
            yield Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "client too slow"));
        }
    };
    (Relay { tx, cut }, body)
}

fn too_large() -> Response {
    err(
        StatusCode::PAYLOAD_TOO_LARGE,
        "payload_too_large",
        "request body rejected",
    )
}

fn body_timeout() -> Response {
    err(
        StatusCode::REQUEST_TIMEOUT,
        "request_timeout",
        "request body timeout",
    )
}

pub fn err(status: StatusCode, code: &'static str, msg: &'static str) -> Response {
    ApiError::new(status, code, msg).into_response()
}

/// A single, well-formed `Host` header, lowercased, port stripped (D19).
pub fn parse_host(headers: &HeaderMap) -> Result<String, ApiError> {
    let bad = |m: &'static str| ApiError::new(StatusCode::BAD_REQUEST, "bad_host", m);
    let mut hosts = headers.get_all(header::HOST).iter();
    let Some(host) = hosts.next().and_then(|v| v.to_str().ok()) else {
        return Err(bad("a Host header is required"));
    };
    if hosts.next().is_some() {
        return Err(bad("multiple Host headers"));
    }
    let Ok(authority) = host.parse::<axum::http::uri::Authority>() else {
        return Err(bad("invalid Host header"));
    };
    let hostname = authority.host();
    match host.strip_prefix(hostname) {
        Some("") => {}
        Some(suffix) if suffix.starts_with(':') && authority.port_u16().is_some() => {}
        _ => return Err(bad("invalid Host header")),
    }
    Ok(hostname
        .strip_suffix('.')
        .unwrap_or(hostname)
        .to_ascii_lowercase())
}

pub fn clean_headers(headers: &HeaderMap, request: bool) -> HeaderMap {
    let mut output = headers.clone();
    let nominated: Vec<HeaderName> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|n| HeaderName::from_bytes(n.trim().as_bytes()).ok())
        .collect();
    for n in nominated {
        output.remove(n);
    }
    for n in [
        "connection",
        "proxy-connection",
        "keep-alive",
        "transfer-encoding",
        "te",
        "trailer",
        "upgrade",
        "proxy-authenticate",
        "proxy-authorization",
    ] {
        output.remove(n);
    }
    if request {
        // The gateway consumes trusted client addresses for its own policy (I12), and
        // the worker address channel is rebuilt for every request (D43): whatever the
        // caller sent under these names is dropped here and never reaches a worker.
        let names: Vec<_> = output
            .keys()
            .filter(|n| {
                n.as_str() == "forwarded"
                    || n.as_str().starts_with("x-forwarded-")
                    || n.as_str() == "x-real-ip"
                    || n.as_str()
                        .eq_ignore_ascii_case(crate::access::WORKER_ADDRESS_HEADER)
            })
            .cloned()
            .collect();
        for n in names {
            output.remove(n);
        }
    }
    output
}

/// D91: every app hostname sits under one base domain, so a `Domain=` attribute would let one
/// app plant or read cookies for its siblings. The attribute is dropped from what an app sets,
/// which leaves a host-only cookie for the hostname that answered.
pub fn host_only_cookies(headers: &mut HeaderMap) {
    let cookies: Vec<HeaderValue> = headers
        .get_all(header::SET_COOKIE)
        .iter()
        .cloned()
        .collect();
    if cookies.is_empty() {
        return;
    }
    headers.remove(header::SET_COOKIE);
    for value in cookies {
        let kept = match value.to_str() {
            Ok(text) if text.split(';').skip(1).any(is_domain_attribute) => {
                let mut parts = text.split(';');
                let mut out = parts.next().unwrap_or_default().to_string();
                for attr in parts.filter(|a| !is_domain_attribute(a)) {
                    out.push(';');
                    out.push_str(attr);
                }
                HeaderValue::from_str(&out).unwrap_or(value)
            }
            _ => value,
        };
        headers.append(header::SET_COOKIE, kept);
    }
}

fn is_domain_attribute(attr: &str) -> bool {
    let name = attr.split('=').next().unwrap_or_default().trim();
    name.eq_ignore_ascii_case("domain")
}

/// D43: the client address of one app request, as the gateway resolves it (the policy
/// peer plus, only from a trusted peer, the `X-Forwarded-For` chain; D28).
pub fn resolved_client(
    p: &Platform,
    peer: Option<std::net::IpAddr>,
    headers: &HeaderMap,
) -> Option<std::net::IpAddr> {
    let lines: Vec<&str> = headers
        .get_all("x-forwarded-for")
        .iter()
        // A header that is not text can never be a valid chain.
        .map(|v| v.to_str().unwrap_or("?"))
        .collect();
    crate::access::client_ip(peer, &p.cfg.trusted_proxies, &lines)
}

/// `503` + `Retry-After: 5` while an operation holds the app (state machine).
/// D79: a disabled app answers 503 `app_disabled` and nothing else: no worker is woken. A
/// browser (`Accept` names `text/html`) gets a plain page; every other client gets the usual
/// JSON error.
fn disabled_response(headers: &HeaderMap) -> Response {
    visitor_page(
        headers,
        StatusCode::SERVICE_UNAVAILABLE,
        "app_disabled",
        "this app is disabled",
        "Application disabled",
        "This application is disabled and cannot be reached. \
         Enable it through the API or the dashboard to access it again.",
    )
}

/// D139: an answer the platform gives in place of an app. A browser (`Accept` names
/// `text/html`) gets a small page and every other client the usual JSON error. The page names
/// neither the product nor the management host: visitors of an app are not its operator.
fn visitor_page(
    headers: &HeaderMap,
    status: StatusCode,
    code: &'static str,
    msg: &'static str,
    title: &'static str,
    text: &'static str,
) -> Response {
    let wants_html = headers
        .get_all(header::ACCEPT)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|v| v.to_ascii_lowercase().contains("text/html"));
    if !wants_html {
        return err(status, code, msg);
    }
    let page = include_str!("visitor.html")
        .replace("{{title}}", title)
        .replace("{{text}}", text);
    let mut r = Response::new(Body::from(page));
    *r.status_mut() = status;
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

/// D121: every capacity refusal says when to try again.
fn capacity(msg: &'static str) -> Response {
    let mut r = err(StatusCode::SERVICE_UNAVAILABLE, "capacity", msg);
    r.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
    r
}

fn maintenance() -> Response {
    let mut r = err(
        StatusCode::SERVICE_UNAVAILABLE,
        "app_unavailable",
        "this app is in maintenance",
    );
    r.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
    r
}

/// D29: the native dashboard and superuser API are blocked unless the app's policy allows
/// the client address (D28). Evaluated before any worker is woken.
fn admin_gate(
    p: &Platform,
    route: &AppRoute,
    peer: Option<std::net::IpAddr>,
    req: &Request<Body>,
) -> Gate {
    use crate::access::{NativeSurface, batch_requires_admin, native_surface};
    match native_surface(req.uri().path()) {
        NativeSurface::Ordinary => return Gate::Open,
        NativeSurface::Batch
            if req.method() != Method::POST || !batch_requires_admin(req.headers()) =>
        {
            return Gate::Open;
        }
        NativeSurface::Admin | NativeSurface::Batch => {}
    }
    let lines: Vec<&str> = req
        .headers()
        .get_all("x-forwarded-for")
        .iter()
        // A header that is not text can never be a valid chain.
        .map(|v| v.to_str().unwrap_or("?"))
        .collect();
    let client = crate::access::client_ip(peer, &p.cfg.trusted_proxies, &lines);
    if route.admin_ui.allows(client) {
        return Gate::Open;
    }
    // D76: a live host grant is the other way in. It is looked up only for a request that
    // carries the cookie.
    match crate::sessions::grant_from_cookies(req.headers(), p.cfg.cookie_secure) {
        Some(token) => Gate::Grant(crate::sessions::hash(&token)),
        None => Gate::Blocked,
    }
}

enum Gate {
    Open,
    Blocked,
    /// Blocked unless this grant-cookie hash is live for the app.
    Grant(String),
}

/// D76: any failure to decide leaves the request blocked.
async fn admin_blocked(p: &Platform, route: &AppRoute, gate: Gate) -> bool {
    match gate {
        Gate::Open => false,
        Gate::Blocked => true,
        Gate::Grant(hash) => {
            let app = route.id.clone();
            !matches!(
                p.db.run(move |c| crate::db::admin_grant_valid(c, &hash, &app))
                    .await,
                Ok(true)
            )
        }
    }
}

/// D76: `GET /_/grant/<code>` on an app hostname redeems a host's one-time code: it sets the
/// grant cookie and redirects to the native admin. Anything that does not redeem (wrong
/// method, malformed or spent code, another app, a dead session) is not answered here: the
/// request falls through to the ordinary policy, so a stranger learns nothing from it.
async fn redeem_grant(p: &Platform, route: &AppRoute, code: Option<String>) -> Option<Response> {
    use crate::sessions::GRANT_LIFETIME_SECONDS;
    let code = code?;
    let code = code.as_str();
    let token = crate::sessions::new_token();
    let (code_hash, cookie_hash) = (crate::sessions::hash(code), crate::sessions::hash(&token));
    let app = route.id.clone();
    let expires =
        p.db.run(move |c| {
            crate::db::consume_admin_grant(
                c,
                &code_hash,
                &app,
                &cookie_hash,
                time::Duration::seconds(GRANT_LIFETIME_SECONDS),
            )
        })
        .await
        .ok()??;
    let remaining = crate::db::parse_time(&expires)
        .map_or(0, |t| (t - crate::db::now()).whole_seconds())
        .clamp(0, GRANT_LIFETIME_SECONDS);
    eprintln!("app {}: native admin grant redeemed", route.id);
    let mut r = Response::new(Body::empty());
    *r.status_mut() = StatusCode::SEE_OTHER;
    let h = r.headers_mut();
    // D105: an eligible app (stored named superuser, tested PocketBase version) lands on the
    // bootstrap path with one single-use ticket for this app and this cookie; any other app
    // gets the stock admin exactly as before.
    let target = if crate::admin_handoff::eligible(p, &route.id).await {
        p.handoff.issue(&crate::sessions::hash(&token), &route.id);
        crate::naming::ADMIN_HANDOFF_PATH
    } else {
        "/_/"
    };
    h.insert(header::LOCATION, HeaderValue::from_static(target));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    if let Ok(v) = HeaderValue::from_str(&crate::sessions::grant_set_cookie(
        &token,
        p.cfg.cookie_secure,
        remaining,
    )) {
        h.insert(header::SET_COOKIE, v);
    }
    Some(r)
}

/// D88: the answer for a host no app serves: a fixed `302` when the host setting for its
/// kind (under the app base, or anything else) names a URL, otherwise the generic 404.
fn unknown_host(p: &Platform, host: &str, headers: &HeaderMap) -> Response {
    let policy = p.unknown_hosts.read().expect("unknown hosts").clone();
    if let Some(url) = policy.redirect_for(host)
        && let Ok(location) = HeaderValue::from_str(url)
    {
        let mut r = Response::new(Body::empty());
        *r.status_mut() = StatusCode::FOUND;
        r.headers_mut().insert(header::LOCATION, location);
        r.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        return r;
    }
    visitor_page(
        headers,
        StatusCode::NOT_FOUND,
        "unknown_host",
        "no application is served on this host",
        "No pocket by that name",
        "Nothing is served at this address. Check the spelling, or ask whoever sent you here.",
    )
}

pub async fn proxy(
    p: Arc<Platform>,
    host: String,
    peer: Option<std::net::IpAddr>,
    req: Request<Body>,
) -> Response {
    if p.stopping.load(std::sync::atomic::Ordering::Acquire) {
        return err(
            StatusCode::SERVICE_UNAVAILABLE,
            "app_unavailable",
            "the platform is stopping",
        );
    }
    let Some(route) = p.route_snapshot().get(&host).cloned() else {
        return unknown_host(&p, &host, req.headers());
    };
    forward(p, route, host, peer, req).await
}

pub(crate) async fn forward(
    p: Arc<Platform>,
    route: Arc<AppRoute>,
    host: String,
    peer: Option<std::net::IpAddr>,
    req: Request<Body>,
) -> Response {
    let code = (req.method() == Method::GET)
        .then(|| {
            req.uri()
                .path()
                .strip_prefix(crate::sessions::GRANT_PATH_PREFIX)
        })
        .flatten()
        .filter(|c| crate::sessions::plausible_token(c))
        .map(str::to_string);
    if let Some(redirect) = redeem_grant(&p, &route, code).await {
        return redirect;
    }
    let gate = admin_gate(&p, &route, peer, &req);
    if admin_blocked(&p, &route, gate).await {
        return err(StatusCode::FORBIDDEN, "forbidden", "forbidden");
    }
    // State-dependent answers (docs/internals/state-machine.md). None of these wakes a worker.
    match route.lifecycle.as_str() {
        "undeployed" => {
            return visitor_page(
                req.headers(),
                StatusCode::SERVICE_UNAVAILABLE,
                "app_undeployed",
                "this app has no active release yet",
                "Nothing in this pocket yet",
                "This app has been set up, but nobody has put anything in it. Check back soon.",
            );
        }
        "maintenance" => return maintenance(),
        "deleting" => return unknown_host(&p, &host, req.headers()),
        _ => {}
    }
    if route.mode == Mode::Disabled {
        return disabled_response(req.headers());
    }
    let (global, local) = match request_slots(&route.runtime.requests, &p.requests).await {
        Ok(slots) => slots,
        Err(full) => return capacity(full),
    };
    let mut req = req;
    let upgrade = req
        .headers()
        .contains_key(header::UPGRADE)
        .then(|| hyper::upgrade::on(&mut req));
    let (parts, body) = req.into_parts();
    // D43: resolved once, from this request's peer and forwarding chain, and stated to the
    // worker on this request only. Nothing else ever sets the header.
    let worker_address =
        crate::access::worker_address_value(resolved_client(&p, peer, &parts.headers));
    // D89: a declared oversize body is refused before a worker is woken. GET and HEAD bodies
    // are read first (only they may be retried); every other body streams to the worker.
    let limit = usize::try_from(p.request_body_max.load(Ordering::Acquire)).unwrap_or(usize::MAX);
    if parts
        .headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .is_some_and(|n| n > limit as u64)
    {
        return too_large();
    }
    let reads_only = matches!(parts.method, Method::GET | Method::HEAD);
    let (buffered, streamed) = if reads_only {
        match timeout(REQUEST_TIMEOUT, to_bytes(body, BUFFERED_MAX)).await {
            Ok(Ok(b)) => (b, None),
            Ok(Err(_)) => return too_large(),
            Err(_) => return body_timeout(),
        }
    } else if body.is_end_stream() {
        // A bodyless POST/PUT/PATCH/DELETE (the stock dashboard's `auth-refresh`) is forwarded
        // as a known-empty body: wrapping it as a stream makes the client re-frame it as an
        // empty chunked body, which PocketBase refuses with 400. It is still never retried.
        (axum::body::Bytes::new(), None)
    } else {
        (axum::body::Bytes::new(), Some(body))
    };
    let upstream = route.runtime.upstream.read().await;
    // Detached startup survives client cancellation; the per-app lock deduplicates starts.
    let mut lease = match tokio::spawn(p.clone().acquire(route.clone(), global, local)).await {
        Ok(Ok(l)) => l,
        Ok(Err(e)) => {
            if let Some(c) = e.downcast_ref::<crate::lifecycle::CooldownError>() {
                let mut r = err(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "app_unavailable",
                    "the application is cooling down after failed starts",
                );
                r.headers_mut().insert(
                    header::RETRY_AFTER,
                    HeaderValue::from_str(&(c.0.as_secs() + 1).to_string())
                        .expect("number is a header value"),
                );
                return r;
            }
            let full = e.to_string().contains("cap reached");
            // The request passed the route check just before an operation began, or an
            // activation began and *completed* while the request was in acquire: it
            // replaced the route (a new active_version) before this arm re-read the
            // snapshot, so the maintenance check below no longer matches. Both are
            // the request being refused by a maintenance window (D30): answer like
            // every other request during maintenance, never an un-retryable start
            // failure, so a retry honours the one documented 503 shape.
            if p.route_snapshot().get(&host).is_some_and(|r| {
                r.lifecycle == "maintenance" || r.active_version != route.active_version
            }) {
                return maintenance();
            }
            return if full {
                capacity("no worker capacity is available")
            } else {
                err(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "app_unavailable",
                    "the application could not be started",
                )
            };
        }
        Err(_) => {
            return err(
                StatusCode::SERVICE_UNAVAILABLE,
                "app_unavailable",
                "the application could not be started",
            );
        }
    };
    let path = parts
        .uri
        .path_and_query()
        .map(|p| p.as_str())
        .unwrap_or("/");
    // D105: the grant-gated bootstrap page that primes the stock
    // dashboard with the named superuser's ordinary session. The worker is awake here (the
    // lease above started it). Any failure falls back to the ordinary `/_/` sign-in.
    if parts.method == Method::GET && path == crate::naming::ADMIN_HANDOFF_PATH {
        let hash = crate::sessions::grant_from_cookies(&parts.headers, p.cfg.cookie_secure)
            .map(|t| crate::sessions::hash(&t));
        if let Some(hash) = hash
            && let Some(page) =
                crate::admin_handoff::start(&p, &route.id, route.runtime.port, &hash).await
        {
            return page;
        }
        return crate::admin_handoff::fallback_redirect();
    }
    let url = format!("http://127.0.0.1:{}{}", route.runtime.port, path);
    let mut headers = clean_headers(&parts.headers, true);
    // D76: the grant is the gateway's; the app never sees it.
    crate::sessions::strip_grant_cookies(&mut headers);
    headers.remove(header::CONTENT_LENGTH);
    headers.insert(
        header::HOST,
        HeaderValue::from_str(&host).expect("validated hostname"),
    );
    if let Some(address) = &worker_address
        && let Ok(value) = HeaderValue::from_str(address)
    {
        // `from_static` demands a lowercase name; the constant is the canonical spelling.
        headers.insert(
            HeaderName::from_static(crate::access::WORKER_ADDRESS_HEADER_LOWER),
            value,
        );
    }
    if upgrade.is_some() {
        websocket::set_upgrade(&mut headers);
    }
    let method = parts.method;
    let retryable = reads_only && buffered.is_empty();
    let exec = route.exec_timeout;
    let failure = Arc::new(AtomicU8::new(0));
    // D30/D89: the response deadline starts once the whole body has been sent.
    let (first_body, sent) = match streamed {
        Some(b) => {
            let (tx, rx) = oneshot::channel();
            (
                reqwest::Body::wrap_stream(bounded_body(b, limit, failure.clone(), tx)),
                Some(rx),
            )
        }
        None => (reqwest::Body::from(buffered.clone()), None),
    };
    let first = tokio::select! {
        r = p.client
            .request(method.clone(), &url)
            .headers(headers.clone())
            .body(first_body)
            .send() => Ok(r),
        () = async {
            if let Some(rx) = sent {
                let _ = rx.await;
            }
            tokio::time::sleep(exec).await;
        } => Err(()),
    };
    let response = match first {
        Ok(Ok(r)) => r,
        Ok(Err(e)) if retryable && e.is_connect() => {
            // Exactly one retry: bodyless GET/HEAD and a failed connection only. Nothing
            // that might have reached the worker is ever replayed.
            if p.recover_connect(&mut lease).await.is_err() {
                return err(
                    StatusCode::BAD_GATEWAY,
                    "bad_gateway",
                    "application disconnected",
                );
            }
            match timeout(
                exec,
                p.client
                    .request(method, &url)
                    .headers(headers)
                    .body(buffered)
                    .send(),
            )
            .await
            {
                Ok(Ok(r)) => r,
                Ok(Err(_)) => {
                    return err(
                        StatusCode::BAD_GATEWAY,
                        "bad_gateway",
                        "application disconnected",
                    );
                }
                Err(_) => {
                    return err(
                        StatusCode::GATEWAY_TIMEOUT,
                        "gateway_timeout",
                        "application response timeout",
                    );
                }
            }
        }
        Ok(Err(_)) if failure.load(Ordering::Acquire) == BODY_TOO_LARGE => return too_large(),
        Ok(Err(_)) if failure.load(Ordering::Acquire) == BODY_IDLE => return body_timeout(),
        Ok(Err(e)) => {
            eprintln!(
                "app {}: upstream disconnected: connect={} timeout={}",
                route.id,
                e.is_connect(),
                e.is_timeout()
            );
            return err(
                StatusCode::BAD_GATEWAY,
                "bad_gateway",
                "application disconnected",
            );
        }
        Err(_) => {
            return err(
                StatusCode::GATEWAY_TIMEOUT,
                "gateway_timeout",
                "application response timeout",
            );
        }
    };
    drop(upstream);
    let status = response.status();
    let mut headers = clean_headers(response.headers(), false);
    host_only_cookies(&mut headers);
    if status == StatusCode::SWITCHING_PROTOCOLS {
        return websocket::switch(
            upgrade,
            &parts.headers,
            response,
            headers,
            lease,
            &p.streams,
        )
        .await;
    }
    let sse = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("text/event-stream"));
    if sse && !lease.mark_streaming(&p.streams) {
        return capacity("too many open realtime streams");
    }
    let (tx, stream) = relayed();
    tokio::spawn(async move {
        // The lease lives until EOF, error or downstream cancellation, including SSE:
        // idle shutdown never depends on response headers alone.
        let _lease = lease;
        relay(response.bytes_stream(), tx, exec, sse).await;
    });
    let mut out = Response::new(Body::from_stream(stream));
    *out.status_mut() = status;
    *out.headers_mut() = headers;
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut m = HeaderMap::new();
        for (k, v) in pairs {
            m.append(
                HeaderName::from_bytes(k.as_bytes()).unwrap(),
                HeaderValue::from_str(v).unwrap(),
            );
        }
        m
    }

    const LIMIT: usize = 8 * 1024 * 1024;

    async fn drain(body: Body, limit: usize) -> (usize, Option<std::io::Error>, u8, bool) {
        let failure = Arc::new(AtomicU8::new(0));
        let (tx, rx) = oneshot::channel();
        let mut s = std::pin::pin!(bounded_body(body, limit, failure.clone(), tx));
        let (mut bytes, mut error) = (0, None);
        while let Some(item) = s.next().await {
            match item {
                Ok(b) => bytes += b.len(),
                Err(e) => error = Some(e),
            }
        }
        (
            bytes,
            error,
            failure.load(Ordering::Acquire),
            rx.await.is_err(),
        )
    }

    fn chunks(n: usize, size: usize) -> Body {
        Body::from_stream(futures_util::stream::iter(
            (0..n).map(move |_| Ok::<_, std::io::Error>(vec![b'x'; size])),
        ))
    }

    #[tokio::test]
    async fn streamed_bodies_pass_through_and_stop_past_the_bound() {
        // D89: within the bound every byte passes and the end releases the response deadline.
        let (bytes, error, failure, ended) = drain(chunks(8, 1024 * 1024), LIMIT).await;
        assert_eq!(
            (bytes, error.is_none(), failure, ended),
            (LIMIT, true, 0, true)
        );
        // One byte over: the stream fails and says why.
        let over = Body::from_stream(futures_util::stream::iter([
            Ok::<_, std::io::Error>(vec![b'x'; LIMIT]),
            Ok(vec![b'x']),
        ]));
        let (bytes, error, failure, _) = drain(over, LIMIT).await;
        assert_eq!((bytes, failure), (LIMIT, BODY_TOO_LARGE));
        assert!(error.is_some());
        // D90: a lower configured limit is the one enforced.
        let (bytes, _, failure, _) = drain(chunks(2, 1024 * 1024), 1024 * 1024).await;
        assert_eq!((bytes, failure), (1024 * 1024, BODY_TOO_LARGE));
    }

    #[tokio::test(start_paused = true)]
    async fn a_stalled_body_times_out() {
        let stalled = Body::from_stream(futures_util::stream::pending::<
            Result<Vec<u8>, std::io::Error>,
        >());
        let (bytes, error, failure, ended) = drain(stalled, LIMIT).await;
        assert_eq!((bytes, failure, ended), (0, BODY_IDLE, true));
        assert_eq!(error.unwrap().kind(), std::io::ErrorKind::TimedOut);
    }

    #[test]
    fn an_app_cannot_set_a_cookie_for_its_siblings() {
        let mut m = h(&[
            (
                "set-cookie",
                "a=1; Domain=apps.example.test; Path=/; Secure",
            ),
            (
                "set-cookie",
                "b=2; path=/; DOMAIN = .example.test; HttpOnly",
            ),
            ("set-cookie", "c=3; Path=/; SameSite=Lax"),
            ("set-cookie", "domain=keep; Path=/"),
        ]);
        host_only_cookies(&mut m);
        let got: Vec<_> = m
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|v| v.to_str().unwrap().to_string())
            .collect();
        assert_eq!(
            got,
            [
                "a=1; Path=/; Secure",
                "b=2; path=/; HttpOnly",
                "c=3; Path=/; SameSite=Lax",
                "domain=keep; Path=/"
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_trickled_body_cannot_hold_its_slot_forever() {
        // One byte every 29 s never trips the 30 s idle timer, yet must still end.
        let trickle = Body::from_stream(futures_util::stream::unfold((), |()| async {
            tokio::time::sleep(Duration::from_secs(29)).await;
            Some((Ok::<_, std::io::Error>(vec![b'x']), ()))
        }));
        let ended = tokio::time::timeout(Duration::from_secs(3600), drain(trickle, LIMIT)).await;
        let (bytes, error, failure, _) = ended.expect("a trickled body ends within an hour");
        assert!(bytes < 16 && error.is_some() && failure == BODY_IDLE);
    }

    type Chunk = Result<axum::body::Bytes, std::io::Error>;

    /// A worker that sends `n` chunks of `size` bytes, one every `every`.
    fn worker(n: usize, size: usize, every: Duration) -> impl Stream<Item = Chunk> + Unpin {
        Box::pin(futures_util::stream::unfold(0, move |i| async move {
            tokio::time::sleep(every).await;
            (i < n).then(|| (Ok(vec![b'x'; size].into()), i + 1))
        }))
    }

    /// Relay `source` to a client that takes one chunk every `pace`.
    async fn relayed_to(
        source: impl Stream<Item = Chunk> + Unpin + Send + 'static,
        sse: bool,
        pace: Duration,
    ) -> (usize, Option<std::io::Error>) {
        let (tx, body) = relayed();
        tokio::spawn(relay(source, tx, Duration::from_secs(30), sse));
        let mut body = std::pin::pin!(body);
        let (mut bytes, mut error) = (0, None);
        while let Some(item) = body.next().await {
            match item {
                Ok(b) => bytes += b.len(),
                Err(e) => error = Some(e),
            }
            tokio::time::sleep(pace).await;
        }
        (bytes, error)
    }

    #[tokio::test(start_paused = true)]
    async fn a_download_may_outlast_the_response_limit_but_not_go_quiet() {
        // D121: ten minutes of steady data, far past the 30 s limit, arrives whole.
        let slow = worker(60, 1000, Duration::from_secs(10));
        let (bytes, error) = relayed_to(slow, false, Duration::ZERO).await;
        assert_eq!((bytes, error.is_none()), (60_000, true));
        // A worker that goes quiet for longer than the limit is cut off, visibly.
        let quiet = worker(2, 1000, Duration::from_secs(31));
        let (bytes, error) = relayed_to(quiet, false, Duration::ZERO).await;
        assert_eq!(bytes, 0);
        assert_eq!(error.unwrap().kind(), std::io::ErrorKind::TimedOut);
        // A realtime stream may be quiet for as long as it likes.
        let quiet = worker(3, 10, Duration::from_secs(3600));
        let (bytes, error) = relayed_to(quiet, true, Duration::ZERO).await;
        assert_eq!((bytes, error.is_none()), (30, true));
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_that_stalls_or_trickles_is_cut_off() {
        // Stalled: the client never reads. The relay, and with it the worker's lease, ends.
        let (tx, body) = relayed();
        let started = tokio::time::Instant::now();
        relay(
            worker(9, 1000, Duration::ZERO),
            tx,
            Duration::from_secs(30),
            false,
        )
        .await;
        assert_eq!(started.elapsed(), BODY_GRACE);
        // What it had been sent is still there, then an error rather than a clean end.
        let items: Vec<_> = body.collect().await;
        assert!(items.len() == 2 && items[0].is_ok() && items[1].is_err());
        // Trickling: each read is prompt enough on its own, the total is not.
        let (bytes, error) = relayed_to(
            worker(1000, 1000, Duration::ZERO),
            false,
            Duration::from_secs(20),
        )
        .await;
        assert!(bytes < 20_000 && error.is_some(), "{bytes}");
        // A slow but steady client above the floor gets everything.
        let steady = worker(100, 1024 * 1024, Duration::ZERO);
        let (bytes, error) = relayed_to(steady, false, Duration::from_secs(20)).await;
        assert_eq!((bytes, error.is_none()), (100 * 1024 * 1024, true));
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_that_leaves_releases_the_worker_at_once() {
        let (tx, body) = relayed();
        let quiet = worker(1, 1, Duration::from_secs(3600));
        let task = tokio::spawn(relay(quiet, tx, Duration::from_secs(7200), true));
        tokio::time::sleep(Duration::from_secs(1)).await;
        drop(body);
        let started = tokio::time::Instant::now();
        task.await.unwrap();
        assert_eq!(started.elapsed(), Duration::ZERO);
    }

    #[test]
    fn host_parsing() {
        assert_eq!(
            parse_host(&h(&[("host", "Notes.Example.Test:8080")])).unwrap(),
            "notes.example.test"
        );
        assert_eq!(parse_host(&h(&[("host", "a.test")])).unwrap(), "a.test");
        assert_eq!(
            parse_host(&h(&[("host", "A.Test.:8080")])).unwrap(),
            "a.test"
        );
        for bad in [
            h(&[]),
            h(&[("host", "a.test"), ("host", "b.test")]),
            h(&[("host", "a b")]),
            h(&[("host", "")]),
        ] {
            let e = parse_host(&bad).unwrap_err();
            assert_eq!((e.status, e.code), (StatusCode::BAD_REQUEST, "bad_host"));
        }
    }

    #[test]
    fn hop_by_hop_and_forwarding_headers_are_stripped_from_requests() {
        let m = h(&[
            ("connection", "keep-alive, x-secret-hop"),
            ("x-secret-hop", "1"),
            ("keep-alive", "1"),
            ("transfer-encoding", "chunked"),
            ("upgrade", "websocket"),
            ("proxy-authorization", "x"),
            ("x-forwarded-for", "1.2.3.4"),
            ("x-forwarded-host", "evil"),
            ("forwarded", "for=1.2.3.4"),
            ("x-real-ip", "1.2.3.4"),
            ("remote-address", "1.2.3.4"),
            ("Remote-Address", "::1"),
            ("REMOTE-ADDRESS", "::2"),
            ("authorization", "Bearer keep"),
            ("cookie", "a=b"),
        ]);
        let out = clean_headers(&m, true);
        // D43: two spellings of the worker-address header fold into one dropped name.
        let mut kept: Vec<_> = out.keys().map(|k| k.as_str()).collect();
        kept.sort();
        assert_eq!(kept, ["authorization", "cookie"]);
        // Responses keep application headers but lose hop-by-hop ones.
        let r = clean_headers(
            &h(&[
                ("connection", "close"),
                ("x-forwarded-for", "9"),
                ("set-cookie", "a=b"),
            ]),
            false,
        );
        let mut kept: Vec<_> = r.keys().map(|k| k.as_str()).collect();
        kept.sort();
        assert_eq!(kept, ["set-cookie", "x-forwarded-for"]);
    }
}
