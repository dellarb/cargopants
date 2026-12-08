//! PB2 lifecycle spike. Operator-owned configuration and stock PocketBase only.
use anyhow::{Context, Result, ensure};
use axum::{
    Router, body::{Body, to_bytes}, extract::State,
    http::{HeaderMap, HeaderName, HeaderValue, Request, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::StreamExt;
use serde::Deserialize;
use std::{
    collections::HashMap, fs::{self, File, OpenOptions}, os::fd::AsRawFd,
    path::{Path, PathBuf}, process::Stdio,
    sync::{Arc, Mutex as StdMutex, atomic::{AtomicBool, AtomicUsize, Ordering}},
    time::{Duration, Instant},
};
use tokio::{net::TcpListener, process::{Child, Command}, sync::{Mutex, OwnedSemaphorePermit, Semaphore}, time::{sleep, timeout}};

const MAX_REQUEST: usize = 8 * 1024 * 1024;
const START_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    idle_seconds: u64,
    max_active: usize,
    apps: Vec<AppConfig>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AppConfig {
    id: String,
    host: String,
    #[serde(default)]
    always_on: bool,
}
struct Worker {
    generation: usize,
    child: Child,
    _capacity: OwnedSemaphorePermit,
}
struct App {
    root: PathBuf,
    port: u16,
    always_on: bool,
    worker: Mutex<Option<Worker>>,
    inflight: AtomicUsize,
    generation: AtomicUsize,
    last: StdMutex<Instant>,
    requests: Arc<Semaphore>,
}
struct Gateway {
    apps: HashMap<String, Arc<App>>,
    binary: PathBuf,
    launcher: PathBuf,
    idle: Duration,
    capacity: Arc<Semaphore>,
    requests: Arc<Semaphore>,
    client: reqwest::Client,
    stopping: AtomicBool,
    _lock: File,
}
struct Lease {
    app: Arc<App>,
    generation: usize,
    _app_request: OwnedSemaphorePermit,
    _global_request: OwnedSemaphorePermit,
}
impl Drop for Lease {
    fn drop(&mut self) {
        *self.app.last.lock().expect("last activity") = Instant::now();
        self.app.inflight.fetch_sub(1, Ordering::AcqRel);
    }
}

fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 63 && !s.starts_with('-') && !s.ends_with('-')
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
fn valid_host(s: &str) -> bool {
    s.len() <= 253 && s.contains('.') && s.split('.').all(valid_id)
}
fn checked_dir(path: &Path) -> Result<PathBuf> {
    ensure!(fs::symlink_metadata(path)?.is_dir(), "not a real directory: {}", path.display());
    let actual = path.canonicalize()?;
    ensure!(actual == path, "symlink in directory path: {}", path.display());
    Ok(actual)
}
fn config(root: &Path, binary: PathBuf, launcher: PathBuf) -> Result<Gateway> {
    // Operator owns the root and config. This is not an archive extraction or
    // attacker-controlled path validation implementation.
    let root = root.canonicalize()?;
    let lock = OpenOptions::new().read(true).write(true).create(true).truncate(false)
        .open(root.join(".gateway.lock"))?;
    ensure!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0,
        "another gateway owns this data directory");
    let cfg: Config = serde_json::from_reader(File::open(root.join("gateway.json"))?)?;
    ensure!((1..=3600).contains(&cfg.idle_seconds), "invalid idle timeout");
    ensure!((1..=10).contains(&cfg.max_active), "invalid worker cap");
    ensure!(cfg.apps.len() <= 1000, "too many apps");
    let mut ids = std::collections::HashSet::new();
    let mut apps = HashMap::new();
    let mut always = 0;
    let app_root = checked_dir(&root.join("apps"))?;
    for (i, c) in cfg.apps.into_iter().enumerate() {
        ensure!(valid_id(&c.id) && valid_host(&c.host), "invalid app id or hostname");
        ensure!(ids.insert(c.id.clone()) && !apps.contains_key(&c.host), "duplicate id or hostname");
        let dir = checked_dir(&app_root.join(&c.id))?;
        for name in ["pb_data", "tmp", "pb_hooks", "pb_migrations", "pb_public"] {
            checked_dir(&dir.join(name))?;
        }
        if c.always_on { always += 1; }
        apps.insert(c.host, Arc::new(App {
            root: dir, port: 20000 + i as u16, always_on: c.always_on,
            worker: Mutex::new(None), inflight: AtomicUsize::new(0), generation: AtomicUsize::new(0),
            last: StdMutex::new(Instant::now()), requests: Arc::new(Semaphore::new(16)),
        }));
    }
    ensure!(always <= cfg.max_active, "always-on apps exceed worker cap");
    let client = reqwest::Client::builder().no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(2)).pool_max_idle_per_host(0)
        .retry(reqwest::retry::never()).build()?;
    Ok(Gateway {
        apps, binary, launcher, idle: Duration::from_secs(cfg.idle_seconds),
        capacity: Arc::new(Semaphore::new(cfg.max_active)), requests: Arc::new(Semaphore::new(128)),
        client, stopping: AtomicBool::new(false), _lock: lock,
    })
}

