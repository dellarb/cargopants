//! Office Oxide worker: one document, one operation, one process.
//!
//! Protocol (stdin -> stdout, nothing else is read or written; stderr carries no document
//! content): the request is a big-endian `u32` header length, a JSON header
//! `{"operation", "options", "limits"}` and then the document bytes up to end of input. The
//! response is a big-endian `u32` header length, a JSON header and the payload bytes:
//! `{"ok":true,"content_type":..,"meta":{..}}` + payload, or `{"ok":false,"error":{..}}`.
//!
//! The worker is passive by construction: the document arrives as bytes and is opened from
//! memory, never from a file; it is read and returned as inert data/text. Macros are never
//! executed (only flagged), no link, external reference or embedded object is fetched or
//! opened, and the worker never touches the file system or the network (the launcher also
//! forbids all of that). The upstream crate's own resource limits are set from the registered
//! limits before the document is opened; the gateway, the launcher and this process enforce
//! the rest (size, memory, CPU, wall clock).

mod ops;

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
    /// Largest OOXML package decompressed size (Office Oxide `package_bytes`).
    pub max_package_bytes: u64,
    /// Largest decompressed size of one part (Office Oxide `part_bytes`).
    pub max_part_bytes: u64,
    /// Entries one OOXML package may hold (Office Oxide `package_entries`).
    pub max_package_entries: usize,
    /// Decompressed-to-stored ratio of a large part (Office Oxide `inflate_ratio`).
    pub max_inflate_ratio: u64,
    /// Depth to which embedded packages are opened (Office Oxide `embedded_depth`).
    pub max_embedded_depth: usize,
    /// Embedded packages opened per document (Office Oxide `embedded_packages`).
    pub max_embedded_packages: usize,
    /// Characters of text one document may produce (Office Oxide `text_chars`).
    pub max_text_chars: usize,
    /// Memory budget for what a small file can multiply (Office Oxide `memory_bytes`).
    pub max_memory_bytes: u64,
    /// Sections (chapters, worksheets, slides) kept in structured results.
    pub max_sections: usize,
    /// Text-bearing units (blocks, rows, cells, paragraphs) kept in a structured result.
    pub max_units: usize,
    /// Total characters of text kept in a structured result.
    pub max_nodes: usize,
    /// Total characters of text kept in a structured result.
    pub max_text_output_chars: usize,
    /// Image bytes kept in a structured result.
    pub max_image_bytes: usize,
}

impl Limits {
    /// Apply the limits the upstream crate reads process-wide. The worker handles one document
    /// and then exits, so process-wide is per-document here. Nothing is left at its default
    /// (the defaults allow far more than one worker may spend).
    pub fn apply(&self) {
        use office_oxide::limits as l;
        l::set_max_package_bytes(self.max_package_bytes);
        l::set_max_part_bytes(self.max_part_bytes);
        l::set_max_package_entries(self.max_package_entries);
        l::set_max_inflate_ratio(self.max_inflate_ratio);
        l::set_max_embedded_depth(self.max_embedded_depth);
        l::set_max_embedded_packages(self.max_embedded_packages);
        l::set_max_text_chars(self.max_text_chars);
        l::set_max_memory_bytes(self.max_memory_bytes);
    }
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

/// Parse one operation's options. Strict: an unknown field or a wrong type is refused with
/// `invalid_options`, and serde's message names the field, never the document.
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
            max_package_bytes: 256 << 20,
            max_part_bytes: 64 << 20,
            max_package_entries: 20_000,
            max_inflate_ratio: 100,
            max_embedded_depth: 1,
            max_embedded_packages: 8,
            max_text_chars: 8 << 20,
            max_memory_bytes: 96 << 20,
            max_sections: 500,
            max_units: 20_000,
            max_nodes: 50_000,
            max_text_output_chars: 4 << 20,
            max_image_bytes: 8 << 20,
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
                "max_embedded_depth",
                "max_embedded_packages",
                "max_image_bytes",
                "max_inflate_ratio",
                "max_input_bytes",
                "max_memory_bytes",
                "max_nodes",
                "max_output_bytes",
                "max_package_bytes",
                "max_package_entries",
                "max_part_bytes",
                "max_sections",
                "max_text_chars",
                "max_text_output_chars",
                "max_units",
            ]
        );
    }

    #[test]
    fn unknown_operations_and_bad_options_are_refused() {
        let err = crate::ops::run("pdf.write", json!({}), b"x".to_vec(), &limits()).unwrap_err();
        assert_eq!(err.code, "unsupported_operation");
        let err =
            crate::ops::run("document.info", json!([]), b"x".to_vec(), &limits()).unwrap_err();
        assert_eq!(err.code, "invalid_options");
    }

    #[test]
    fn anything_that_is_not_an_office_document_is_malformed() {
        for bad in [
            &b"not a document"[..],
            b"%PDF-1.7
",
            b"PKgarbage",
            b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1",
        ] {
            let err =
                crate::ops::run("document.info", json!({}), bad.to_vec(), &limits()).unwrap_err();
            assert_eq!(
                err.code,
                "malformed_document",
                "{:?}",
                String::from_utf8_lossy(bad)
            );
        }
        let err = crate::ops::run(
            "document.info",
            json!({"bogus": 1}),
            b"x".to_vec(),
            &limits(),
        )
        .unwrap_err();
        assert_eq!(err.code, "invalid_options");
    }
}
