//! The private channel and the invocation interface (D95).
//!
//! The channel is not a network listener. When an app's worker `connect(2)`s to the extension
//! address, its socket broker (src/egress.rs) answers with one end of a socketpair and hands
//! the other end here together with the *app the broker belongs to*. The HTTP service below
//! reads that app from the connection, never from the request, and checks host enablement, the
//! app's grant and its active release's declaration on every call. Nothing else can open a channel: the address is unroutable and every other
//! `connect(2)` of a worker is refused or brokered to a public destination.

use super::{API_PREFIX, CATALOGUE, CallError, Extensions, Output, find};
use crate::error::ApiError;
use crate::logs::Level;
use axum::{
    Router,
    extract::{ConnectInfo, Path, Request, State, connect_info::Connected},
    http::{HeaderName, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
    serve::IncomingStream,
};
use futures_util::StreamExt;
use multer::{Constraints, Multipart, SizeLimit};
use serde_json::{Value, json};
use std::{
    io,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::UnixStream,
    sync::{OwnedSemaphorePermit, Semaphore, mpsc},
};

/// Open channel connections: per app worker, and across the gateway.
const PER_WORKER_CONNECTIONS: usize = 4;
const TOTAL_CONNECTIONS: usize = 64;
/// How long the request body of one call may take to arrive.
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(30);
const OPTIONS_BYTES: u64 = 16 * 1024;
const MULTIPART_OVERHEAD: u64 = 64 * 1024;

/// The app a connection belongs to, from the broker that accepted it.
#[derive(Clone, Debug)]
pub struct Peer {
    pub app: Arc<str>,
}

pub struct Channel {
    tx: mpsc::Sender<(ChannelIo, Peer)>,
    total: Arc<Semaphore>,
}
impl Channel {
    pub fn new() -> (Channel, mpsc::Receiver<(ChannelIo, Peer)>) {
        let (tx, rx) = mpsc::channel(16);
        (
            Channel {
                tx,
                total: Arc::new(Semaphore::new(TOTAL_CONNECTIONS)),
            },
            rx,
        )
    }
}

/// A channel connection that frees its slots when it ends.
pub struct ChannelIo {
    inner: UnixStream,
    _total: OwnedSemaphorePermit,
    worker: Arc<AtomicUsize>,
}
impl Drop for ChannelIo {
    fn drop(&mut self) {
        self.worker.fetch_sub(1, Ordering::AcqRel);
    }
}
impl AsyncRead for ChannelIo {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}
impl AsyncWrite for ChannelIo {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

pub type Receiver = mpsc::Receiver<(ChannelIo, Peer)>;

/// What the broker of one app worker calls with the gateway's end of a new channel.
pub fn opener(extensions: &Arc<Extensions>, app: &str) -> crate::egress::ChannelOpener {
    let handle = tokio::runtime::Handle::current();
    let tx = extensions.channel.tx.clone();
    let total = extensions.channel.total.clone();
    let peer = Peer { app: app.into() };
    let open = Arc::new(AtomicUsize::new(0));
    Arc::new(move |stream: std::os::unix::net::UnixStream| {
        // Both ends are dropped (the app sees a reset) when this worker or the gateway is full.
        if open.fetch_add(1, Ordering::AcqRel) >= PER_WORKER_CONNECTIONS {
            open.fetch_sub(1, Ordering::AcqRel);
            return;
        }
        let Ok(permit) = total.clone().try_acquire_owned() else {
            open.fetch_sub(1, Ordering::AcqRel);
            return;
        };
        let _enter = handle.enter();
        let Ok(inner) = UnixStream::from_std(stream) else {
            open.fetch_sub(1, Ordering::AcqRel);
            return;
        };
        let io = ChannelIo {
            inner,
            _total: permit,
            worker: open.clone(),
        };
        let _ = tx.try_send((io, peer.clone()));
    })
}

struct ChannelListener {
    rx: mpsc::Receiver<(ChannelIo, Peer)>,
}
impl axum::serve::Listener for ChannelListener {
    type Io = ChannelIo;
    type Addr = Peer;
    async fn accept(&mut self) -> (ChannelIo, Peer) {
        match self.rx.recv().await {
            Some(c) => c,
            None => std::future::pending().await,
        }
    }
    fn local_addr(&self) -> io::Result<Peer> {
        Ok(Peer { app: "".into() })
    }
}
impl Connected<IncomingStream<'_, ChannelListener>> for Peer {
    fn connect_info(stream: IncomingStream<'_, ChannelListener>) -> Self {
        stream.remote_addr().clone()
    }
}

/// Start serving channel connections. Runs for the life of the process.
pub fn serve(extensions: Arc<Extensions>, rx: mpsc::Receiver<(ChannelIo, Peer)>) {
    let app = Router::new()
        .route(&format!("{API_PREFIX}/extensions"), get(catalogue))
        .route(
            &format!("{API_PREFIX}/extensions/{{extension}}/{{operation}}"),
            post(call),
        )
        .fallback(|| async {
            ApiError::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "no such path on the extension channel",
            )
        })
        .with_state(extensions)
        .into_make_service_with_connect_info::<Peer>();
    tokio::spawn(async move {
        let _ = axum::serve(ChannelListener { rx }, app).await;
    });
}

