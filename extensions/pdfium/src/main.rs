//! PDFium worker: one document, one operation, one process.
//!
//! Protocol (stdin -> stdout, nothing else is read or written; stderr carries no document
//! content): the request is a big-endian `u32` header length, a JSON header
//! `{"operation", "options", "limits"}` and then the document bytes up to end of input. The
//! response is a big-endian `u32` header length, a JSON header and the payload bytes:
//! `{"ok":true,"content_type":..,"meta":{..}}` + payload, or `{"ok":false,"error":{..}}`.
//!
//! The worker is passive by construction: it opens the document from memory, reads, renders and
//! returns inert data. It never saves, edits, runs document scripts or form actions, follows a
//! link, opens an attachment or touches the file system or network (the launcher also forbids
//! all of that).

mod api;
mod ops;

use serde::Deserialize;
use serde_json::{json, Value};
use std::io::{Read, Write};

/// What one call may cost. The gateway sends its registered limits; every one is enforced here
/// as well so a misbehaving caller of the worker alone cannot exceed them.
#[derive(Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub max_input_bytes: usize,
    pub max_output_bytes: usize,
    pub max_document_pages: usize,
    pub max_pages_per_call: usize,
    pub max_pixels: u64,
    pub max_dimension: u32,
    pub max_nodes: usize,
    pub max_coordinate_chars: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    operation: String,
    #[serde(default)]
    options: Value,
    limits: Limits,
    /// The extension the gateway addressed (D101). Additive: older workers ignored it, this one
    /// accepts it for the shared header shape and does not need it.
    #[serde(default)]
    #[allow(dead_code)]
    extension: Option<String>,
}

/// A refusal with a stable code. The message never contains document content.
#[derive(Debug)]
pub struct Fail {
    pub code: &'static str,
    pub message: String,
}
impl Fail {
    pub fn new(code: &'static str, message: impl Into<String>) -> Fail {
        Fail {
            code,
            message: message.into(),
        }
    }
    pub fn options(message: impl Into<String>) -> Fail {
        Fail::new("invalid_options", message)
    }
    pub fn limit(message: impl Into<String>) -> Fail {
        Fail::new("limit_exceeded", message)
    }
}

/// What an operation returns.
pub struct Output {
    pub content_type: &'static str,
    pub meta: Value,
    pub body: Vec<u8>,
}
impl Output {
    pub fn json(value: Value) -> Output {
        Output {
            content_type: "application/json",
            meta: Value::Null,
            body: serde_json::to_vec(&value).unwrap_or_default(),
        }
    }
}

fn read_exact_limited(input: &mut impl Read, max: usize) -> Result<Vec<u8>, Fail> {
    let mut data = Vec::new();
    input
        .take(max as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| Fail::new("internal", "reading the request failed"))?;
    if data.len() > max {
        return Err(Fail::limit("the document is larger than the input limit"));
    }
    Ok(data)
}

fn run() -> Result<Output, Fail> {
    let mut stdin = std::io::stdin().lock();
    let mut len = [0u8; 4];
    stdin
        .read_exact(&mut len)
        .map_err(|_| Fail::new("malformed_request", "missing request header"))?;
    let len = u32::from_be_bytes(len) as usize;
    if len == 0 || len > 64 * 1024 {
        return Err(Fail::new(
            "malformed_request",
            "invalid request header length",
        ));
    }
    let mut header = vec![0u8; len];
    stdin
        .read_exact(&mut header)
        .map_err(|_| Fail::new("malformed_request", "truncated request header"))?;
    let request: Request = serde_json::from_slice(&header)
        .map_err(|_| Fail::new("malformed_request", "the request header is not valid"))?;
    let document = read_exact_limited(&mut stdin, request.limits.max_input_bytes)?;
    drop(stdin);
    if document.is_empty() {
        return Err(Fail::new("malformed_document", "the document is empty"));
    }
    let out = ops::run(
        &request.operation,
        request.options,
        document,
        &request.limits,
    )?;
    if out.body.len() > request.limits.max_output_bytes {
        return Err(Fail::limit("the result is larger than the output limit"));
    }
    Ok(out)
}

fn respond(result: Result<Output, Fail>) {
    let (header, body) = match result {
        Ok(o) => (
            json!({"ok": true, "content_type": o.content_type, "meta": o.meta}),
            o.body,
        ),
        Err(f) => (
            json!({"ok": false, "error": {"code": f.code, "message": f.message}}),
            Vec::new(),
        ),
    };
    let header = serde_json::to_vec(&header).unwrap_or_default();
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(&(header.len() as u32).to_be_bytes());
    let _ = out.write_all(&header);
    let _ = out.write_all(&body);
    let _ = out.flush();
}

fn main() {
    let result = std::panic::catch_unwind(run)
        .unwrap_or_else(|_| Err(Fail::new("internal", "the worker failed")));
    respond(result);
}
