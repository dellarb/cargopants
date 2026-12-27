//! Listeners and host dispatch (D19, I1): the management router answers only on the
//! management hostname; every other host goes to the proxy and never sees a management path.

use crate::{error::ApiError, platform::Platform, proxy};
use axum::{
    Router,
    extract::{ConnectInfo, Request, State},
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
    serve::{ListenerExt, TapIo},
};
use std::{net::SocketAddr, sync::Arc};
use tokio::net::{TcpListener, TcpStream};
use tower::ServiceExt;

#[derive(Clone)]
pub struct Dispatch {
    pub p: Arc<Platform>,
    pub mgmt: Router,
    /// This listener serves the management host.
    pub serves_management: bool,
    /// This listener serves nothing else (separate-port mode).
    pub management_only: bool,
}

pub fn service(d: Dispatch) -> Router {
    Router::new().fallback(dispatch).with_state(d)
}

/// Binds a listener whose connections send small writes at once. A relayed response leaves as
/// separate head and body writes; with Nagle's algorithm the second waits for the client's
/// delayed ACK, about 40 ms on every request of a kept-alive connection.
pub async fn bind(addr: SocketAddr) -> std::io::Result<PromptListener> {
    Ok(TcpListener::bind(addr)
        .await?
        .tap_io(send_promptly as fn(&mut TcpStream)))
}
pub type PromptListener = TapIo<TcpListener, fn(&mut TcpStream)>;

fn send_promptly(io: &mut TcpStream) {
    // A socket that refuses the option still serves correctly, only slower.
    let _ = io.set_nodelay(true);
}

async fn dispatch(State(d): State<Dispatch>, req: Request) -> Response {
    // Request form first: an absolute-form target names a second authority, so it is refused
    // before any `Host` header is read or routed on, whatever the header says (or omits).
    if req.method() == Method::CONNECT
        || req.uri().scheme().is_some()
        || req.uri().authority().is_some()
    {
        return ApiError::bad_request("unsupported request form").into_response();
    }
    let host = match proxy::parse_host(req.headers()) {
        Ok(h) => h,
        Err(e) => return e.into_response(),
    };
    // The TCP peer, from the listener. Tests that drive the router in-process may set it by
    // hand; without it the client address is unknown, which never matches an allow-list.
    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip());
    let is_management = host == d.p.cfg.management_host;
    if req.headers().contains_key(header::UPGRADE)
        && (is_management || d.management_only || !proxy::websocket::valid_request(&req))
    {
        return ApiError::bad_request("unsupported request form").into_response();
    }
    if is_management && d.serves_management {
        return d.mgmt.clone().oneshot(req).await.into_response();
    }
    if d.management_only {
        return ApiError::new(
            StatusCode::MISDIRECTED_REQUEST,
            "misdirected_request",
            "this listener only serves the management hostname",
        )
        .into_response();
    }
    proxy::proxy(d.p.clone(), host, peer, req).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::serve::Listener;

    #[tokio::test]
    async fn accepted_connections_do_not_delay_small_writes() {
        let mut listener = bind("127.0.0.1:0".parse().unwrap()).await.unwrap();
        let _client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (accepted, _) = listener.accept().await;
        assert!(accepted.nodelay().unwrap());
    }
}
