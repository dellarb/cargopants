//! Listeners and host dispatch (D19, I1): the management router answers only on the
//! management hostname; every other host goes to the proxy and never sees a management path.
//! D148: both listeners speak HTTP/1 only, and so does the forward hop to a worker.
use crate::{error::ApiError, platform::Platform, proxy};
use axum::{
    Router,
    body::Body,
    extract::{ConnectInfo, Request, State},
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
    serve::{ListenerExt, TapIo},
};
use hyper::server::conn::http1;
use std::{convert::Infallible, net::SocketAddr, sync::Arc};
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

/// D148: the HTTP/1-only server for one listener, the counterpart of `axum::serve`.
///
/// Every accepted connection is handed to hyper's HTTP/1 connection builder: an HTTP/2
/// preface from a client or an h2c upgrade request is refused by the HTTP/1 parser (`400`)
/// and never reaches the router. HTTP/2 is not compiled into the gateway's server or client
/// (D148), so no worker is reached over it either. The peer address is inserted as
/// `ConnectInfo` exactly as axum's server does for `into_make_service_with_connect_info`.
pub fn serve_http1<L, M>(mut listener: L, make_service: M) -> ServeHttp1<L, M>
where
    L: axum::serve::Listener,
    L::Addr: Into<SocketAddr>,
{
    // Bind the listener once so the address is known before the first connection.
    let _ = &mut listener;
    ServeHttp1 {
        listener,
        make_service,
    }
}

/// The handle returned by [`serve_http1`]; await it to serve, or add a shutdown signal.
pub struct ServeHttp1<L, M> {
    listener: L,
    make_service: M,
}

impl<L, M> ServeHttp1<L, M>
where
    L: axum::serve::Listener,
    L::Addr: Into<SocketAddr> + Send + 'static,
    L::Io: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    M: tower::Service<Request, Response = Response, Error = Infallible> + Clone + Send + 'static,
    M::Future: Send + 'static,
{
    /// Stops accepting on `shutdown`; connections already open finish their exchange.
    pub async fn with_graceful_shutdown<F>(self, shutdown: F) -> std::io::Result<()>
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        serve_http1_inner(self.listener, self.make_service, shutdown).await
    }
}

impl<L, M> std::future::IntoFuture for ServeHttp1<L, M>
where
    L: axum::serve::Listener + Send + 'static,
    L::Addr: Into<SocketAddr> + Send + 'static,
    L::Io: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    M: tower::Service<Request, Response = Response, Error = Infallible> + Clone + Send + 'static,
    M::Future: Send + 'static,
{
    type Output = std::io::Result<()>;
    type IntoFuture = std::pin::Pin<Box<dyn std::future::Future<Output = Self::Output> + Send>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(serve_http1_inner(
            self.listener,
            self.make_service,
            std::future::pending(),
        ))
    }
}

async fn serve_http1_inner<L, M, F>(
    mut listener: L,
    make_service: M,
    shutdown: F,
) -> std::io::Result<()>
where
    L: axum::serve::Listener,
    L::Addr: Into<SocketAddr> + Send + 'static,
    L::Io: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    M: tower::Service<Request, Response = Response, Error = Infallible> + Clone + Send + 'static,
    M::Future: Send + 'static,
    F: std::future::Future<Output = ()> + Send + 'static,
{
    tokio::pin!(shutdown);
    loop {
        let (io, addr) = tokio::select! {
            () = &mut shutdown => return Ok(()),
            accepted = listener.accept() => accepted,
        };
        let addr: SocketAddr = addr.into();
        let make = make_service.clone();
        tokio::spawn(async move {
            let service = hyper::service::service_fn(move |req: Request<hyper::body::Incoming>| {
                let svc = make.clone();
                let mut req = req.map(Body::new);
                // D28: the extension axum's own server inserts for `ConnectInfo`.
                req.extensions_mut().insert(ConnectInfo::<SocketAddr>(addr));
                async move { svc.oneshot(req).await }
            });
            if let Err(e) = http1::Builder::new()
                .serve_connection(hyper_util::rt::TokioIo::new(io), service)
                .with_upgrades()
                .await
            {
                eprintln!("connection error: {e}");
            }
        });
    }
}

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
