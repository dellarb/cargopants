//! D108: opt-in managed SMTP for stock PocketBase apps.
//!
//! One authenticated TLS upstream account is configured on the host. A loopback-only relay
//! (the `mailin` SMTP state machine) accepts mail from opted-in apps, each with its own
//! revocable credential, rewrites the sender to the host's From address, forwards it to the
//! upstream synchronously and answers only after the upstream accepted it. No queue, no
//! retry, no inbound service: an upstream outage is a 4xx the app reports to its user.
//! The upstream credential never leaves this process; apps only ever hold their own relay
//! credential, and the egress broker (`egress.rs`) lets an opted-in app reach just this port.

use crate::{
    api::Caller,
    crypto::{self, Crypto},
    db::Db,
    delegated,
    error::ApiError,
    logs::{Level, LogStore},
    platform::Platform,
};
use axum::http::{Method, StatusCode};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use mailin::{AuthMechanism, Handler, Response, SessionBuilder, response};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use zeroize::Zeroizing;

/// The relay's one loopback address. Worker ports are 20000-29999 (`db::PORT_RANGE`).
pub const RELAY_PORT: u16 = 2525;
pub fn relay_addr() -> SocketAddr {
    SocketAddr::from((Ipv4Addr::LOCALHOST, RELAY_PORT))
}

const AAD: &[u8] = b"host-mail-v1";
const MAX_MESSAGE: usize = 20 * 1024 * 1024;
const MAX_LINE: u64 = 1024 * 1024;
const MAX_SESSIONS: usize = 16;
const SESSION_IDLE: Duration = Duration::from_secs(60);
const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(20);

// ------------------------------------------------------------------ configuration

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Upstream {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    pub from: String,
}

struct Shared {
    db: Db,
    crypto: Arc<Crypto>,
    logs: Arc<LogStore>,
    upstream: RwLock<Option<Arc<Upstream>>>,
    sessions: AtomicUsize,
}

pub struct Mail {
    shared: Arc<Shared>,
    started: Mutex<bool>,
}

fn hash(secret: &str) -> Vec<u8> {
    Sha256::digest(secret.as_bytes()).to_vec()
}

fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

impl Mail {
    pub fn new(db: Db, crypto: Arc<Crypto>, logs: Arc<LogStore>) -> Arc<Mail> {
        let shared = Arc::new(Shared {
            db,
            crypto,
            logs,
            upstream: RwLock::new(None),
            sessions: AtomicUsize::new(0),
        });
        Arc::new(Mail {
            shared,
            started: Mutex::new(false),
        })
    }

    /// Startup: load the stored account and, only when one exists, open the relay.
    pub fn start(&self) {
        match self.shared.load() {
            Ok(Some(cfg)) => {
                *self.shared.upstream.write().expect("mail") = Some(Arc::new(cfg));
                if let Err(e) = self.listen() {
                    eprintln!("mail relay: could not start: {e}");
                }
            }
            Ok(None) => {}
            Err(e) => eprintln!("mail relay: stored upstream account unreadable: {e}"),
        }
    }

    /// Whether the host has an upstream account.
    pub fn configured(&self) -> bool {
        self.shared.upstream.read().expect("mail").is_some()
    }

    /// Send a plain-text message from the host's own address (D134). `None`: no account is set up.
    pub async fn send_text(
        &self,
        to: Vec<String>,
        subject: &str,
        body: String,
        id: &str,
    ) -> Option<Result<(), SendError>> {
        let up = self.shared.upstream.read().expect("mail").clone()?;
        Some(send_text(up, to, subject, body, id).await)
    }

    fn listen(&self) -> std::io::Result<()> {
        let mut started = self.started.lock().expect("mail");
        if *started {
            return Ok(());
        }
        let listener = TcpListener::bind(relay_addr())?;
        let shared = self.shared.clone();
        std::thread::Builder::new()
            .name("mail-relay".into())
            .spawn(move || accept_loop(listener, shared))?;
        *started = true;
        Ok(())
    }
}

impl Shared {
    fn load(&self) -> anyhow::Result<Option<Upstream>> {
        self.db.with(|c| self.load_with(c))
    }

