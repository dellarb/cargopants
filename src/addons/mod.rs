//! Trusted add-ons (D94): first-party worker programs bundled with the image that an
//! operator can switch on per app.
//!
//! Every add-on is one built-in registration in [`CATALOGUE`]: an ID, an API version, its named
//! operations with their output types, and its limits. There is no upload, no installer and no
//! way to run any other program: an app can only name a registered add-on and operation, send
//! document bytes and typed options, and receive typed data or bounded binary output.
//!
//! An app reaches the platform through the *private channel*: a `connect(2)` to a fixed,
//! otherwise unroutable address ([`crate::egress::ADDON_CHANNEL`], published to the app as
//! `PLATFORM_ADDON_URL`) which the app's own socket broker answers with a socketpair whose
//! other end is served here. The caller's identity is the broker that accepted the call, never
//! anything the app sends. The grant is the reserved app setting `PLATFORM_ADDON_<ID>` (`off`
//! by default, `on` to grant), read on every call, so revocation blocks the next call.
//!
//! Each call runs one fresh isolated worker ([`runner`]); there is no queue and no warm pool.

mod channel;
mod runner;

pub use channel::{Peer, opener};
pub use runner::Runner;

use crate::{db::Db, error::ApiError, naming, platform::Paths};
use axum::http::StatusCode;
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc, time::Duration};

/// The private channel's address as the launcher publishes it (`ADDON_CHANNEL_URL` in
/// `launcher/launcher.c`); a unit test keeps the two in step.
pub const CHANNEL_URL: &str = "http://127.255.255.254";
/// The app-visible name of that URL.
pub const URL_ENV: &str = "PLATFORM_ADDON_URL";
/// The private API's version prefix.
pub const API_PREFIX: &str = "/v1";
/// Directory of the bundled add-ons, relative to `libexec` (`/usr/local/libexec/addons`).
pub const BUNDLE_DIR: &str = "addons";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Output {
    /// `application/json`.
    Json,
    /// `image/png`.
    Png,
    /// Bytes of the document's own data, always served inert (`application/octet-stream`, or the
    /// image's stored encoding for `images.extract` with `format: "original"`).
    Bytes,
}
impl Output {
    pub fn describe(self) -> &'static str {
        match self {
            Output::Json => "application/json",
            Output::Png => "image/png",
            Output::Bytes => "application/octet-stream",
        }
    }
}

pub struct Operation {
    pub name: &'static str,
    pub summary: &'static str,
    /// The kind of result; a worker may answer a `Bytes` operation with a more specific inert type.
    pub output: Output,
    /// Wall-clock budget for the worker (an operator may only lower it, see [`Limits::scaled`]).
    pub timeout_secs: u64,
}

/// What one call may cost. Sent to the worker, which enforces the same numbers.
#[derive(Clone, Debug)]
pub struct Limits {
    pub max_input_bytes: usize,
    pub max_output_bytes: usize,
    pub max_document_pages: usize,
    pub max_pages_per_call: usize,
    pub max_pixels: u64,
    pub max_dimension: u32,
    pub max_nodes: usize,
    pub max_coordinate_chars: usize,
    /// Address-space bound for the worker process.
    pub memory_bytes: u64,
    /// Calls running at once, across every app.
    pub max_concurrency: usize,
}
impl Limits {
    pub fn to_worker(&self) -> Value {
        json!({
            "max_input_bytes": self.max_input_bytes,
            "max_output_bytes": self.max_output_bytes,
            "max_document_pages": self.max_document_pages,
            "max_pages_per_call": self.max_pages_per_call,
            "max_pixels": self.max_pixels,
            "max_dimension": self.max_dimension,
            "max_nodes": self.max_nodes,
            "max_coordinate_chars": self.max_coordinate_chars,
        })
    }
    pub fn describe(&self) -> Value {
        json!({
            "max_input_bytes": self.max_input_bytes,
            "max_output_bytes": self.max_output_bytes,
            "max_document_pages": self.max_document_pages,
            "max_pages_per_call": self.max_pages_per_call,
            "max_pixels": self.max_pixels,
            "max_dimension": self.max_dimension,
            "max_nodes": self.max_nodes,
            "max_coordinate_chars": self.max_coordinate_chars,
            "memory_bytes": self.memory_bytes,
            "max_concurrency": self.max_concurrency,
        })
    }
}

