//! Listeners and host dispatch (D19, I1): the management router answers only on the
//! management hostname; every other host goes to the proxy and never sees a management path.

use crate::{error::ApiError, platform::Platform, proxy};
use axum::{
    Router,
    extract::{ConnectInfo, Request, State},
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use std::{net::SocketAddr, sync::Arc};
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

async fn dispatch(State(d): State<Dispatch>, req: Request) -> Response {
    // Request form first: an absolute-form target names a second authority, so it is refused
    // before any `Host` header is read or routed on, whatever the header says (or omits).
    if req.method() == Method::CONNECT
        || req.headers().contains_key(header::UPGRADE)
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
    // D71: the console origin is answered here and nowhere else, on the listener that serves
    // the management host. It is never proxied to an app, whatever an app is named.
    if d.p.cfg.console_host.as_deref() == Some(host.as_str()) {
        if d.serves_management {
            return crate::console::handle(d.p.clone(), peer, req).await;
        }
        return ApiError::new(
            StatusCode::MISDIRECTED_REQUEST,
            "misdirected_request",
            "this listener does not serve the console hostname",
        )
        .into_response();
    }
    let is_management = host == d.p.cfg.management_host;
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