    /// For code already inside a database closure: the connection mutex is not reentrant.
    fn load_with(&self, c: &rusqlite::Connection) -> anyhow::Result<Option<Upstream>> {
        let sealed: Option<Vec<u8>> = c
            .query_row("SELECT sealed FROM host_mail", [], |r| r.get(0))
            .optional()?;
        sealed
            .map(|sealed| {
                let bytes = Zeroizing::new(self.crypto.open(&sealed, AAD)?);
                Ok(serde_json::from_slice(&bytes)?)
            })
            .transpose()
    }
}

// ------------------------------------------------------------------ relay server

fn accept_loop(listener: TcpListener, shared: Arc<Shared>) {
    for conn in listener.incoming() {
        let Ok(stream) = conn else { continue };
        if shared.sessions.fetch_add(1, Ordering::AcqRel) >= MAX_SESSIONS {
            shared.sessions.fetch_sub(1, Ordering::AcqRel);
            let _ = (&stream).write_all(b"421 4.3.2 too many connections\r\n");
            continue;
        }
        let shared = shared.clone();
        let spawned = std::thread::Builder::new()
            .name("mail-session".into())
            .spawn({
                let shared = shared.clone();
                move || {
                    session(stream, &shared);
                    shared.sessions.fetch_sub(1, Ordering::AcqRel);
                }
            });
        if spawned.is_err() {
            shared.sessions.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

fn session(stream: TcpStream, shared: &Arc<Shared>) {
    let Ok(remote) = stream.peer_addr().map(|a| a.ip()) else {
        return;
    };
    let _ = stream.set_read_timeout(Some(SESSION_IDLE));
    let _ = stream.set_write_timeout(Some(SESSION_IDLE));
    let Ok(writer) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(stream);
    let mut writer = std::io::BufWriter::new(writer);
    let mut builder = SessionBuilder::new("relay");
    builder
        .enable_auth(AuthMechanism::Plain)
        .enable_auth(AuthMechanism::Login)
        // Loopback only, reachable solely by apps the broker admits: the per-app credential
        // is the authentication, and PocketBase's own client sends it without TLS here.
        .insecure_enable_plaintext_auth();
    let close = Arc::new(AtomicBool::new(false));
    let mut session = builder.build(remote, Relay::new(shared.clone(), close.clone()));
    if session.greeting().write_to(&mut writer).is_err() || writer.flush().is_err() {
        return;
    }
    let mut line = Vec::with_capacity(128);
    loop {
        line.clear();
        match (&mut reader).take(MAX_LINE).read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) if !line.ends_with(b"\n") => return,
            Ok(_) => {}
        }
        let res = session.process(&line);
        if res.write_to(&mut writer).is_err() || writer.flush().is_err() {
            return;
        }
        // `mailin` keeps a session in its data state after a refused message, where the next
        // command would be read as message text: end the session after any refusal.
        if res.action == mailin::Action::Close || close.load(Ordering::Acquire) {
            return;
        }
    }
}

struct Relay {
    shared: Arc<Shared>,
    app: Option<String>,
    rcpts: Vec<String>,
    data: Vec<u8>,
    overflow: bool,
    close: Arc<AtomicBool>,
}

impl Relay {
    fn new(shared: Arc<Shared>, close: Arc<AtomicBool>) -> Relay {
        Relay {
            shared,
            close,
            app: None,
            rcpts: Vec::new(),
            data: Vec::new(),
            overflow: false,
        }
    }

    fn credential(&self, app: &str, secret: &str) -> bool {
        let stored: Option<Vec<u8>> = self.shared.db.with(|c| {
            c.query_row(
                "SELECT credential_hash FROM app_mail WHERE app_id = ?1",
                [app],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten()
        });
        stored.is_some_and(|s| same(&s, &hash(secret)))
    }

    fn authenticate(&mut self, app: &str, secret: &str) -> Response {
        if self.credential(app, secret) {
            self.app = Some(app.to_owned());
            response::AUTH_OK
        } else {
            self.app = None;
            response::INVALID_CREDENTIALS
        }
    }

    fn deliver(&mut self, app: &str) -> Response {
        if self.overflow {
            return Response::custom(552, "5.3.4 message too large".into());
        }
        // Read now, not at login: a credential revoked mid-connection stops relaying at once,
        // and a changed sender name applies to the next message.
        let name: Option<String> = self.shared.db.with(|c| {
            c.query_row(
                "SELECT sender_name FROM app_mail WHERE app_id = ?1",
                [app],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten()
        });
        let Some(name) = name else {
            return response::INVALID_CREDENTIALS;
        };
        let Some(up) = self.shared.upstream.read().expect("mail").clone() else {
            return Response::custom(554, "5.3.0 host mail is not configured".into());
        };
        let message = match rewrite_from(&self.data, &name, &up.from) {
            Ok(m) => m,
            Err(why) => return Response::custom(554, format!("5.6.0 {why}")),
        };
        match send_upstream(&up, &up.from, &self.rcpts, &message) {
            Ok(()) => Response::custom(250, "2.0.0 accepted by the upstream mail server".into()),
            Err(e) => {
                self.shared.logs.lifecycle(
                    app,
                    Level::Warn,
                    format!("host mail: {}", e.reason()),
                    json!({"event": "mail.relay_failed", "temporary": e.temporary()}),
                );
                if e.temporary() {
                    Response::custom(
                        451,
                        "4.4.1 the upstream mail server is unavailable; try again later".into(),
                    )
                } else {
                    Response::custom(
                        554,
                        "5.7.1 the upstream mail server rejected the message".into(),
                    )
                }
            }
        }
    }
}

impl Handler for Relay {
    fn mail(&mut self, _ip: IpAddr, _domain: &str, _from: &str) -> Response {
        if self.app.is_none() {
            return response::AUTHENTICATION_REQUIRED;
        }
        self.rcpts.clear();
        self.data.clear();
        self.overflow = false;
        response::OK
    }

    fn rcpt(&mut self, to: &str) -> Response {
        self.rcpts.push(to.to_owned());
        response::OK
    }

    fn data_start(&mut self, _: &str, _: &str, _: bool, _: &[String]) -> Response {
        self.data.clear();
        self.overflow = false;
        response::START_DATA
    }

    fn data(&mut self, buf: &[u8]) -> std::io::Result<()> {
        if self.data.len() + buf.len() > MAX_MESSAGE {
            self.overflow = true;
        } else if !self.overflow {
            self.data.extend_from_slice(buf);
        }
        Ok(())
    }

    fn data_end(&mut self) -> Response {
        let out = match self.app.clone() {
            Some(app) => self.deliver(&app),
            None => response::AUTHENTICATION_REQUIRED,
        };
        if out.code >= 400 {
            self.close.store(true, Ordering::Release);
        }
        self.rcpts.clear();
        self.data.clear();
        self.overflow = false;
        out
    }

    fn auth_plain(
        &mut self,
        authorization_id: &str,
        authentication_id: &str,
        password: &str,
    ) -> Response {
        let user = if authentication_id.is_empty() {
            authorization_id
        } else {
            authentication_id
        };
        self.authenticate(user, password)
    }

    fn auth_login(&mut self, username: &str, password: &str) -> Response {
        self.authenticate(username, password)
    }
}

// ------------------------------------------------------------------ message handling

/// Drop every header that names a sender and put the host address in a new From, labelled with
/// the app's sender name. The app cannot choose its address or its label.
pub fn rewrite_from(data: &[u8], name: &str, host_from: &str) -> Result<Vec<u8>, &'static str> {
    let split = data
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("message has no header block")?;
    let (head, body) = (&data[..split], &data[split..]);
    let mut out = Vec::with_capacity(data.len() + 96);
    out.extend_from_slice(format!("From: {}<{host_from}>\r\n", label(name)).as_bytes());
    // A physical line starting with space or tab continues the previous header field.
    let mut skipping = false;
    for line in head.split(|b| *b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if !line.first().is_some_and(|b| *b == b' ' || *b == b'\t') {
            let field = line
                .iter()
                .position(|b| *b == b':')
                .ok_or("malformed header")?;
            let field = String::from_utf8_lossy(&line[..field])
                .trim()
                .to_ascii_lowercase();
            skipping = matches!(
                field.as_str(),
                "from" | "sender" | "return-path" | "resent-from" | "resent-sender"
            );
        }
        if !skipping {
            out.extend_from_slice(line);
            out.extend_from_slice(b"\r\n");
        }
    }
    // `body` starts with the blank line that ended the header block.
    out.extend_from_slice(&body[2..]);
    Ok(out)
}

/// A display name for a From header, with its trailing space: plain, quoted or RFC 2047.
fn label(name: &str) -> String {
    if name.is_empty() {
        String::new()
    } else if name.chars().all(|c| c.is_ascii_alphanumeric() || c == ' ') {
        format!("{name} ")
    } else if name.is_ascii() {
        format!("\"{}\" ", name.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        let (mut words, mut chunk) = (Vec::new(), String::new());
        for c in name.chars() {
            if chunk.len() + c.len_utf8() > 30 {
                words.push(std::mem::take(&mut chunk));
            }
            chunk.push(c);
        }
        words.push(chunk);
        let words: Vec<String> = words
            .iter()
            .map(|w| format!("=?utf-8?B?{}?=", B64.encode(w)))
            .collect();
        format!("{} ", words.join("\r\n "))
    }
}

#[derive(Debug)]
pub enum SendError {
    Temporary(String),
    Permanent(String),
}
impl SendError {
    pub fn temporary(&self) -> bool {
        matches!(self, SendError::Temporary(_))
    }
    pub fn reason(&self) -> &str {
        match self {
            SendError::Temporary(r) | SendError::Permanent(r) => r,
        }
    }
}

/// One synchronous submission to the upstream. The result is the upstream's own answer.
pub fn send_upstream(
    up: &Upstream,
    from: &str,
    rcpts: &[String],
    message: &[u8],
) -> Result<(), SendError> {
    use lettre::{
        Address, SmtpTransport, Transport,
        address::Envelope,
        transport::smtp::{
            authentication::Credentials,
            client::{Tls as LTls, TlsParameters},
        },
    };
    let permanent = |why: &str| SendError::Permanent(why.into());
    let from: Address = from
        .parse()
        .map_err(|_| permanent("the host From address is invalid"))?;
    let to = rcpts
        .iter()
        .map(|r| r.parse::<Address>())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| permanent("a recipient address is invalid"))?;
    let envelope = Envelope::new(Some(from), to).map_err(|_| permanent("no valid recipient"))?;
    let params = TlsParameters::new(up.host.clone())
        .map_err(|_| SendError::Temporary("the upstream TLS settings could not be built".into()))?;
    let transport = SmtpTransport::builder_dangerous(&up.host)
        .port(up.port)
        .tls(if up.port == 465 {
            LTls::Wrapper(params)
        } else {
            LTls::Required(params)
        })
        .credentials(Credentials::new(up.username.clone(), up.password.clone()))
        .timeout(Some(UPSTREAM_TIMEOUT))
        .build();
    match transport.send_raw(&envelope, message) {
        Ok(_) => Ok(()),
        Err(e) if e.is_permanent() => {
            let code = e.status().map(|c| c.to_string()).unwrap_or_default();
            Err(SendError::Permanent(match code.as_str() {
                "535" | "534" | "530" => "the upstream rejected the account credentials".into(),
                c if !c.is_empty() => format!("the upstream rejected the message ({c})"),
                _ => "the upstream rejected the message".into(),
            }))
        }
        Err(e) if e.is_transient() => Err(SendError::Temporary(format!(
            "the upstream deferred the message ({})",
            e.status()
                .map(|c| c.to_string())
                .unwrap_or_else(|| "4xx".into())
        ))),
        Err(e) if e.is_tls() => Err(SendError::Temporary(
            "the upstream's TLS certificate or handshake failed".into(),
        )),
        Err(e) if e.is_timeout() => Err(SendError::Temporary("the upstream timed out".into())),
        Err(e) => {
            let chain = error_chain(&e);
            // The operator-visible message names the likely cause; the full chain goes to the log.
            eprintln!(
                "mail upstream: {}:{} send failed: {chain}",
                up.host, up.port
            );
            Err(SendError::Temporary(connect_reason(&chain, up.port)))
        }
    }
}

/// One plain-text message to `to`. `id` becomes the `Message-ID`, so a repeat can be recognised.
async fn send_text(
    up: Arc<Upstream>,
    to: Vec<String>,
    subject: &str,
    body: String,
    id: &str,
) -> Result<(), SendError> {
    use lettre::message::{
        Mailbox,
        header::{ContentType, MIME_VERSION_1_0},
    };
    let invalid = |_| SendError::Permanent("a mail address is invalid".into());
    let mailbox = |a: &str| a.parse().map(|a| Mailbox::new(None, a)).map_err(invalid);
    let domain = up.from.rsplit('@').next().unwrap_or("localhost");
    let mut message = lettre::Message::builder()
        .from(mailbox(&up.from)?)
        .subject(subject)
        .date_now()
        .message_id(Some(format!("<{id}@{domain}>")))
        .header(MIME_VERSION_1_0)
        .header(ContentType::TEXT_PLAIN);
    for a in &to {
        message = message.to(mailbox(a)?);
    }
    let message = message
        .body(body)
        .map_err(|_| SendError::Permanent("the message could not be built".into()))?
        .formatted();
    tokio::task::spawn_blocking(move || send_upstream(&up, &up.from, &to, &message))
        .await
        .unwrap_or_else(|_| Err(SendError::Permanent("the mail task failed".into())))
}

/// The error and its sources, joined. Holds no credentials: lettre never puts them in errors.
fn error_chain(e: &dyn std::error::Error) -> String {
    let mut out = e.to_string();
    let mut cur = e.source();
    while let Some(s) = cur {
        out.push_str(": ");
        out.push_str(&s.to_string());
        cur = s.source();
    }
    out
}

/// A plain-language cause for a failure that never reached an SMTP reply.
fn connect_reason(chain: &str, port: u16) -> String {
    let c = chain.to_ascii_lowercase();
    if c.contains("lookup address")
        || c.contains("name or service not known")
        || c.contains("name resolution")
        || c.contains("nodename nor servname")
        || c.contains("no address associated")
    {
        "the upstream host name could not be resolved (check the host)".into()
    } else if c.contains("refused") {
        format!("the upstream refused the connection on port {port} (check the host and port)")
    } else if c.contains("starttls") {
        format!(
            "the upstream does not offer STARTTLS on port {port} (use 587, or 465 for implicit TLS)"
        )
    } else if c.contains("reset") || c.contains("unexpected eof") || c.contains("broken pipe") {
        format!("the upstream closed the connection on port {port} (check the port and TLS mode)")
    } else if c.contains("unreachable") || c.contains("no route") {
        "the upstream mail server is unreachable from this host (check network or egress)".into()
    } else {
        "the upstream mail server could not be reached or did not complete the SMTP exchange (see the host log)".into()
    }
}

// ------------------------------------------------------------------ host account API

fn bad(field: &str, why: &str) -> ApiError {
    ApiError::validation(format!("{field}: {why}")).details(json!({"field": field}))
}

fn text(v: &Value, field: &str, max: usize) -> Result<String, ApiError> {
    let s = v.as_str().ok_or_else(|| bad(field, "must be a string"))?;
    if s.is_empty() || s.len() > max || s.chars().any(char::is_control) {
        return Err(bad(field, "is empty, too long or has control characters"));
    }
    Ok(s.to_owned())
}

fn host_name(host: &str, port: u16) -> Result<(), ApiError> {
    let loopback = host
        .parse::<IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or_else(|_| host.eq_ignore_ascii_case("localhost"));
    if loopback && port == RELAY_PORT {
        return Err(bad("host", "must not be the private relay itself"));
    }
    Ok(())
}

fn public(cfg: Option<&Upstream>) -> Value {
    match cfg {
        Some(c) => json!({"configured": true, "host": c.host, "port": c.port,
            "username": c.username, "from": c.from, "password_set": true}),
        None => json!({"configured": false, "host": null, "port": null, "username": null,
            "from": null, "password_set": false}),
    }
}

pub async fn get_host(p: &Arc<Platform>) -> Result<Value, ApiError> {
    let shared = p.mail.shared.clone();
    let loaded = p.db.run(move |c| shared.load_with(c)).await;
    Ok(public(
        loaded
            .map_err(|e| ApiError::internal("host mail", e))?
            .as_ref(),
    ))
}

pub async fn patch_host(p: &Arc<Platform>, body: Map<String, Value>) -> Result<Value, ApiError> {
    let p2 = p.clone();
    // Detached: a client disconnect must not leave the stored account and the live relay apart.
    tokio::spawn(async move { patch_host_inner(&p2, body).await })
        .await
        .map_err(|e| ApiError::internal("host mail task", e))?
}

async fn patch_host_inner(p: &Arc<Platform>, body: Map<String, Value>) -> Result<Value, ApiError> {
    if let Some(k) = body
        .keys()
        .find(|k| !["host", "port", "username", "password", "from"].contains(&k.as_str()))
    {
        return Err(bad(k, "is not a host mail field"));
    }
    let shared = p.mail.shared.clone();
    let current = {
        let shared = shared.clone();
        p.db.run(move |c| shared.load_with(c)).await
    }
    .map_err(|e| ApiError::internal("host mail", e))?;
    // Later saves may omit unchanged fields, the password included.
    let field = |name: &str, max: usize, old: Option<&String>| match body.get(name) {
        Some(v) => text(v, name, max),
        None => old.cloned().ok_or_else(|| bad(name, "is required")),
    };
    let port = match body.get("port") {
        Some(v) => v
            .as_u64()
            .filter(|p| (1..=65535).contains(p))
            .ok_or_else(|| bad("port", "must be between 1 and 65535"))? as u16,
        None => current.as_ref().map_or(587, |c| c.port),
    };
    let next = Upstream {
        host: field("host", 253, current.as_ref().map(|c| &c.host))?,
        port,
        username: field("username", 256, current.as_ref().map(|c| &c.username))?,
        password: field("password", 512, current.as_ref().map(|c| &c.password))?,
        from: field("from", 254, current.as_ref().map(|c| &c.from))?,
    };
    host_name(&next.host, port)?;
    crate::validate::email(&next.from).map_err(|e| bad("from", &e))?;
    if current.as_ref() == Some(&next) {
        return Ok(public(Some(&next)));
    }
    let sealed = p
        .crypto
        .seal(&serde_json::to_vec(&next).expect("upstream json"), AAD);
    p.db.run(move |c| {
        c.execute(
            "INSERT INTO host_mail(singleton,sealed) VALUES(1,?1)
             ON CONFLICT(singleton) DO UPDATE SET sealed=?1",
            [sealed],
        )
    })
    .await?;
    *shared.upstream.write().expect("mail") = Some(Arc::new(next.clone()));
    p.mail.listen().map_err(|e| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "mail_relay_unavailable",
            format!("the private relay could not open its port ({e})"),
        )
    })?;
    Ok(public(Some(&next)))
}

