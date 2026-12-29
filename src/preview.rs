//! A Quick Tunnel owns only a temporary, app-bound entrance to the gateway.
use crate::{
    access::{self, NativeSurface},
    error::ApiError,
    hostlog::{self, HostLog},
    logs::Level,
    platform::{AppRuntime, Mode, Platform},
    proxy, server,
};
use axum::{
    Json, Router,
    extract::{Path, Request, State},
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::{
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
    sync::{oneshot, watch},
    task::JoinHandle,
    time::timeout,
};

pub(crate) struct Preview {
    url: watch::Receiver<Option<String>>,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
    /// D156: set once the tunnel was published (the app was public). The stop entry is
    /// written either by the connector task when the tunnel closes by itself, or by
    /// `stop_preview` after it ended the task: `closed` records the task's own entry, and
    /// the entry is written at most once per preview.
    shared: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
}

impl AppRuntime {
    /// End the app's preview, if any, and record it in the host log (D156) with why it ended.
    /// An app that was not sharing gets no entry; a preview that closed by itself (the
    /// connector died) got its entry from the task, so nothing is written twice.
    pub(crate) async fn stop_preview(&self, hostlog: &HostLog, how: &'static str) {
        let mut slot = self.preview.lock().await;
        if let Some(preview) = slot.take() {
            let _ = preview.stop.send(());
            let _ = preview.task.await;
            if preview.shared.load(Ordering::Acquire)
                && !preview.closed.swap(true, Ordering::AcqRel)
            {
                hostlog.event(
                    hostlog::PREVIEW_STOPPED,
                    Level::Info,
                    format!("{}: preview stopped ({how})", self.id),
                    json!({"app_id": self.id, "reason": how}),
                );
            }
        }
    }
}

impl Platform {
    pub(crate) fn include_preview(&self, id: &str, app: &mut Value) {
        if !self.cfg.disable_cloudflare_preview {
            let url = self.existing_runtime(id).and_then(|rt| {
                let slot = rt.preview.try_lock().ok()?;
                let preview = slot.as_ref().filter(|v| !v.task.is_finished())?;
                preview.url.borrow().clone()
            });
            app["preview_url"] = json!(url);
        }
    }

    fn preview_runtime(&self, id: &str) -> Result<Arc<AppRuntime>, ApiError> {
        if self.cfg.disable_cloudflare_preview {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "preview_disabled",
                "Cloudflare previews are disabled on this host",
            ));
        }
        self.existing_runtime(id)
            .ok_or_else(ApiError::app_not_found)
    }
}

fn unavailable() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "preview_unavailable",
        "Could not connect to Cloudflare. Check outbound HTTPS and TCP port 7844, then try again.",
    )
}

pub(crate) async fn stop(
    State(p): State<Arc<Platform>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let rt = p.preview_runtime(&id)?;
    tokio::spawn(async move { rt.stop_preview(&p.hostlog, "stopped").await })
        .await
        .map_err(|_| unavailable())?;
    Ok(Json(json!({"url": null})))
}

pub(crate) async fn start(
    State(p): State<Arc<Platform>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let rt = p.preview_runtime(&id)?;
    let mut url = {
        let _op = rt.op_lock.try_lock().map_err(|_| ApiError::busy(None))?;
        let route = p
            .route_for_app(&id)
            .await
            .filter(|r| Arc::ptr_eq(&r.runtime, &rt))
            .ok_or_else(ApiError::app_not_found)?;
        if route.lifecycle != "deployed" || route.mode == Mode::Disabled {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "preview_unavailable",
                "Enable the app and activate a release before sharing.",
            ));
        }
        let mut slot = rt.preview.lock().await;
        if p.stopping.load(Ordering::Acquire) {
            return Err(unavailable());
        }
        if let Some(active) = slot.as_ref().filter(|v| !v.task.is_finished()) {
            active.url.clone()
        } else {
            let preview = launch(
                p.clone(),
                route.app_uuid.clone(),
                &route.hostname,
                &route.id,
            )
            .await
            .map_err(|_| unavailable())?;
            let url = preview.url.clone();
            *slot = Some(preview);
            url
        }
    };
    let ready = url
        .wait_for(Option::is_some)
        .await
        .map_err(|_| unavailable())?;
    Ok(Json(json!({"url": *ready})))
}

// Look up the current route by immutable identity on every request, including keep-alive.
// Never perform management dispatch, trust loopback forwarding headers or accept grants.
async fn origin(p: Arc<Platform>, uuid: &str, req: Request) -> Response {
    if p.stopping.load(Ordering::Acquire)
        || req.method() == Method::CONNECT
        || req.uri().scheme().is_some()
        || req.uri().authority().is_some()
        || proxy::parse_host(req.headers()).is_err()
        || (req.headers().contains_key(header::UPGRADE) && !proxy::websocket::valid_request(&req))
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    match access::native_surface(req.uri().path()) {
        NativeSurface::Ordinary => (),
        NativeSurface::Batch if !access::batch_requires_admin(req.headers()) => (),
        _ => return StatusCode::FORBIDDEN.into_response(),
    }
    let route = crate::platform::app_routes(&p.route_snapshot())
        .find(|r| r.app_uuid == uuid)
        .cloned();
    let Some(route) = route else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let host = route.hostname.clone();
    proxy::forward(p, route, host, None, req).await
}