async fn catalogue(
    State(extensions): State<Arc<Extensions>>,
    ConnectInfo(peer): ConnectInfo<Peer>,
) -> Response {
    // One read of this app's standing; a DB error reports nothing as usable.
    let states: Vec<_> = CATALOGUE
        .iter()
        .map(|a| {
            extensions
                .db
                .with(|c| crate::db::extension_call_state(c, &peer.app, a.id))
                .ok()
        })
        .collect();
    let list: Vec<Value> = CATALOGUE
        .iter()
        .zip(states)
        .map(|(a, state)| {
            let available = extensions.available(a);
            let (enabled, granted, declared) = state
                .map(|s| (s.enabled, s.granted, s.declared))
                .unwrap_or((false, false, None));
            let mut v = a.describe();
            v["available"] = json!(available);
            v["enabled"] = json!(enabled);
            v["granted"] = json!(granted);
            v["declared"] = json!(declared.map(super::Requirement::as_str));
            v["effective"] = json!(available && enabled && granted && declared.is_some());
            v
        })
        .collect();
    let mut resp =
        axum::Json(json!({"extensions": list, "workspace": workspace_info()})).into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// What every app is told about workspace invocation (D99): where its workspace is and what one
/// invocation may cover. Per-operation support is in each operation's `workspace` entry.
fn workspace_info() -> Value {
    use super::workspace::*;
    json!({
        "directory_env": WORKSPACE_ENV,
        "access": ["read", "read_output", "read_write"],
        "limits": {
            "max_request_bytes": super::invoke::MAX_REQUEST_BYTES,
            "max_input_paths": MAX_INPUT_PATHS,
            "max_input_files": MAX_FILES,
            "max_total_input_bytes": MAX_TOTAL_INPUT_BYTES,
            "max_output_files": MAX_OUTPUT_FILES,
            "max_output_bytes": MAX_STAGED_BYTES,
            "max_path_bytes": MAX_PATH_BYTES,
            "max_depth": MAX_DEPTH,
            "max_seconds": super::invoke::MAX_INVOCATION.as_secs(),
        },
    })
}

/// Non-ASCII escaped, so the metadata is a legal header value.
fn ascii_json(v: &Value) -> String {
    let text = serde_json::to_string(v).unwrap_or_default();
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii() && !c.is_ascii_control() {
            out.push(c);
        } else {
            let mut units = [0u16; 2];
            for u in c.encode_utf16(&mut units) {
                out.push_str(&format!("\\u{u:04x}"));
            }
        }
    }
    out
}

fn multipart_error(e: multer::Error) -> CallError {
    match e {
        multer::Error::FieldSizeExceeded { .. } | multer::Error::StreamSizeExceeded { .. } => {
            CallError::TooLarge("document or options")
        }
        _ => CallError::Malformed("the request is not a valid multipart/form-data body".into()),
    }
}