pub struct Addon {
    /// The add-on's ID, as used in the private API and (upper-cased) in its grant setting.
    pub id: &'static str,
    pub name: &'static str,
    pub summary: &'static str,
    pub api_version: u32,
    /// Subdirectory of the bundle and the worker executable inside it.
    pub dir: &'static str,
    pub worker: &'static str,
    pub limits: Limits,
    pub operations: &'static [Operation],
}
impl Addon {
    /// The reserved app setting that grants this add-on: `PLATFORM_ADDON_PDF_READER`.
    pub fn setting(&self) -> String {
        setting_name(self.id)
    }
    pub fn operation(&self, name: &str) -> Option<&'static Operation> {
        self.operations.iter().find(|o| o.name == name)
    }
    pub fn describe(&self, granted: Option<bool>) -> Value {
        let mut v = json!({
            "id": self.id,
            "name": self.name,
            "summary": self.summary,
            "api_version": self.api_version,
            "setting": self.setting(),
            "limits": self.limits.describe(),
            "operations": self.operations.iter().map(|o| json!({
                "name": o.name,
                "summary": o.summary,
                "output": o.output.describe(),
                "timeout_seconds": o.timeout_secs,
            })).collect::<Vec<_>>(),
        });
        if let Some(g) = granted {
            v["granted"] = json!(g);
        }
        v
    }
}

pub fn setting_name(id: &str) -> String {
    format!(
        "{}ADDON_{}",
        naming::RESERVED_VAR_PREFIX,
        id.to_ascii_uppercase().replace('-', "_")
    )
}

const fn op(
    name: &'static str,
    summary: &'static str,
    output: Output,
    timeout_secs: u64,
) -> Operation {
    Operation {
        name,
        summary,
        output,
        timeout_secs,
    }
}

const PDF_OPERATIONS: &[Operation] = &[
    op(
        "document.info",
        "Page count, version, metadata, permissions and feature flags",
        Output::Json,
        10,
    ),
    op(
        "pages.info",
        "Per-page size, rotation, label, boxes and counts",
        Output::Json,
        10,
    ),
    op(
        "text.extract",
        "Text by page, range or region, optionally with word or character boxes",
        Output::Json,
        20,
    ),
    op(
        "text.search",
        "Search text, with match positions",
        Output::Json,
        20,
    ),
    op("render.page", "A page or region as a PNG", Output::Png, 30),
    op("render.thumbnail", "A small page PNG", Output::Png, 20),
    op("images.list", "Embedded images per page", Output::Json, 20),
    op(
        "images.extract",
        "One embedded image as a PNG or its stored bytes",
        Output::Bytes,
        30,
    ),
    op(
        "outline.list",
        "Bookmarks and their destinations",
        Output::Json,
        10,
    ),
    op(
        "links.list",
        "Link annotations and URLs found in text (described, never followed)",
        Output::Json,
        20,
    ),
    op(
        "structure.get",
        "The tagged structure tree",
        Output::Json,
        20,
    ),
    op(
        "annotations.list",
        "Annotations and their text",
        Output::Json,
        20,
    ),
    op(
        "forms.get",
        "Form fields and their current values",
        Output::Json,
        20,
    ),
    op("attachments.list", "Embedded files", Output::Json, 20),
    op(
        "attachments.extract",
        "One embedded file as inert bytes",
        Output::Bytes,
        30,
    ),
    op(
        "signatures.list",
        "Signature details (never verified)",
        Output::Json,
        10,
    ),
];

const MIB: usize = 1024 * 1024;