pub async fn test_host(p: &Arc<Platform>, to: &str) -> Result<Value, ApiError> {
    let to = text(&json!(to), "to", 254)?;
    crate::validate::email(&to).map_err(|e| bad("to", &e))?;
    let cfg = p
        .mail
        .shared
        .upstream
        .read()
        .expect("mail")
        .clone()
        .ok_or_else(not_configured)?;
    let result = send_text(
        cfg,
        vec![to],
        "Test email",
        "This test message confirms that host mail can reach its upstream mail server.".into(),
        &crypto::random_hex::<12>(),
    )
    .await;
    match result {
        Ok(()) => Ok(json!({"sent": true})),
        Err(e) => Err(ApiError::new(
            if e.temporary() {
                StatusCode::SERVICE_UNAVAILABLE
            } else {
                StatusCode::BAD_GATEWAY
            },
            "mail_upstream_failed",
            format!("the test email was not sent: {}", e.reason()),
        )),
    }
}

fn not_configured() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "mail_not_configured",
        "host mail is not configured",
    )
}

// ------------------------------------------------------------------ per-app opt-in

pub async fn get_app(p: &Arc<Platform>, id: &str) -> Result<Value, ApiError> {
    p.app_row(id).await?;
    let idc = id.to_owned();
    let name: Option<String> =
        p.db.run(move |c| {
            c.query_row(
                "SELECT sender_name FROM app_mail WHERE app_id = ?1",
                [idc],
                |r| r.get(0),
            )
            .optional()
        })
        .await?;
    let from = p
        .mail
        .shared
        .upstream
        .read()
        .expect("mail")
        .as_ref()
        .map(|u| u.from.clone());
    Ok(json!({"use_host_mail": name.is_some(), "sender_name": name, "host_from": from}))
}