async fn stop_worker(mut worker: Worker) {
    if let Some(pid) = worker.child.id() {
        // Child is still owned and not reaped, so PID cannot have been reused.
        unsafe { libc::kill(pid as i32, libc::SIGTERM); }
    }
    if timeout(Duration::from_secs(3), worker.child.wait()).await.is_err() {
        let _ = worker.child.kill().await;
        let _ = worker.child.wait().await;
    }
}
async fn ensure_worker(g: &Gateway, app: &App, slot: &mut Option<Worker>) -> Result<()> {
    if let Some(w) = slot.as_mut() {
        if w.child.try_wait()?.is_none() { return Ok(()); }
        *slot = None;
    }
    ensure!(!g.stopping.load(Ordering::Acquire), "gateway stopping");
    let capacity = g.capacity.clone().try_acquire_owned().context("active worker cap reached")?;
    // Port chosen by trusted config, not by application input. Reject any
    // already-bound port rather than proxy to an unrelated process.
    let reserved = std::net::TcpListener::bind(("127.0.0.1", app.port))?;
    drop(reserved);
    let mut child = Command::new(&g.launcher)
        .arg(&g.binary).arg(&app.root).arg(app.root.join("pb_data"))
        .arg(app.root.join("tmp")).arg(app.port.to_string())
        .arg(app.root.join("pb_hooks")).arg(app.root.join("pb_migrations"))
        .env_clear().stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .kill_on_drop(true).spawn()?;
    let start = Instant::now();
    let url = format!("http://127.0.0.1:{}/api/health", app.port);
    while start.elapsed() < START_TIMEOUT {
        ensure!(child.try_wait()?.is_none(), "PocketBase exited before readiness");
        if let Ok(Ok(r)) = timeout(Duration::from_millis(300), g.client.get(&url).send()).await {
            if r.status().is_success() && child.try_wait()?.is_none() {
                let generation = app.generation.fetch_add(1, Ordering::Relaxed) + 1;
                *slot = Some(Worker {generation, child, _capacity:capacity});
                return Ok(());
            }
        }
        sleep(Duration::from_millis(10)).await;
    }
    let _ = child.kill().await;
    let _ = child.wait().await;
    anyhow::bail!("PocketBase readiness timeout");
}
async fn acquire(g: Arc<Gateway>, app: Arc<App>, global: OwnedSemaphorePermit, local: OwnedSemaphorePermit) -> Result<Lease> {
    let mut slot = app.worker.lock().await;
    ensure_worker(&g,&app,&mut slot).await?;
    let generation = slot.as_ref().context("worker unavailable")?.generation;
    app.inflight.fetch_add(1, Ordering::AcqRel);
    drop(slot);
    Ok(Lease {app, generation, _app_request:local, _global_request:global})
}
// Called only after a GET/HEAD with a failed connection (no HTTP response).
// The request lease still holds its capacity and prevents idle eviction.
// Never kill a healthy worker or a replacement generation on a stale error.
async fn recover_connect(g: &Gateway, lease: &Lease) -> Result<()> {
    let app = &lease.app;
    let mut slot = app.worker.lock().await;
    if let Some(w) = slot.as_mut()
        && w.generation == lease.generation
    {
        // A process can lose its listener and /proc cmdline before waitpid
        // observes its exit. Hold the lifecycle lock until it is reaped.
        let status = timeout(Duration::from_millis(750), w.child.wait()).await
            .context("worker has not exited")??;
        eprintln!("worker exited during connect: port={} status={status}",app.port);
        *slot = None;
    }
    ensure_worker(g,app,&mut slot).await
}