pub static CATALOGUE: &[Addon] = &[Addon {
    id: "pdf-reader",
    name: "PDF Reader",
    summary: "Read-only PDF access on PDFium: info, text, search, rendering, images, structure, forms, attachments and signature details",
    api_version: 1,
    dir: "pdf-reader",
    worker: "pdf-reader-worker",
    limits: Limits {
        max_input_bytes: 32 * MIB,
        max_output_bytes: 16 * MIB,
        max_document_pages: 5000,
        max_pages_per_call: 100,
        max_pixels: 16 * 1024 * 1024,
        max_dimension: 8192,
        max_nodes: 20_000,
        max_coordinate_chars: 50_000,
        memory_bytes: 1536 * MIB as u64,
        max_concurrency: 2,
    },
    operations: PDF_OPERATIONS,
}];

/// The add-on a reserved setting name grants, if it is one.
pub fn grant_for(setting: &str) -> Option<&'static Addon> {
    CATALOGUE.iter().find(|a| a.setting() == setting)
}

pub fn find(id: &str) -> Option<&'static Addon> {
    CATALOGUE.iter().find(|a| a.id == id)
}

/// Everything a call can come back with other than its result.
#[derive(Debug)]
pub enum CallError {
    Denied,
    UnknownAddon,
    UnsupportedOperation,
    /// The request is malformed (multipart shape, options).
    Malformed(String),
    TooLarge(&'static str),
    /// A refusal from the worker, with its stable code.
    Worker {
        code: String,
        message: String,
    },
    Timeout,
    Busy,
    /// The worker could not be started in isolation: fails closed, nothing ran.
    Unavailable(String),
    /// The worker died or produced an invalid answer.
    Failed(String),
    UploadTimeout,
}

impl CallError {
    pub fn into_api(self) -> ApiError {
        use CallError::*;
        let e = |s: StatusCode, c: &'static str, m: String| ApiError::new(s, c, m);
        match self {
            Denied => e(
                StatusCode::FORBIDDEN,
                "addon_not_granted",
                "this add-on is not enabled for this app; the operator enables it in the app's settings".into(),
            ),
            UnknownAddon => e(StatusCode::NOT_FOUND, "unknown_addon", "no such add-on".into()),
            UnsupportedOperation => e(
                StatusCode::NOT_FOUND,
                "unsupported_operation",
                "this add-on has no such operation".into(),
            ),
            Malformed(m) => e(StatusCode::BAD_REQUEST, "malformed_input", m),
            TooLarge(what) => e(
                StatusCode::PAYLOAD_TOO_LARGE,
                "input_too_large",
                format!("the {what} exceeds its limit"),
            ),
            Worker { code, message } => {
                let (status, code) = match code.as_str() {
                    "invalid_options" => (StatusCode::BAD_REQUEST, "invalid_options"),
                    "unsupported_operation" => (StatusCode::NOT_FOUND, "unsupported_operation"),
                    "malformed_document" => (StatusCode::UNPROCESSABLE_ENTITY, "malformed_document"),
                    "encrypted_document" => (StatusCode::UNPROCESSABLE_ENTITY, "encrypted_document"),
                    "page_out_of_range" => (StatusCode::UNPROCESSABLE_ENTITY, "page_out_of_range"),
                    "not_found" => (StatusCode::NOT_FOUND, "not_found"),
                    "limit_exceeded" => (StatusCode::UNPROCESSABLE_ENTITY, "limit_exceeded"),
                    "malformed_request" => (StatusCode::BAD_REQUEST, "malformed_input"),
                    _ => (StatusCode::BAD_GATEWAY, "worker_failed"),
                };
                e(status, code, message)
            }
            Timeout => e(
                StatusCode::GATEWAY_TIMEOUT,
                "timeout",
                "the operation did not finish within its time limit and was stopped".into(),
            ),
            Busy => e(
                StatusCode::TOO_MANY_REQUESTS,
                "busy",
                "add-on calls are at their concurrency limit; retry shortly".into(),
            )
            .header("retry-after", "1"),
            Unavailable(m) => e(StatusCode::SERVICE_UNAVAILABLE, "addon_unavailable", m),
            Failed(m) => e(StatusCode::BAD_GATEWAY, "worker_failed", m),
            UploadTimeout => e(
                StatusCode::REQUEST_TIMEOUT,
                "request_timeout",
                "the request body was not received in time".into(),
            ),
        }
    }
}

/// The add-on service: grants, concurrency and the runner. One per gateway.
pub struct Addons {
    pub db: Db,
    pub runner: Runner,
    /// Operator-lowered wall-clock cap for every operation.
    pub timeout_cap: Option<Duration>,
    /// Each call is recorded as a lifecycle entry in the calling app's log (D94).
    pub logs: Arc<crate::logs::LogStore>,
    channel: channel::Channel,
}

impl Addons {
    /// The service and the receiving end of its private channel; [`Addons::serve`] starts it.
    pub fn new(
        db: Db,
        data: PathBuf,
        bundle: PathBuf,
        launcher: PathBuf,
        isolation: crate::isolation::Isolation,
        timeout_cap: Option<Duration>,
        logs: Arc<crate::logs::LogStore>,
    ) -> (Arc<Addons>, channel::Receiver) {
        let (channel, rx) = channel::Channel::new();
        (
            Arc::new(Addons {
                db,
                runner: Runner::new(data, bundle, launcher, isolation),
                timeout_cap,
                logs,
                channel,
            }),
            rx,
        )
    }