pub async fn put_app(
    p: &Arc<Platform>,
    id: &str,
    caller: &Caller,
    body: Map<String, Value>,
) -> Result<Value, ApiError> {
    if let Some(k) = body
        .keys()
        .find(|k| !["use_host_mail", "sender_name"].contains(&k.as_str()))
    {
        return Err(bad(k, "is not an app mail field"));
    }
    let enable = body
        .get("use_host_mail")
        .and_then(Value::as_bool)
        .ok_or_else(|| bad("use_host_mail", "must be true or false"))?;
    let name = match body.get("sender_name") {
        None | Some(Value::Null) => id.to_owned(),
        Some(v) => text(v, "sender_name", 64)?,
    };
    let (p2, id2, caller2) = (p.clone(), id.to_owned(), caller.clone());
    // Detached: once PocketBase's settings change, the stored state must follow.
    tokio::spawn(async move {
        if enable {
            enable_app(&p2, &id2, &caller2, name).await
        } else {
            disable_app(&p2, &id2, &caller2).await
        }
    })
    .await
    .map_err(|e| ApiError::internal("app mail task", e))??;
    get_app(p, id).await
}

/// D110: end the relay's access for the app in memory (the row goes with the access change).
pub(crate) fn drop_access(p: &Platform, id: &str) {
    set_access(p, id, false);
}

