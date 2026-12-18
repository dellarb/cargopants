//! MSG Parser worker: one Outlook MSG message, one operation, one process.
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
    /// Attachments and inline images listed and returned, of one message and its embedded
    /// messages together.
    pub max_attachments: usize,
    /// Decoded size of one attachment.
    pub max_attachment_bytes: usize,
    /// Bytes of one extracted attachment a binary reply may carry.
    pub max_attachment_output_bytes: usize,
    /// Depth of embedded MSG messages (an embedded MSG inside an embedded MSG is depth 2).
    pub max_message_depth: usize,
    /// Characters of body text (plain and HTML together) one result carries.
    pub max_text_chars: usize,
    /// Characters of any single header value, name or subject a result carries.
    pub max_header_value_chars: usize,
    /// Characters of all headers and metadata text one result carries.
    pub max_metadata_chars: usize,
    /// Attachment descriptors (and embedded-message descriptors) one result lists.
    pub max_listed: usize,
    /// Decompressed RTF bytes one message may produce (compressed RTF bodies are an
    /// LZ77 variant with a fixed dictionary; a single body cannot expand past this).
    pub max_rtf_bytes: usize,
    /// Characters of text extracted from a decompressed RTF body.
    pub max_rtf_text_chars: usize,
    /// Largest header block (TransportMessageHeaders) read, in bytes.
    pub max_header_bytes: usize,
    /// Header fields the transport header block may hold.
    pub max_headers_per_part: usize,
    /// Characters of one transport header value returned.
    pub max_transport_header_value_chars: usize,
    /// OLE storage entries (directory entries) the compound file may hold.
    pub max_ole_entries: usize,
    /// Smallest stream size: an OLE stream cannot be larger than this share of the input.
    pub max_stream_share: usize,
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
            max_attachments: 200,
            max_attachment_bytes: 32 << 20,
            max_attachment_output_bytes: 32 << 20,
            max_message_depth: 4,
            max_text_chars: 4 << 20,
            max_header_value_chars: 64 << 10,
            max_metadata_chars: 256 << 10,
            max_listed: 1000,
            max_rtf_bytes: 32 << 20,
            max_rtf_text_chars: 4 << 20,
            max_header_bytes: 256 << 10,
            max_headers_per_part: 1000,
            max_transport_header_value_chars: 16 << 10,
            max_ole_entries: 20_000,
            max_stream_share: 4,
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
                "max_header_bytes",
                "max_header_value_chars",
                "max_headers_per_part",
                "max_input_bytes",
                "max_listed",
                "max_message_depth",
                "max_metadata_chars",
                "max_ole_entries",
                "max_output_bytes",
                "max_rtf_bytes",
                "max_rtf_text_chars",
                "max_stream_share",
                "max_text_chars",
                "max_transport_header_value_chars",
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
    fn anything_that_is_not_a_compound_file_is_malformed() {
        for bad in [
            &b"not a message"[..],
            b"From: a@b\r\n\r\nA plain EML is not an MSG.",
            b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1",
            b"PK\x03\x04garbage",
        ] {
            let err = crate::ops::run("inspect", json!({}), bad.to_vec(), &limits()).unwrap_err();
            assert_eq!(
                err.code,
                "malformed_document",
                "{:?}",
                String::from_utf8_lossy(bad)
            );
        }
        let err = crate::ops::run("inspect", json!({}), Vec::new(), &limits()).unwrap_err();
        assert_eq!(err.code, "malformed_document");
    }
}