    /// Serve the private channel on the running runtime.
    pub fn serve(self: &Arc<Self>, rx: channel::Receiver) {
        channel::serve(self.clone(), rx);
    }

    /// Whether `app` has been granted `addon` (the setting is exactly `on`).
    pub fn granted(&self, app: &str, addon: &Addon) -> bool {
        let name = addon.setting();
        self.db
            .with(|c| crate::db::get_variable(c, app, &name))
            .ok()
            .flatten()
            .as_deref()
            == Some("on")
    }

    pub fn operation_timeout(&self, op: &Operation) -> Duration {
        let own = Duration::from_secs(op.timeout_secs);
        self.timeout_cap.map_or(own, |cap| cap.min(own))
    }
}

/// The paths the service needs from the platform's own layout.
pub fn bundle_dir(paths: &Paths) -> PathBuf {
    paths.addons.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_grant_setting_is_the_upper_cased_id() {
        assert_eq!(setting_name("pdf-reader"), "PLATFORM_ADDON_PDF_READER");
        assert_eq!(
            find("pdf-reader").unwrap().setting(),
            "PLATFORM_ADDON_PDF_READER"
        );
    }

    #[test]
    fn registrations_are_consistent() {
        let mut ids = std::collections::HashSet::new();
        for a in CATALOGUE {
            assert!(ids.insert(a.id), "duplicate add-on id");
            assert!(a.id.chars().all(|c| c.is_ascii_lowercase() || c == '-'));
            let mut names = std::collections::HashSet::new();
            for o in a.operations {
                assert!(names.insert(o.name), "duplicate operation");
                assert!(o.timeout_secs >= 1);
            }
            assert!(a.limits.max_concurrency >= 1);
        }
    }

    #[test]
    fn the_launcher_publishes_the_same_channel_url() {
        let src = include_str!("../../launcher/launcher.c");
        assert!(src.contains(&format!("#define ADDON_CHANNEL_URL \"{CHANNEL_URL}\"")));
        assert!(src.contains(&format!("\"{URL_ENV}\"")));
        let addr = crate::egress::ADDON_CHANNEL;
        assert_eq!(CHANNEL_URL, format!("http://{}", addr.ip()));
        assert_eq!(addr.port(), 80);
    }

    #[test]
    fn worker_refusals_map_to_stable_statuses() {
        let status = |code: &str| {
            CallError::Worker {
                code: code.into(),
                message: "m".into(),
            }
            .into_api()
            .status
        };
        assert_eq!(
            status("malformed_document"),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(status("limit_exceeded"), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(status("invalid_options"), StatusCode::BAD_REQUEST);
        assert_eq!(status("internal"), StatusCode::BAD_GATEWAY);
        assert_eq!(
            CallError::Timeout.into_api().status,
            StatusCode::GATEWAY_TIMEOUT
        );
        assert_eq!(CallError::Denied.into_api().status, StatusCode::FORBIDDEN);
    }
}