fn set_access(p: &Platform, id: &str, on: bool) {
    if let Some(rt) = p.existing_runtime(id) {
        rt.mail_relay.store(on, Ordering::Release);
    }
}

async fn forget(p: &Platform, id: &str) -> Result<(), ApiError> {
    set_access(p, id, false);
    let idc = id.to_owned();
    p.db.run(move |c| c.execute("DELETE FROM app_mail WHERE app_id=?1", [idc]))
        .await?;
    Ok(())
}

/// Take over the app's mail: its stock SMTP and sender settings are replaced (not kept) with
/// the relay, a fresh per-app credential and the host From address.
async fn enable_app(
    p: &Arc<Platform>,
    id: &str,
    caller: &Caller,
    name: String,
) -> Result<(), ApiError> {
    delegated::require_access(p, id).await?;
    let from = p
        .mail
        .shared
        .upstream
        .read()
        .expect("mail")
        .as_ref()
        .map(|u| u.from.clone())
        .ok_or_else(not_configured)?;
    let (p2, idc) = (p.clone(), id.to_owned());
    delegated::settings_session(p, id, caller, |s| async move {
        let secret = Zeroizing::new(crypto::random_hex::<24>());
        let (h, n, i) = (hash(&secret), name.clone(), idc.clone());
        p2.db
            .run(move |c| {
                c.execute(
                    "INSERT INTO app_mail(app_id,credential_hash,sender_name) VALUES(?1,?2,?3)
                     ON CONFLICT(app_id) DO UPDATE SET credential_hash=?2, sender_name=?3",
                    params![i, h, n],
                )
            })
            .await?;
        let body = json!({
            "smtp": {"enabled": true, "host": "127.0.0.1", "port": RELAY_PORT, "username": idc,
                "password": secret.as_str(), "authMethod": "PLAIN", "tls": false, "localName": ""},
            "meta": {"senderName": name, "senderAddress": from},
        });
        if let Err(e) = s.call(Method::PATCH, "/api/settings", Some(body)).await {
            forget(&p2, &idc).await?;
            return Err(e);
        }
        set_access(&p2, &idc, true);
        p2.logs.lifecycle(
            &idc,
            Level::Info,
            "app now sends mail through host mail".into(),
            json!({"event": "mail.enabled"}),
        );
        Ok(())
    })
    .await
}

