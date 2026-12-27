//! D145: HTTP/1.1 upgrade on the ordinary app route. Both HTTP stacks hand
//! over their buffered bytes, including frames sent with the handshake.
use super::*;
use axum::http::Version;
use base64::{Engine, engine::general_purpose::STANDARD};
use hyper::upgrade::OnUpgrade;
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

fn single(headers: &HeaderMap, name: HeaderName) -> Option<&str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

fn upgrade(headers: &HeaderMap) -> bool {
    single(headers, header::UPGRADE).is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
        && headers
            .get_all(header::CONNECTION)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .any(|v| v.trim().eq_ignore_ascii_case("upgrade"))
        && !headers.contains_key(header::TRANSFER_ENCODING)
        && (!headers.contains_key(header::CONTENT_LENGTH)
            || single(headers, header::CONTENT_LENGTH) == Some("0"))
}

pub(crate) fn valid_request(req: &Request<Body>) -> bool {
    if req.method() != Method::GET || req.version() != Version::HTTP_11 || !upgrade(req.headers()) {
        return false;
    }
    // Connection nominations must not remove the key, version or browser origin.
    let h = clean_headers(req.headers(), true);
    single(&h, header::SEC_WEBSOCKET_VERSION) == Some("13")
        && single(&h, header::SEC_WEBSOCKET_KEY)
            .is_some_and(|k| k.len() == 24 && STANDARD.decode(k).is_ok_and(|v| v.len() == 16))
        && (!req.headers().contains_key(header::ORIGIN) || h.contains_key(header::ORIGIN))
}

pub(super) fn set_upgrade(headers: &mut HeaderMap) {
    headers.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
    headers.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
}

fn accept(key: &str) -> String {
    // RFC 6455 section 4.2.2 requires SHA-1 for this public handshake.
    let mut hash = ring::digest::Context::new(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY);
    hash.update(key.as_bytes());
    hash.update(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    STANDARD.encode(hash.finish())
}

pub(super) async fn switch(
    client: Option<OnUpgrade>,
    request: &HeaderMap,
    response: reqwest::Response,
    mut headers: HeaderMap,
    mut lease: crate::lifecycle::Lease,
    streams: &Arc<tokio::sync::Semaphore>,
) -> Response {
    let invalid = || {
        err(
            StatusCode::BAD_GATEWAY,
            "bad_gateway",
            "invalid application upgrade",
        )
    };
    let Some(client) = client else {
        return invalid();
    };
    if !upgrade(response.headers())
        || single(&headers, header::SEC_WEBSOCKET_ACCEPT)
            != single(request, header::SEC_WEBSOCKET_KEY)
                .map(accept)
                .as_deref()
    {
        return invalid();
    }
    if !lease.mark_streaming(streams) {
        return capacity("too many open realtime streams");
    }
    let Ok(Ok(worker)) = timeout(REQUEST_TIMEOUT, response.upgrade()).await else {
        return invalid();
    };
    tokio::spawn(async move {
        let Ok(Ok(client)) = timeout(REQUEST_TIMEOUT, client).await else {
            return;
        };
        let (cr, cw) = tokio::io::split(TokioIo::new(client));
        let (wr, ww) = tokio::io::split(worker);
        // A WebSocket ends with either transport. Waiting for a second EOF
        // would let a half-open client pin the lease after a worker exit.
        tokio::select! {
            _ = lease.worker_gone.changed() => (),
            _ = pump(cr, ww) => (),
            _ = pump(wr, cw) => (),
        }
    });
    headers.remove(header::CONTENT_LENGTH);
    set_upgrade(&mut headers);
    let mut out = Response::new(Body::empty());
    *out.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
    *out.headers_mut() = headers;
    out
}

// Quiet sockets are fine. A blocked write stops reads in that direction
// immediately and ends the connection after the normal slow-reader grace.
async fn pump(
    mut src: impl AsyncRead + Unpin,
    mut dst: impl AsyncWrite + Unpin,
) -> std::io::Result<()> {
    let mut buf = [0; 8192];
    loop {
        let n = src.read(&mut buf).await?;
        if n == 0 {
            return Ok(());
        }
        timeout(BODY_GRACE, dst.write_all(&buf[..n])).await??;
    }
}
