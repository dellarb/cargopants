//! Mail Parser worker: one email message, one operation, one process.
//!
//! Protocol (stdin -> stdout, nothing else is read or written; stderr carries no message
//! content): the request is a big-endian `u32` header length, a JSON header
//! `{"operation", "options", "limits"}` and then the message bytes up to end of input. The
//! response is a big-endian `u32` header length, a JSON header and the payload bytes:
//! `{"ok":true,"content_type":..,"meta":{..}}` + payload, or `{"ok":false,"error":{..}}`.
//!
//! The worker is passive by construction: the message arrives as bytes and is parsed from
//! memory, never from a file; it is read and returned as inert data. HTML is untrusted data:
//! nothing is rendered or executed, and no link, image or external resource described in a
//! message is ever fetched. Signatures are never verified and senders are never
//! authenticated or classified. Every registered limit is re-checked here as well as in the
//! gateway and the launcher.

pub mod ops;

use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{Read, Write};

/// What one call may cost. The gateway sends its registered limits; every one is enforced here
/// as well so a misbehaving caller of the worker alone cannot exceed them.
#[derive(Deserialize, serde::Serialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub max_input_bytes: usize,
    pub max_output_bytes: usize,
    /// Deepest multipart (and nested-message) nesting walked.
    pub max_mime_depth: usize,
    /// MIME parts (and nested message parts) one message may hold.
    pub max_mime_parts: usize,
    /// Header fields one MIME part may hold.
    pub max_headers_per_part: usize,
    /// Bytes of all header fields of one MIME part.
    pub max_header_bytes: usize,
    /// Attachments and inline parts listed and returned.
    pub max_attachments: usize,
    /// Decoded size of one attachment.
    pub max_attachment_bytes: usize,
    /// Total decoded attachment bytes one call returns (all attachments).
    pub max_attachments_total_bytes: usize,
    /// Depth of embedded message/rfc822 messages.
    pub max_message_depth: usize,
    /// Characters of body text (plain and HTML together) one result carries.
    pub max_text_chars: usize,
    /// Characters of any single header value a result carries.
    pub max_header_value_chars: usize,
    /// Characters of all headers and metadata text one result carries.
    pub max_metadata_chars: usize,
    /// Attachment descriptors (and embedded-message descriptors) one result lists.
    pub max_listed: usize,
    /// Bytes of one extracted attachment a binary reply may carry.
    pub max_attachment_output_bytes: usize,
}

/// A refusal with a stable code. The message never contains message content.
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

/// Parse one operation's options. Strict: an unknown field or a wrong type is refused with
/// `invalid_options`, and serde's message names the field, never the message.
pub fn opts<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, Fail> {
    serde_json::from_value(value).map_err(|e| {
        let message: String = format!("invalid options: {e}").chars().take(300).collect();
        Fail::options(message)
    })
}

/// What an operation returns.
#[derive(Debug)]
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
    pub fn bytes(content_type: &'static str, meta: Value, body: Vec<u8>) -> Output {
        Output {
            content_type,
            meta,
            body,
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
        return Err(Fail::limit("the message is larger than the input limit"));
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
        return Err(Fail::new("malformed_document", "the message is empty"));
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

/// Read one request from stdin, run it and write the answer to stdout. The process's whole
/// job: called once from `main`.
pub fn main_entry() {
    let result = std::panic::catch_unwind(run)
        .unwrap_or_else(|_| Err(Fail::new("internal", "the worker failed")));
    respond(result);
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn limits() -> Limits {
        Limits {
            max_input_bytes: 50 << 20,
            max_output_bytes: 50 << 20,
            max_mime_depth: 20,
            max_mime_parts: 2000,
            max_headers_per_part: 1000,
            max_header_bytes: 256 << 10,
            max_attachments: 200,
            max_attachment_bytes: 32 << 20,
            max_attachments_total_bytes: 64 << 20,
            max_message_depth: 4,
            max_text_chars: 4 << 20,
            max_header_value_chars: 64 << 10,
            max_metadata_chars: 256 << 10,
            max_listed: 1000,
            max_attachment_output_bytes: 32 << 20,
        }
    }

    #[test]
    fn limits_describe_the_registered_names() {
        let v = serde_json::to_value(limits()).unwrap();
        let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "max_attachment_bytes",
                "max_attachment_output_bytes",
                "max_attachments",
                "max_attachments_total_bytes",
                "max_header_bytes",
                "max_header_value_chars",
                "max_headers_per_part",
                "max_input_bytes",
                "max_listed",
                "max_message_depth",
                "max_metadata_chars",
                "max_mime_depth",
                "max_mime_parts",
                "max_output_bytes",
                "max_text_chars",
            ]
        );
    }

    #[test]
    fn unknown_operations_and_bad_options_are_refused() {
        let err = crate::ops::run(
            "message.delete",
            json!({}),
            b"From: a@b\r\n\r\nhi".to_vec(),
            &limits(),
        )
        .unwrap_err();
        assert_eq!(err.code, "unsupported_operation");
        let err = crate::ops::run(
            "inspect",
            json!([]),
            b"From: a@b\r\n\r\nhi".to_vec(),
            &limits(),
        )
        .unwrap_err();
        assert_eq!(err.code, "invalid_options");
        let err = crate::ops::run(
            "inspect",
            json!({"bogus": 1}),
            b"From: a@b\r\n\r\nhi".to_vec(),
            &limits(),
        )
        .unwrap_err();
        assert_eq!(err.code, "invalid_options");
    }

    #[test]
    fn empty_or_headerless_input_is_malformed() {
        let err = crate::ops::run("inspect", json!({}), Vec::new(), &limits()).unwrap_err();
        assert_eq!(err.code, "malformed_document");
        // A non-empty body without any header field cannot be an RFC 5322 message.
        let err = crate::ops::run("inspect", json!({}), b"just some text".to_vec(), &limits())
            .unwrap_err();
        assert_eq!(err.code, "malformed_document");
        let err = crate::ops::run("inspect", json!({}), vec![0u8; 4096], &limits()).unwrap_err();
        assert_eq!(err.code, "malformed_document");
    }
}