/// Turn the app's mail off: the relay credential goes first, so access ends even if the app
/// cannot be reached to clear its SMTP settings.
pub(crate) async fn disable_app(
    p: &Arc<Platform>,
    id: &str,
    caller: &Caller,
) -> Result<(), ApiError> {
    forget(p, id).await?;
    // D110: with managed access off nothing can reach the app's settings; the credential is
    // already gone, which is all host mail owes the app.
    if delegated::require_access(p, id).await.is_err() {
        return Ok(());
    }
    delegated::settings_session(p, id, caller, |s| async move {
        let off = json!({"smtp": {"enabled": false, "host": "", "username": "", "password": ""}});
        s.call(Method::PATCH, "/api/settings", Some(off)).await?;
        Ok(())
    })
    .await?;
    p.logs.lifecycle(
        id,
        Level::Info,
        "app no longer sends mail through host mail".into(),
        json!({"event": "mail.disabled"}),
    );
    Ok(())
}

/// D111: clear the app's SMTP settings as part of removing managed access (the relay
/// credential is already revoked). Custom SMTP is only cleared when host mail was on.
pub(crate) async fn clear_smtp_for_removal(
    p: &Arc<Platform>,
    id: &str,
    caller: &Caller,
) -> Result<(), ApiError> {
    delegated::removal_session(p, id, caller, |s| async move {
        let off = json!({"smtp": {"enabled": false, "host": "", "username": "", "password": ""}});
        s.call(Method::PATCH, "/api/settings", Some(off)).await?;
        Ok(())
    })
    .await?;
    p.logs.lifecycle(
        id,
        Level::Info,
        "app no longer sends mail through host mail".into(),
        json!({"event": "mail.disabled"}),
    );
    Ok(())
}

