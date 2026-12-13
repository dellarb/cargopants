//! App-hostname traffic: host routing, state-dependent answers, and the streaming
//! reverse proxy to a worker (ported from the PB2 spike). Nothing here knows any
//! management path: on an app host every path goes to PocketBase (D19, I1).

use crate::{error::ApiError, platform::*};
use axum::{
    body::{Body, to_bytes},
    http::{HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::StreamExt;
use std::{sync::Arc, time::Duration};
use tokio::time::timeout;

pub const MAX_REQUEST: usize = 8 * 1024 * 1024;
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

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
fn admin_blocked(
    p: &Platform,
    route: &AppRoute,
    peer: Option<std::net::IpAddr>,
    req: &Request<Body>,
) -> bool {
    use crate::access::{NativeSurface, batch_requires_admin, native_surface};
    match native_surface(req.uri().path()) {
        NativeSurface::Ordinary => return false,
        NativeSurface::Batch
            if req.method() != Method::POST || !batch_requires_admin(req.headers()) =>
        {
            return false;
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
    !route.admin_ui.allows(client)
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
        return err(
            StatusCode::NOT_FOUND,
            "unknown_host",
            "no application is served on this host",
        );
    };
    if admin_blocked(&p, &route, peer, &req) {
        return err(
            StatusCode::FORBIDDEN,
            "admin_ui_blocked",
            "the native dashboard and superuser API are not available for this app from this address",
        );
    }
    if let Some(answer) = state_answer(&route) {
        return answer;
    }
    forward(p, host, route, peer, req, None).await
}

/// State-dependent answers (docs/state-machine.md). None of these wakes a worker.
pub fn state_answer(route: &AppRoute) -> Option<Response> {
    match route.lifecycle.as_str() {
        "undeployed" => {
            return Some(err(
                StatusCode::SERVICE_UNAVAILABLE,
                "app_undeployed",
                "this app has no active release yet",
            ));
        }
        "maintenance" => return Some(maintenance()),
        "deleting" => {
            return Some(err(
                StatusCode::NOT_FOUND,
                "unknown_host",
                "no application is served on this host",
            ));
        }
        _ => {}
    }
    if route.mode == Mode::Disabled {
        return Some(err(
            StatusCode::SERVICE_UNAVAILABLE,
            "app_disabled",
            "this app is disabled",
        ));
    }
    None
}

/// D71: how a console request differs from public traffic. Everything else about reaching
/// the worker (capacity, start, lease, retry, streaming) is shared with `proxy`.
pub struct ConsoleForward {
    /// The server-side upstream credential of an adapter session. `None`: the unmodified
    /// native login, whose own `Authorization` header from the browser passes through.
    pub bearer: Option<zeroize::Zeroizing<String>>,
    /// Flips to `true` when the session is closed; ends any stream still open.
    pub closed: tokio::sync::watch::Receiver<bool>,
    /// A `<script>` element to place in the dashboard's HTML document, if this request is
    /// for it. The response is refused rather than served un-injected when it cannot be.
    pub inject: Option<String>,
}

pub async fn forward(
    p: Arc<Platform>,
    host: String,
    route: Arc<AppRoute>,
    peer: Option<std::net::IpAddr>,
    req: Request<Body>,
    console: Option<ConsoleForward>,
) -> Response {
    let Ok(global) = p.requests.clone().try_acquire_owned() else {
        return err(
            StatusCode::SERVICE_UNAVAILABLE,
            "capacity",
            "the gateway is busy",
        );
    };
    let Ok(local) = route.runtime.requests.clone().try_acquire_owned() else {
        return err(
            StatusCode::SERVICE_UNAVAILABLE,
            "capacity",
            "this app is busy",
        );
    };
    let (parts, body) = req.into_parts();
    // D43: resolved once, from this request's peer and forwarding chain, and stated to the
    // worker on this request only. Nothing else ever sets the header.
    let worker_address =
        crate::access::worker_address_value(resolved_client(&p, peer, &parts.headers));
    let body = match timeout(REQUEST_TIMEOUT, to_bytes(body, MAX_REQUEST)).await {
        Ok(Ok(b)) => b,
        Ok(Err(_)) => {
            return err(
                StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                "request body rejected",
            );
        }
        Err(_) => {
            return err(
                StatusCode::REQUEST_TIMEOUT,
                "request_timeout",
                "request body timeout",
            );
        }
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
            let capacity = e.to_string().contains("cap reached");
            // The request passed the route check just before an operation began: answer
            // like every other request during maintenance.
            if p.route_snapshot()
                .get(&host)
                .is_some_and(|r| r.lifecycle == "maintenance")
            {
                return maintenance();
            }
            return if capacity {
                err(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "capacity",
                    "no worker capacity is available",
                )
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
    let url = format!("http://127.0.0.1:{}{}", route.runtime.port, path);
    let mut headers = clean_headers(&parts.headers, true);
    headers.remove(header::CONTENT_LENGTH);
    if let Some(c) = &console {
        // D71: the console cookie never reaches a worker. An adapter session replaces
        // whatever the browser sent with its own server-held credential; the unmodified
        // native login keeps the browser's `Authorization` (its own account's token).
        headers.remove(header::COOKIE);
        if let Some(token) = &c.bearer {
            headers.remove(header::AUTHORIZATION);
            if let Ok(mut v) = HeaderValue::from_str(&format!("Bearer {}", token.as_str())) {
                v.set_sensitive(true);
                headers.insert(header::AUTHORIZATION, v);
            }
        }
        if c.inject.is_some() {
            // The document is rewritten, so it must arrive whole and unconditional.
            for n in [
                header::IF_NONE_MATCH,
                header::IF_MODIFIED_SINCE,
                header::RANGE,
                header::IF_RANGE,
            ] {
                headers.remove(n);
            }
            headers.insert(
                header::ACCEPT_ENCODING,
                HeaderValue::from_static("identity"),
            );
        }
    }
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
    let method = parts.method;
    let retryable = (method == Method::GET || method == Method::HEAD) && body.is_empty();
    let exec = route.exec_timeout;
    let first = timeout(
        exec,
        p.client
            .request(method.clone(), &url)
            .headers(headers.clone())
            .body(body.clone())
            .send(),
    )
    .await;
    let response = match first {
        Ok(Ok(r)) => r,
        Ok(Err(e)) if retryable && e.is_connect() => {
            // Exactly one retry: bodyless GET/HEAD and a failed connection only. Nothing
            // that might have reached the worker is ever replayed.
            if p.recover_connect(&lease).await.is_err() {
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
                    .body(body)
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
    if console.is_some() {
        // D71: the console origin answers to nobody else's pages, and no worker header
        // can invite another origin in or set a cookie on the console origin.
        let names: Vec<_> = headers
            .keys()
            .filter(|n| n.as_str().starts_with("access-control-") || *n == header::SET_COOKIE)
            .cloned()
            .collect();
        for n in names {
            headers.remove(n);
        }
        headers.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("frame-ancestors 'none'"),
        );
        headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
        headers.insert(
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        );
    }
    if let Some(script) = console.as_ref().and_then(|c| c.inject.as_deref()) {
        let html = headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.to_ascii_lowercase().starts_with("text/html"));
        if status != StatusCode::OK || !html {
            return err(
                StatusCode::BAD_GATEWAY,
                "console_incompatible",
                "the PocketBase dashboard document is not the one the console adapter expects",
            );
        }
        let body = match timeout(exec, response.bytes()).await {
            Ok(Ok(b)) if b.len() <= 2 * 1024 * 1024 => b,
            _ => {
                return err(
                    StatusCode::BAD_GATEWAY,
                    "console_incompatible",
                    "the PocketBase dashboard document could not be read",
                );
            }
        };
        let Some(page) = inject_script(&body, script) else {
            return err(
                StatusCode::BAD_GATEWAY,
                "console_incompatible",
                "the PocketBase dashboard document is not the one the console adapter expects",
            );
        };
        headers.remove(header::CONTENT_LENGTH);
        headers.remove(header::CONTENT_ENCODING);
        headers.remove(header::ETAG);
        headers.remove(header::LAST_MODIFIED);
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        let mut out = Response::new(Body::from(page));
        *out.status_mut() = status;
        *out.headers_mut() = headers;
        return out;
    }
    let sse = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("text/event-stream"));
    if sse {
        lease.mark_streaming();
    }
    let mut source = response.bytes_stream();
    let mut closed = console.map(|c| c.closed);
    let stream = async_stream::stream! {
        // The lease lives until EOF, error or downstream cancellation, including SSE:
        // idle shutdown never depends on response headers alone.
        let _lease = lease;
        let deadline = tokio::time::Instant::now() + exec;
        loop {
            // D71: a closed console session ends its streams, not only its next request.
            let cancelled = async {
                match closed.as_mut() {
                    Some(rx) => { let _ = rx.wait_for(|v| *v).await; }
                    None => std::future::pending::<()>().await,
                }
            };
            let next = tokio::select! {
                _ = cancelled => { yield Err(std::io::Error::other("console session closed")); break; }
                next = async {
                    if sse { Some(source.next().await) } else {
                        tokio::time::timeout_at(deadline, source.next()).await.ok()
                    }
                } => match next {
                    Some(v) => v,
                    None => { yield Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "response deadline")); break; }
                },
            };
            match next {
                Some(Ok(bytes)) => yield Ok(bytes),
                Some(Err(e)) => { yield Err(std::io::Error::other(e)); break; }
                None => break,
            }
        }
    };
    let mut out = Response::new(Body::from_stream(stream));
    *out.status_mut() = status;
    *out.headers_mut() = headers;
    out
}

/// Place `script` right after the opening `<head>` tag, or `None` when there is none to find.
fn inject_script(html: &[u8], script: &str) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(html).ok()?;
    let lower = text.to_ascii_lowercase();
    let start = lower.find("<head")?;
    // `<header>` is not `<head>`.
    let after = lower.as_bytes().get(start + 5)?;
    if !matches!(after, b'>' | b' ' | b'\t' | b'\n' | b'\r') {
        return None;
    }
    let end = start + lower[start..].find('>')? + 1;
    let mut out = String::with_capacity(text.len() + script.len());
    out.push_str(&text[..end]);
    out.push_str(script);
    out.push_str(&text[end..]);
    Some(out.into_bytes())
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

    #[test]
    fn script_goes_after_the_head_tag_or_nowhere() {
        let page =
            br#"<!doctype html><html><head lang="x"><title>t</title></head><body></body></html>"#;
        let out = inject_script(page, "<script src=\"/s\"></script>").unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            r#"<!doctype html><html><head lang="x"><script src="/s"></script><title>t</title></head><body></body></html>"#
        );
        assert!(inject_script(b"<html><header></header></html>", "x").is_none());
        assert!(inject_script(b"no markup", "x").is_none());
        assert!(inject_script(&[0xff, 0xfe], "x").is_none());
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