async fn reconcile(g: Arc<Gateway>) {
    while !g.stopping.load(Ordering::Acquire) {
        for app in g.apps.values() {
            let Ok(mut slot) = app.worker.try_lock() else { continue };
            if let Some(w) = slot.as_mut() {
                match w.child.try_wait() {
                    Ok(Some(_)) => { *slot = None; }
                    Ok(None) => {}
                    Err(_) => continue,
                }
            }
            if app.always_on && slot.is_none() {
                let _ = ensure_worker(&g,app,&mut slot).await;
            } else if !app.always_on && app.inflight.load(Ordering::Acquire) == 0
                && app.last.lock().expect("last activity").elapsed() >= g.idle
                && let Some(worker) = slot.take()
            {
                stop_worker(worker).await;
            }
        }
        sleep(Duration::from_millis(200)).await;
    }
}

fn clean_headers(headers: &HeaderMap, request: bool) -> HeaderMap {
    let mut output = headers.clone();
    let nominated: Vec<HeaderName> = headers.get_all(header::CONNECTION).iter()
        .filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(','))
        .filter_map(|n| HeaderName::from_bytes(n.trim().as_bytes()).ok()).collect();
    for n in nominated { output.remove(n); }
    for n in ["connection","proxy-connection","keep-alive","transfer-encoding","te",
              "trailer","upgrade","proxy-authenticate","proxy-authorization"] { output.remove(n); }
    if request {
        let names: Vec<_> = output.keys().filter(|n| n.as_str()=="forwarded"
            || n.as_str().starts_with("x-forwarded-") || n.as_str()=="x-real-ip").cloned().collect();
        for n in names { output.remove(n); }
    }
    output
}
fn error(status: StatusCode, msg: &'static str) -> Response {
    (status,msg).into_response()
}
async fn proxy(State(g): State<Arc<Gateway>>, req: Request<Body>) -> Response {
    if g.stopping.load(Ordering::Acquire) { return error(StatusCode::SERVICE_UNAVAILABLE,"stopping"); }
    if req.method()==axum::http::Method::CONNECT || req.headers().contains_key(header::UPGRADE)
        || req.uri().scheme().is_some() || req.uri().authority().is_some() {
        return error(StatusCode::BAD_REQUEST,"unsupported request form");
    }
    let mut hosts=req.headers().get_all(header::HOST).iter();
    let Some(host) = hosts.next().and_then(|v| v.to_str().ok()) else {
        return error(StatusCode::BAD_REQUEST,"Host required");
    };
    if hosts.next().is_some() { return error(StatusCode::BAD_REQUEST,"multiple Host headers"); }
    let Ok(authority) = host.parse::<axum::http::uri::Authority>() else {
        return error(StatusCode::BAD_REQUEST,"invalid Host");
    };
    let host=authority.host().to_ascii_lowercase();
    let Some(app)=g.apps.get(&host).cloned() else { return error(StatusCode::NOT_FOUND,"unknown application"); };
    let Ok(global)=g.requests.clone().try_acquire_owned() else { return error(StatusCode::SERVICE_UNAVAILABLE,"gateway busy"); };
    let Ok(local)=app.requests.clone().try_acquire_owned() else { return error(StatusCode::SERVICE_UNAVAILABLE,"application busy"); };
    let (parts,body)=req.into_parts();
    let body=match timeout(REQUEST_TIMEOUT,to_bytes(body,MAX_REQUEST)).await {
        Ok(Ok(b))=>b,
        Ok(Err(_))=>return error(StatusCode::PAYLOAD_TOO_LARGE,"request body rejected"),
        Err(_)=>return error(StatusCode::REQUEST_TIMEOUT,"request body timeout"),
    };
    // Detached startup survives client cancellation; an abandoned returned lease
    // is dropped by the task runtime. The lock deduplicates concurrent starts.
    let lease=match tokio::spawn(acquire(g.clone(),app.clone(),global,local)).await {
        Ok(Ok(l))=>l,
        _=>return error(StatusCode::SERVICE_UNAVAILABLE,"application unavailable"),
    };
    let path=parts.uri.path_and_query().map(|p| p.as_str()).unwrap_or("/");
    let url=format!("http://127.0.0.1:{}{}",app.port,path);
    let mut headers=clean_headers(&parts.headers,true);
    headers.remove(header::CONTENT_LENGTH);
    headers.insert(header::HOST,HeaderValue::from_str(&host).expect("valid hostname"));
    // External TLS proxy is a separate future configuration; do not trust
    // client-supplied forwarding headers in this local-only spike.
    let method = parts.method;
    let retryable = (method == axum::http::Method::GET || method == axum::http::Method::HEAD)
        && body.is_empty();
    let first = timeout(REQUEST_TIMEOUT,g.client.request(method.clone(),&url)
        .headers(headers.clone()).body(body.clone()).send()).await;
    let response = match first {
        Ok(Ok(r)) => r,
        Ok(Err(e)) if retryable && e.is_connect() => {
            // Exactly one retry, only for bodyless GET/HEAD and a connection
            // establishment failure. No POST/PATCH/DELETE or ambiguous
            // response/reset errors are replayed.
            if recover_connect(&g,&lease).await.is_err() {
                return error(StatusCode::BAD_GATEWAY,"application disconnected");
            }
            match timeout(REQUEST_TIMEOUT,g.client.request(method,&url).headers(headers).body(body).send()).await {
                Ok(Ok(r)) => r,
                Ok(Err(_)) => return error(StatusCode::BAD_GATEWAY,"application disconnected"),
                Err(_) => return error(StatusCode::GATEWAY_TIMEOUT,"application response timeout"),
            }
        }
        Ok(Err(e)) => {
            eprintln!("upstream disconnected: port={} connect={} timeout={}",app.port,e.is_connect(),e.is_timeout());
            return error(StatusCode::BAD_GATEWAY,"application disconnected");
        }
        Err(_) => return error(StatusCode::GATEWAY_TIMEOUT,"application response timeout"),
    };
    let status=response.status();
    let headers=clean_headers(response.headers(),false);
    let sse=headers.get(header::CONTENT_TYPE).and_then(|v|v.to_str().ok())
        .is_some_and(|v|v.starts_with("text/event-stream"));
    let mut source=response.bytes_stream();
    let stream=async_stream::stream! {
        // Lease lives until EOF, error, or downstream cancellation, including
        // SSE streams. Idle shutdown is never based only on response headers.
        let _lease=lease;
        let deadline=tokio::time::Instant::now()+REQUEST_TIMEOUT;
        loop {
            let next=if sse { source.next().await } else {
                match tokio::time::timeout_at(deadline,source.next()).await {
                    Ok(v)=>v,
                    Err(_)=>{yield Err(std::io::Error::new(std::io::ErrorKind::TimedOut,"response deadline"));break;}
                }
            };
            match next {
                Some(Ok(bytes))=>yield Ok(bytes),
                Some(Err(e))=>{yield Err(std::io::Error::other(e));break;}
                None=>break,
            }
        }
    };
    let mut out=Response::new(Body::from_stream(stream));
    *out.status_mut()=status;
    *out.headers_mut()=headers;
    out
}
async fn shutdown(g: Arc<Gateway>) {
    let mut term=tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("SIGTERM");
    tokio::select! { _=tokio::signal::ctrl_c()=>{}, _=term.recv()=>{} }
    g.stopping.store(true,Ordering::Release);
    // Stop streams on whole-host shutdown, then reap children.
    for app in g.apps.values() {
        let mut slot=app.worker.lock().await;
        if let Some(w)=slot.take() { stop_worker(w).await; }
    }
}
#[tokio::main(flavor="multi_thread", worker_threads=2)]
async fn main() -> Result<()> {
    let args:Vec<_>=std::env::args_os().collect();
    ensure!(args.len()==5,"usage: esky-gateway DATA_ROOT POCKETBASE LAUNCHER LISTEN");
    let g=Arc::new(config(Path::new(&args[1]),PathBuf::from(&args[2]).canonicalize()?,
        PathBuf::from(&args[3]).canonicalize()?)?);
    let listener=TcpListener::bind(args[4].to_str().context("invalid listen address")?).await?;
    println!("gateway_ready={}",listener.local_addr()?);
    let task=tokio::spawn(reconcile(g.clone()));
    axum::serve(listener,Router::new().fallback(proxy).with_state(g.clone()))
        .with_graceful_shutdown(shutdown(g.clone())).await?;
    task.abort();
    Ok(())
}