/// Whether the app is opted in (read at worker start for the egress broker).
pub fn enabled(c: &rusqlite::Connection, id: &str) -> rusqlite::Result<bool> {
    c.query_row("SELECT 1 FROM app_mail WHERE app_id = ?1", [id], |_| Ok(()))
        .optional()
        .map(|r| r.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: &str = "mail@example.org";

    fn rewritten(msg: &str, name: &str) -> Result<String, &'static str> {
        rewrite_from(msg.as_bytes(), name, HOST).map(|v| String::from_utf8(v).unwrap())
    }

    #[test]
    fn every_sender_header_is_replaced_by_the_host_address_and_the_apps_name() {
        let out = rewritten(
            "From: \"Mallory\" <ceo@evil.test>\r\n  <x@y.z>\r\nTo: a@b.c\r\nSender: x@y.z\r\nReturn-Path: <q@r.s>\r\nSubject: Hi\r\n\r\nbody\r\n",
            "Alpha",
        )
        .unwrap();
        assert_eq!(
            out,
            "From: Alpha <mail@example.org>\r\nTo: a@b.c\r\nSubject: Hi\r\n\r\nbody\r\n"
        );
    }

    #[test]
    fn a_message_without_a_from_gets_one_and_a_bare_one_is_labelled() {
        assert_eq!(
            rewritten("Subject: S\r\n\r\nx", "").unwrap(),
            "From: <mail@example.org>\r\nSubject: S\r\n\r\nx"
        );
        assert!(rewritten("Subject: S\r\nno blank line", "A").is_err());
    }

    #[test]
    fn names_are_quoted_or_encoded_and_cannot_break_out_of_the_header() {
        assert_eq!(label("Acme, Inc."), "\"Acme, Inc.\" ");
        assert_eq!(label("a\"b\\c"), "\"a\\\"b\\\\c\" ");
        let encoded = label("Café ☕ Zoë's very long sender name here");
        assert!(encoded.starts_with("=?utf-8?B?") && encoded.contains("\r\n =?utf-8?B?"));
        assert!(encoded.lines().all(|l| l.trim().len() <= 75));
    }

    #[test]
    fn the_relay_cannot_be_its_own_upstream() {
        for h in ["localhost", "127.0.0.1", "::1"] {
            assert!(host_name(h, RELAY_PORT).is_err(), "{h}");
            assert!(host_name(h, 2526).is_ok(), "{h}");
        }
        assert!(host_name("smtp.example.org", RELAY_PORT).is_ok());
    }
}

#[cfg(test)]
mod reason_tests {
    use super::connect_reason;

    #[test]
    fn causes_are_named() {
        assert!(
            connect_reason(
                "Connection error: failed to lookup address information: Name or service not known",
                587
            )
            .contains("resolved")
        );
        assert!(
            connect_reason("Connection refused (os error 111)", 25)
                .contains("refused the connection on port 25")
        );
        assert!(
            connect_reason(
                "Connection error: STARTTLS is not supported on this server",
                25
            )
            .contains("STARTTLS")
        );
        assert!(connect_reason("Connection reset by peer", 465).contains("closed the connection"));
        assert!(connect_reason("something odd", 587).contains("host log"));
    }
}