async fn call(
    State(extensions): State<Arc<Extensions>>,
    ConnectInfo(peer): ConnectInfo<Peer>,
    Path((extension_id, op_name)): Path<(String, String)>,
    req: Request,
) -> Response {
    let (parts, body) = req.into_parts();
    let mut stream = body.into_data_stream().fuse();
    let started = tokio::time::Instant::now();
    let deadline = started + UPLOAD_TIMEOUT;
    // D95: names are logged only when they match the catalogue, never as the caller wrote them.
    let extension_label = find(&extension_id).map_or("unknown", |a| a.id);
    let op_label = find(&extension_id)
        .and_then(|a| a.operation(&op_name))
        .map_or("unknown", |o| o.name);
    let outcome = handle(
        &extensions,
        &peer,
        &extension_id,
        &op_name,
        &parts.headers,
        &mut stream,
        deadline,
    )
    .await;
    let mut fields = json!({
        "extension": extension_label, "operation": op_label,
        "duration_ms": started.elapsed().as_millis() as u64,
    });
    match outcome {
        Ok((r, extra)) => {
            fields["status"] = json!(200);
            for (k, v) in extra {
                fields[k.as_str()] = v;
            }
            if let Some(n) = axum::body::HttpBody::size_hint(r.body()).exact() {
                fields["output_bytes"] = json!(n);
            }
            extensions
                .logs
                .lifecycle(&peer.app, Level::Info, "Extension call".into(), fields);
            r
        }
        Err(e) => {
            // PocketBase writes the multipart body concurrently with reading the reply.
            // Closing a socketpair with unread data can replace a refusal with EPIPE.
            // Discard bounded input without parsing it, retaining it or starting a job.
            let limit = CATALOGUE
                .iter()
                .map(|a| a.limits.max_input_bytes)
                .max()
                .unwrap_or(0);
            let _ = tokio::time::timeout_at(deadline, async {
                let mut remaining = limit as u64 + OPTIONS_BYTES + MULTIPART_OVERHEAD;
                while let Some(Ok(chunk)) = stream.next().await {
                    remaining = remaining.saturating_sub(chunk.len() as u64);
                    if remaining == 0 {
                        break;
                    }
                }
            })
            .await;
            let api = e.into_api();
            fields["status"] = json!(api.status.as_u16());
            fields["code"] = json!(api.code);
            let level = match api.status.as_u16() {
                500.. => Level::Error,
                _ => Level::Warn,
            };
            extensions
                .logs
                .lifecycle(&peer.app, level, "Extension call refused".into(), fields);
            api.into_response()
        }
    }
}

async fn handle(
    extensions: &Arc<Extensions>,
    peer: &Peer,
    extension_id: &str,
    op_name: &str,
    headers: &axum::http::HeaderMap,
    stream: &mut futures_util::stream::Fuse<axum::body::BodyDataStream>,
    deadline: tokio::time::Instant,
) -> Result<(Response, serde_json::Map<String, Value>), CallError> {
    let extension = find(extension_id).ok_or(CallError::UnknownExtension)?;
    // Read on every call: a disablement, revocation or activation applies to the next call on
    // any connection. Availability (the isolation preflight) is checked when the worker starts.
    extensions.authorize(&peer.app, extension)?;
    let op = extension
        .operation(op_name)
        .ok_or(CallError::UnsupportedOperation)?;
    let limits = &extension.limits;
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| {
            CallError::Malformed(
                "send multipart/form-data with a `document` part and optional `options`, or a JSON workspace request".into(),
            )
        })?;
    // D99: a JSON body names workspace files instead of carrying a document.
    if content_type
        .split(';')
        .next()
        .is_some_and(|t| t.trim().eq_ignore_ascii_case("application/json"))
    {
        return handle_workspace(extensions, peer, extension, op, headers, stream, deadline).await;
    }
    let boundary = multer::parse_boundary(content_type)
        .map_err(|_| CallError::Malformed("send multipart/form-data with a boundary".into()))?;
    let max_stream = limits.max_input_bytes as u64 + OPTIONS_BYTES + MULTIPART_OVERHEAD;
    if let Some(len) = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        && len > max_stream
    {
        return Err(CallError::TooLarge("request"));
    }
    // One permit for the whole call, taken before the body is read: calls never queue.
    let permit = extensions.runner.permit(extension)?;
    let constraints = Constraints::new()
        .allowed_fields(vec!["document", "options"])
        .size_limit(
            SizeLimit::new()
                .whole_stream(max_stream)
                .for_field("document", limits.max_input_bytes as u64)
                .for_field("options", OPTIONS_BYTES),
        );
    let mut multipart = Multipart::with_constraints(stream, boundary, constraints);
    let (document, options) = tokio::time::timeout_at(deadline, async {
        let mut document: Option<Vec<u8>> = None;
        let mut options: Option<Value> = None;
        while let Some(mut field) = multipart.next_field().await.map_err(multipart_error)? {
            let mut bytes = Vec::new();
            while let Some(chunk) = field.chunk().await.map_err(multipart_error)? {
                bytes.extend_from_slice(&chunk);
            }
            match field.name() {
                Some("document") if document.is_none() => document = Some(bytes),
                Some("options") if options.is_none() => {
                    options = Some(if bytes.iter().all(u8::is_ascii_whitespace) {
                        json!({})
                    } else {
                        serde_json::from_slice(&bytes).map_err(|_| {
                            CallError::Malformed("`options` must be a JSON object".into())
                        })?
                    });
                }
                _ => {
                    return Err(CallError::Malformed(
                        "send one `document` part and at most one `options` part".into(),
                    ));
                }
            }
        }
        Ok::<_, CallError>((document, options))
    })
    .await
    .map_err(|_| CallError::UploadTimeout)??;
    // A writing operation may start from nothing (`workbook.create`, `pdf.generate`, D101): the
    // `document` part is then absent or empty, and the worker receives no input.
    let optional_input = op
        .workspace
        .is_some_and(|c| c.inputs.contains(&super::InputKind::None));
    let document = match document.filter(|d| !d.is_empty()) {
        Some(d) => d,
        None if optional_input => Vec::new(),
        None => {
            return Err(CallError::Malformed(
                "a non-empty `document` part is required".into(),
            ));
        }
    };
    let options = options.unwrap_or_else(|| json!({}));
    if !options.is_object() {
        return Err(CallError::Malformed(
            "`options` must be a JSON object".into(),
        ));
    }
    // Access may have changed while the body arrived.
    extensions.authorize(&peer.app, extension)?;
    let reply = extensions
        .runner
        .run(
            extension,
            op,
            options,
            document,
            Some(permit),
            extensions.operation_timeout(op),
        )
        .await?;
    let mut resp = Response::new(axum::body::Body::from(reply.body));
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&reply.content_type)
            .map_err(|_| CallError::Failed("invalid content type".into()))?,
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    if op.output == Output::Bytes || op.output == Output::Document {
        h.insert(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_static("attachment"),
        );
    }
    if !reply.meta.is_null()
        && let Ok(v) = HeaderValue::from_str(&ascii_json(&reply.meta))
    {
        h.insert(HeaderName::from_static("extension-meta"), v);
    }
    Ok((resp, serde_json::Map::new()))
}