fn public_url(line: &str) -> Option<String> {
    line.split_ascii_whitespace().find_map(|word| {
        let host = word.strip_prefix("https://")?;
        let label = host.strip_suffix(".trycloudflare.com")?;
        if label.contains('.') || crate::validate::normalise_fqdn(host).ok()? != host {
            return None;
        }
        Some(word.to_owned())
    })
}

async fn launch(
    p: Arc<Platform>,
    uuid: String,
    host: &str,
    app_id: &str,
) -> std::io::Result<Preview> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = format!("http://{}", listener.local_addr()?);
    let mut cmd = Command::new("/usr/local/bin/cloudflared");
    cmd.env_clear()
        .current_dir("/")
        .env("HOME", "/nonexistent")
        .args([
            "tunnel",
            "--url",
            &address,
            "--http-host-header",
            host,
            "--protocol",
            "http2",
            "--no-autoupdate",
            "--metrics",
            "127.0.0.1:0",
            "--management-diagnostics=false",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let parent = std::process::id();
    unsafe {
        cmd.pre_exec(move || {
            crate::isolation::become_connector()?;
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::getppid() as u32 != parent {
                return Err(std::io::ErrorKind::Interrupted.into());
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn().inspect_err(|e| {
        p.hostlog.event(
            hostlog::PREVIEW_FAILED,
            Level::Warn,
            format!("{app_id}: preview could not start"),
            json!({"app_id": app_id, "error": e.to_string()}),
        );
    })?;
    let hostlog = p.hostlog.clone();
    let app_id = app_id.to_owned();
    let shared = Arc::new(AtomicBool::new(false));
    let closed = Arc::new(AtomicBool::new(false));
    let task_shared = shared.clone();
    let task_closed = closed.clone();
    let mut lines = BufReader::new(child.stderr.take().expect("piped stderr")).lines();
    let (publish, url) = watch::channel(None);
    let (stop, cancelled) = oneshot::channel();
    let task = tokio::spawn(async move {
        let serve = async {
            let connect = async {
                let mut link = None;
                while let Ok(Some(line)) = lines.next_line().await {
                    if link.is_none() {
                        link = public_url(&line);
                    }
                    if line.contains("Registered tunnel connection") && link.is_some() {
                        return link;
                    }
                }
                None
            };
            let Ok(Some(link)) = timeout(Duration::from_secs(30), connect).await else {
                return;
            };
            let live = Arc::new(());
            let weak = Arc::downgrade(&live);
            let router = Router::new().fallback(move |req: Request| {
                let p = p.clone();
                let uuid = uuid.clone();
                let weak = weak.clone();
                async move {
                    if weak.upgrade().is_none() {
                        return StatusCode::GONE.into_response();
                    }
                    origin(p, &uuid, req).await
                }
            });
            publish.send_replace(Some(link));
            // D156: the host log says when the app became public, and that it was stopped;
            // the entry carries the app id and its time, never a credential or the URL.
            task_shared.store(true, Ordering::Release);
            hostlog.event(
                hostlog::PREVIEW_STARTED,
                Level::Info,
                format!("{app_id}: preview started"),
                json!({"app_id": app_id}),
            );
            tokio::select! {
                _ = server::serve_http1(listener, router).with_graceful_shutdown(std::future::pending()) => (),
                _ = async { while let Ok(Some(_)) = lines.next_line().await {} } => (),
            }
        };
        // `ours` is true when stop_preview ended the task: it logs the stop with its own
        // reason after the task returns, so the task writes nothing.
        let ours = tokio::select! {
            _ = cancelled => true,
            _ = serve => false,
            _ = child.wait() => false,
        };
        let _ = child.kill().await;
        // The tunnel closed on its own while the app was public (the connector died or lost
        // the network): one stop entry, so the log shows when sharing ended.
        if !ours && task_shared.load(Ordering::Acquire) && !task_closed.swap(true, Ordering::AcqRel)
        {
            hostlog.event(
                hostlog::PREVIEW_STOPPED,
                Level::Info,
                format!("{app_id}: preview stopped (closed)"),
                json!({"app_id": app_id, "reason": "closed"}),
            );
        }
    });
    Ok(Preview {
        url,
        stop,
        task,
        shared,
        closed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_accepts_only_exact_quick_tunnel_links() {
        let url = "https://one-two.trycloudflare.com";
        assert_eq!(
            public_url(&format!("INF | {url}   |")).as_deref(),
            Some(url)
        );
        for candidate in [
            "http://one.trycloudflare.com",
            "https://one.trycloudflare.com.evil",
            "https://a.b.trycloudflare.com",
            "https://user@one.trycloudflare.com",
            "https://one.trycloudflare.com/?token=test",
            "https://.trycloudflare.com",
        ] {
            assert_eq!(public_url(candidate), None);
        }
    }
}
