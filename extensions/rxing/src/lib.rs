//! rxing worker: one image, one operation, one process.
//!
//! Protocol (stdin -> stdout, nothing else is read or written; stderr carries no message
//! content): the request is a big-endian `u32` header length, a JSON header
//! `{"operation", "options", "limits"}` and then the image bytes up to end of input. The
//! response is a big-endian `u32` header length, a JSON header and the payload bytes:
//! `{"ok":true,"content_type":..,"meta":{..}}` + payload, or `{"ok":false,"error":{..}}`.
//!
//! The worker is passive by construction: the image arrives as bytes and is decoded from
//! memory, never from a file; every barcode payload is untrusted data and is returned to the
//! caller without acting on it — URLs are never opened, nothing is fetched, no command is run,
//! no message or payload is logged. Every registered limit is re-checked here as well as in
//! the gateway and the launcher.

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
    /// Decoded image width or height, whichever is larger, in pixels.
    pub max_dimension: u32,
    /// Decoded pixels per image (width x height, checked before the pixels are decoded).
    pub max_pixels: u64,
    /// Bytes an image decoder may allocate for the decoded buffer (checked before decoding).
    pub max_decoded_bytes: u64,
    /// Bytes of one barcode's raw payload (decoded text or raw bytes) a result carries.
    pub max_payload_bytes: usize,
    /// Characters of one barcode's decoded text a result carries.
    pub max_text_chars: usize,
    /// Bytes of the raw payload one result carries in `raw_base64` / `bytes_base64`.
    pub max_raw_bytes: usize,
    /// Bytes of one metadata string value a result carries.
    pub max_metadata_value_bytes: usize,
    /// Barcode results one call returns (the rest set `truncated`).
    pub max_barcodes: usize,
    /// Barcode entries (including duplicates the engine found) one call examines.
    pub max_results: usize,
    /// Largest image dimension a caller may ask for with `max_dimension`.
    pub max_working_dimension: u32,
}

/// A refusal with a stable code. The message never contains image content or payload text.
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
    pub fn malformed(message: impl Into<String>) -> Fail {
        Fail::new("malformed_document", message)
    }
}

/// Parse one operation's options. Strict: an unknown field or a wrong type is refused with
/// `invalid_options`, and serde's message names the field, never the image.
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
}

fn read_exact_limited(input: &mut impl Read, max: usize) -> Result<Vec<u8>, Fail> {
    let mut data = Vec::new();
    input
        .take(max as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| Fail::new("internal", "reading the request failed"))?;
    if data.len() > max {
        return Err(Fail::limit("the image is larger than the input limit"));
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
    let image = read_exact_limited(&mut stdin, request.limits.max_input_bytes)?;
    drop(stdin);
    if image.is_empty() {
        return Err(Fail::malformed("the image is empty"));
    }
    let out = ops::run(&request.operation, request.options, image, &request.limits)?;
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
pub mod tests {
    use super::*;

    pub fn limits() -> Limits {
        Limits {
            max_input_bytes: 20 << 20,
            max_output_bytes: 1 << 20,
            max_dimension: 10_000,
            max_pixels: 20_000_000,
            max_decoded_bytes: 80 << 20,
            max_payload_bytes: 64 << 10,
            max_text_chars: 16 << 10,
            max_raw_bytes: 32 << 10,
            max_metadata_value_bytes: 4096,
            max_barcodes: 100,
            max_results: 400,
            max_working_dimension: 4096,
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
                "max_barcodes",
                "max_decoded_bytes",
                "max_dimension",
                "max_input_bytes",
                "max_metadata_value_bytes",
                "max_output_bytes",
                "max_payload_bytes",
                "max_pixels",
                "max_raw_bytes",
                "max_results",
                "max_text_chars",
                "max_working_dimension",
            ]
        );
    }

    #[test]
    fn unknown_operations_and_bad_options_are_refused() {
        let err = crate::ops::run("generate", json!({}), b"not an image".to_vec(), &limits())
            .unwrap_err();
        assert_eq!(err.code, "unsupported_operation");
        let err =
            crate::ops::run("decode", json!([]), b"not an image".to_vec(), &limits()).unwrap_err();
        assert_eq!(err.code, "invalid_options");
        let err = crate::ops::run(
            "decode",
            json!({"bogus": 1}),
            b"not an image".to_vec(),
            &limits(),
        )
        .unwrap_err();
        assert_eq!(err.code, "invalid_options");
    }

    #[test]
    fn empty_or_non_image_input_is_malformed() {
        let err = crate::ops::run("decode", json!({}), Vec::new(), &limits()).unwrap_err();
        assert_eq!(err.code, "malformed_document");
        let err = crate::ops::run("decode", json!({}), b"just some text".to_vec(), &limits())
            .unwrap_err();
        assert_eq!(err.code, "malformed_document");
        let err = crate::ops::run("decode", json!({}), vec![0u8; 4096], &limits()).unwrap_err();
        assert_eq!(err.code, "malformed_document");
    }
}