/// A workspace invocation (D99): a small JSON request, results in the response and/or as files
/// in the app's own workspace. Authorization is the same as for an inline call.
async fn handle_workspace(
    extensions: &Arc<Extensions>,
    peer: &Peer,
    extension: &'static super::Extension,
    op: &'static super::Operation,
    headers: &axum::http::HeaderMap,
    stream: &mut futures_util::stream::Fuse<axum::body::BodyDataStream>,
    deadline: tokio::time::Instant,
) -> Result<(Response, serde_json::Map<String, Value>), CallError> {
    let max = super::invoke::MAX_REQUEST_BYTES;
    if headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<usize>().ok())
        .is_some_and(|n| n > max)
    {
        return Err(CallError::TooLarge("workspace request"));
    }
    let permit = extensions.runner.permit(extension)?;
    let body = tokio::time::timeout_at(deadline, async {
        let mut body = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk
                .map_err(|_| CallError::Malformed("the request body could not be read".into()))?;
            body.extend_from_slice(&chunk);
            if body.len() > max {
                return Err(CallError::TooLarge("workspace request"));
            }
        }
        Ok::<_, CallError>(body)
    })
    .await
    .map_err(|_| CallError::UploadTimeout)??;
    extensions.authorize(&peer.app, extension)?;
    let (app_dir, owner) = extensions.app_location(&peer.app)?;
    let done = super::invoke::run(
        super::invoke::Invocation {
            app: &peer.app,
            app_dir,
            owner,
            scopes: &extensions.scopes,
            exec: extensions.as_ref(),
            extension,
            op,
            op_timeout: extensions.operation_timeout(op),
        },
        &body,
        Some(permit),
    )
    .await?;
    let mut resp = axum::Json(done.response).into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    let mut fields = serde_json::Map::new();
    fields.insert("mode".into(), json!("workspace"));
    fields.insert("inputs".into(), json!(done.inputs));
    fields.insert("outputs".into(), json!(done.outputs));
    Ok((resp, fields))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_headers_are_ascii() {
        let v = json!({"name": "caf\u{e9} \u{1f600}.txt"});
        let s = ascii_json(&v);
        assert!(s.is_ascii());
        assert!(HeaderValue::from_str(&s).is_ok());
        assert_eq!(serde_json::from_str::<Value>(&s).unwrap(), v);
    }
}
