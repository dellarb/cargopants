//! One parsed Outlook message and the shared bounded projections of it: warnings, the text
//! budget, the metadata block and the attachment descriptors.
//!
//! The upstream `msg_parser` crate parses a `.msg` compound file into an `Outlook` value:
//! sender, recipients, subject, bodies (plain text, HTML, compressed RTF), transport headers
//! and attachments (each with its decoded payload bytes, filename metadata, MIME tag,
//! Content-ID and attach method; attach method 5 is an embedded `.msg` whose payload is
//! itself a compound file). Nothing here trusts a filename or a header as a path, and nothing
//! is fetched, executed or written.
//!
//! Everything is bounded: at most `max_message_depth` levels of embedded messages are opened,
//! at most `max_attachments` descriptors are listed, an attachment larger than
//! `max_attachment_bytes` is listed with its size but cannot be extracted, RTF bodies are
//! decompressed only within `max_rtf_bytes`, and every text field is cut to its registered
//! character budget with a warning. A cut is always reported, never silent.

use crate::{Fail, Limits};
use msg_parser::{Attachment, Outlook, Person};
use serde_json::{Value, json};

/// A refusal with a stable code; the message never contains message content.
pub fn malformed(why: &str) -> Fail {
    Fail::new("malformed_document", why)
}

/// Collects warnings (stable codes with a short fixed message) in first-seen order.
#[derive(Default)]
pub struct Warnings(pub Vec<(&'static str, &'static str)>);
impl Warnings {
    pub fn add(&mut self, code: &'static str, message: &'static str) {
        if !self.0.iter().any(|(c, _)| *c == code) {
            self.0.push((code, message));
        }
    }
    pub fn json(&self) -> Value {
        json!(
            self.0
                .iter()
                .map(|(c, m)| json!({"code": c, "message": m}))
                .collect::<Vec<_>>()
        )
    }
}

/// A bounded text budget shared by one result: characters kept, and whether anything was cut.
pub struct Budget {
    pub left: usize,
    pub cut: bool,
}
impl Budget {
    pub fn new(chars: usize) -> Budget {
        Budget {
            left: chars,
            cut: false,
        }
    }
    /// Take at most `chars` characters of `text` within the remaining budget. A value cut by
    /// the budget marks the budget cut; a value cut only by its own per-value cap does not.
    pub fn take(&mut self, text: &str, chars: usize) -> String {
        let mut out = String::new();
        let mut cut_by_budget = false;
        for (i, ch) in text.chars().enumerate() {
            if i >= chars {
                break;
            }
            if i >= self.left {
                cut_by_budget = true;
                break;
            }
            out.push(ch);
        }
        self.left -= out.chars().count();
        if cut_by_budget {
            self.cut = true;
        }
        out
    }
}

/// Parse one MSG message from memory. A compound file that does not parse, or that is not an
/// Outlook message at all, is refused as malformed.
pub fn parse(data: &[u8], _limits: &Limits) -> Result<Outlook, Fail> {
    // The upstream reader requires the compound-file magic to be present.
    if data.len() < 512 || !data.starts_with(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]) {
        return Err(malformed(
            "the input is not an OLE compound file: an Outlook MSG message is expected",
        ));
    }
    Outlook::from_slice(data).map_err(|_| malformed("the MSG message could not be parsed"))
}

/// `Some`/`None` for a string field: an empty string is a missing field in this API.
fn present(s: &str) -> Option<&str> {
    if s.is_empty() { None } else { Some(s) }
}

/// An address as `{"name", "address"}`, or `null` when both parts are empty (the API returns
/// an empty `Person` for a missing sender).
fn person_json(p: &Person, limits: &Limits, budget: &mut Budget) -> Option<Value> {
    let name = present(&p.name).map(|s| budget.take(s, limits.max_header_value_chars));
    let address = present(&p.email).map(|s| budget.take(s, limits.max_header_value_chars));
    if name.is_none() && address.is_none() {
        return None;
    }
    Some(json!({"name": name, "address": address}))
}

/// A recipient list: `null` when the message has no recipients of that kind, a list of
/// `{"name", "address"}` otherwise (each recipient kept; a group-less MSG has no group
/// markers).
fn people_json(list: &[Person], limits: &Limits, budget: &mut Budget) -> Value {
    if list.is_empty() {
        return Value::Null;
    }
    let people: Vec<Value> = list
        .iter()
        .filter_map(|p| person_json(p, limits, budget))
        .collect();
    Value::Array(people)
}

/// Transport header block as `{"name", "value"}` pairs (unfolded, each value cut to
/// `max_transport_header_value_chars`), plus the parsed convenience fields the header text
/// carries. Never more than `max_headers_per_part` headers and never more than
/// `max_header_bytes` of the block.
pub fn transport_headers(
    raw: &str,
    limits: &Limits,
    budget: &mut Budget,
    warnings: &mut Warnings,
) -> Vec<Value> {
    if raw.len() > limits.max_header_bytes {
        warnings.add(
            "headers_truncated",
            "the transport header block is larger than the header limit; only the beginning is read",
        );
    }
    let block: &str = &raw
        .chars()
        .take(limits.max_header_bytes.min(raw.len()))
        .collect::<String>();
    let mut out = Vec::new();
    let mut current: Option<(String, String)> = None;
    let mut fields = 0usize;
    for line in block.split('\n') {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            break;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            if let Some((_, v)) = current.as_mut() {
                v.push(' ');
                v.push_str(line.trim());
            }
            continue;
        }
        if let Some((name, value)) = current.take() {
            push_header(&mut out, name, value, limits, budget, warnings);
        }
        fields += 1;
        if fields > limits.max_headers_per_part || out.len() >= limits.max_listed {
            warnings.add(
                "headers_truncated",
                "the transport header block has more fields than the listing limit; the rest are omitted",
            );
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            current = Some((name.trim().to_string(), value.trim().to_string()));
        }
    }
    if let Some((name, value)) = current {
        push_header(&mut out, name, value, limits, budget, warnings);
    }
    out
}

fn push_header(
    out: &mut Vec<Value>,
    name: String,
    value: String,
    limits: &Limits,
    budget: &mut Budget,
    warnings: &mut Warnings,
) {
    if out.len() >= limits.max_listed {
        return;
    }
    let name = budget.take(name.trim(), 256);
    let full = value.trim().chars().count();
    let value = budget.take(value.trim(), limits.max_transport_header_value_chars);
    if value.chars().count() < full {
        warnings.add(
            "header_value_truncated",
            "a transport header value is longer than the limit; it is cut",
        );
    }
    out.push(json!({"name": name, "value": value}));
}

/// One attachment descriptor (never its bytes).
pub struct Descriptor {
    pub id: String,
    pub filename: Option<String>,
    pub content_type: Option<String>,
    pub disposition: &'static str,
    pub inline: bool,
    pub content_id: Option<String>,
    pub embedded_message: bool,
    pub size: usize,
    pub message_depth: usize,
}

/// The identifier of an attachment at `path`: `a.0`, `a.0.1` (the attachment index, then the
/// embedded message's own attachment index). Deterministic for the same message.
pub fn id_of(path: &[usize]) -> String {
    let mut s = String::from("a");
    for i in path {
        s.push('.');
        s.push_str(&i.to_string());
    }
    s
}

/// The identifier syntax the worker accepts: `a` or `a.N(.N)*` with small indexes.
pub fn valid_id(id: &str) -> bool {
    if id.len() > 64 {
        return false;
    }
    let mut parts = id.split('.');
    if parts.next() != Some("a") {
        return false;
    }
    let mut n = 0usize;
    for p in parts {
        n += 1;
        if p.is_empty() || p.len() > 6 || !p.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        if p.parse::<u32>().is_err() || (p.len() > 1 && p.starts_with('0')) {
            return false;
        }
    }
    (1..=16).contains(&n)
}

fn filename_of(a: &Attachment) -> Option<String> {
    // Long filename, then 8.3 filename, then display name: the names the MSG stores.
    [&a.long_file_name, &a.file_name, &a.display_name]
        .into_iter()
        .find(|s| !s.is_empty())
        .map(|s| s.to_string())
}

/// Whether an attachment is an embedded message: attach method 5 (embedded MSG), or a
/// non-empty payload that is itself a compound file.
pub fn is_embedded(a: &Attachment) -> bool {
    a.attach_method == 5 || a.is_embedded_message()
}

/// Collect the attachment descriptors of `msg` and its embedded messages, up to `limit`
/// descriptors and `max_message_depth` of nesting. Also returns how many descriptors were
/// cut past the limit, and which warnings apply.
pub fn descriptors(
    msg: &Outlook,
    limits: &Limits,
    root_prefix: &mut Vec<usize>,
    depth: usize,
    warnings: &mut Warnings,
) -> (Vec<Descriptor>, usize) {
    let mut out = Vec::new();
    let mut cut = 0usize;
    for (i, a) in msg.attachments.iter().enumerate() {
        root_prefix.push(i);
        if out.len() >= limits.max_attachments || out.len() >= limits.max_listed {
            cut += 1;
            root_prefix.pop();
            continue;
        }
        let embedded = is_embedded(a);
        let inline = !embedded && (!a.content_id.is_empty() || a.attach_method == 6);
        let disposition = if embedded {
            "attachment"
        } else if inline {
            "inline"
        } else {
            "attachment"
        };
        out.push(Descriptor {
            id: id_of(root_prefix),
            filename: filename_of(a),
            content_type: present(&a.mime_tag).map(|s| s.to_string()),
            disposition,
            inline,
            content_id: present(&a.content_id).map(|s| s.to_string()),
            embedded_message: embedded,
            size: a.payload_bytes.len(),
            message_depth: depth - 1,
        });
        if embedded && !a.payload_bytes.is_empty() {
            if depth > limits.max_message_depth {
                warnings.add(
                    "embedding_truncated",
                    "an embedded message is nested deeper than the limit; its own attachments are not listed",
                );
            } else {
                // Parse the embedded message only to list its own attachments; a failure is
                // a warning, never a refusal of the outer message.
                match parse(&a.payload_bytes, limits) {
                    Ok(nested) => {
                        let (more, extra_cut) =
                            descriptors(&nested, limits, root_prefix, depth + 1, warnings);
                        cut += extra_cut;
                        out.extend(more);
                    }
                    Err(_) => warnings.add(
                        "embedded_message_unreadable",
                        "an embedded message could not be parsed; it is listed, but its own contents are not",
                    ),
                }
            }
        }
        root_prefix.pop();
    }
    if cut > 0 {
        warnings.add(
            "attachments_truncated",
            "the message has more attachments than the limit; the rest are not listed",
        );
    }
    (out, cut)
}

/// Follow an attachment path to the attachment's payload bytes, re-parsing embedded messages
/// along the way. Returns the payload bytes, the descriptor of the attachment and its
/// embedded depth, or `None` when the path does not exist.
pub fn resolve_payload(msg: &Outlook, path: &[usize], limits: &Limits) -> Option<(Vec<u8>, usize)> {
    let first = *path.first()?;
    let a = msg.attachments.get(first)?;
    if path.len() == 1 {
        return Some((a.payload_bytes.clone(), 0));
    }
    if !is_embedded(a) || a.payload_bytes.is_empty() {
        return None;
    }
    let nested = parse(&a.payload_bytes, limits).ok()?;
    let (bytes, depth) = resolve_payload(&nested, &path[1..], limits)?;
    Some((bytes, depth + 1))
}

/// The metadata block shared by all four operations (as `email`). Every field is present,
/// `null` when the message does not carry it. Nothing is inferred.
pub fn summary(msg: &Outlook, limits: &Limits, warnings: &mut Warnings) -> Value {
    let mut budget = Budget::new(limits.max_metadata_chars);
    let text = |s: &str, budget: &mut Budget| -> Value {
        match present(s) {
            Some(s) => json!(budget.take(s, limits.max_header_value_chars)),
            None => Value::Null,
        }
    };
    let message_id = text(&msg.headers.message_id, &mut budget);
    let subject = text(&msg.subject, &mut budget);
    let from = person_json(&msg.sender, limits, &mut budget)
        .map(|p| Value::Array(vec![p]))
        .unwrap_or(Value::Null);
    let to = people_json(&msg.to, limits, &mut budget);
    let cc = people_json(&msg.cc, limits, &mut budget);
    let bcc = people_json(&msg.bcc, limits, &mut budget);
    // The MSG stores no Reply-To property the upstream crate reads; never invented.
    let reply_to = Value::Null;
    let date = {
        let d = present(&msg.client_submit_time)
            .or_else(|| present(&msg.headers.date))
            .or_else(|| present(&msg.message_delivery_time));
        match d {
            Some(d) => json!(budget.take(d, limits.max_header_value_chars)),
            None => Value::Null,
        }
    };
    let delivery_date = text(&msg.message_delivery_time, &mut budget);
    if budget.cut {
        budget.cut = false;
        warnings.add(
            "metadata_truncated",
            "the message metadata exceeds the metadata budget; values are cut",
        );
    }
    // Body formats actually available: plain text from the Text property or the transport
    // body, HTML from the Html property or the RTF \fromhtml extraction.
    let mut body_formats = Vec::new();
    let (has_text, html) = bodies(msg, limits, warnings);
    if has_text {
        body_formats.push("text");
    }
    if html.is_some() {
        body_formats.push("html");
    }
    let content_type = present(&msg.headers.content_type).unwrap_or("message/msg");
    let content_type = budget.take(content_type, limits.max_header_value_chars);
    let mut prefix = Vec::new();
    let (descriptors, _) = descriptors(msg, limits, &mut prefix, 1, warnings);
    let attachment_count = descriptors.iter().filter(|d| !d.embedded_message).count();
    let embedded_count = descriptors.iter().filter(|d| d.embedded_message).count();
    let truncated = warnings.0.iter().any(|(c, _)| is_truncation(c));
    json!({
        "format": "msg",
        "message_id": message_id,
        "subject": subject,
        "from": from,
        "sender": Value::Null,
        "to": to,
        "cc": cc,
        "bcc": bcc,
        "reply_to": reply_to,
        "message_date": date,
        "delivery_date": delivery_date,
        "content_type": content_type,
        "body_formats": body_formats,
        "attachment_count": attachment_count,
        "embedded_message_count": embedded_count,
        "warnings": warnings.json(),
        "truncated": truncated,
    })
}

pub fn is_truncation(code: &str) -> bool {
    matches!(
        code,
        "metadata_truncated"
            | "headers_truncated"
            | "header_value_truncated"
            | "attachments_truncated"
            | "list_truncated"
            | "embedding_truncated"
            | "rtf_truncated"
            | "body_truncated"
    )
}

/// The bodies of a message: whether there is plain text, and the HTML when available. HTML
/// comes from the `Html` property or, failing that, from the embedded HTML inside a
/// decompressed compressed-RTF body (only the RTF `\fromhtml` projection; plain RTF text is
/// not decoded). RTF decompression is bounded by `max_rtf_bytes` and its text by
/// `max_rtf_text_chars`.
pub fn bodies(msg: &Outlook, limits: &Limits, warnings: &mut Warnings) -> (bool, Option<String>) {
    let has_text = !msg.body.is_empty();
    if !msg.html.is_empty() {
        return (has_text, Some(msg.html.clone()));
    }
    if msg.rtf_compressed.is_empty() {
        return (has_text, None);
    }
    // Compressed RTF is hex-encoded by the upstream crate.
    let Ok(raw) = decode_hex(&msg.rtf_compressed) else {
        warnings.add(
            "rtf_unreadable",
            "the compressed RTF body is not valid hex; no HTML was taken from it",
        );
        return (has_text, None);
    };
    match bounded_rtf(&raw, limits.max_rtf_bytes) {
        RtfResult::TooLarge => {
            warnings.add(
                "rtf_truncated",
                "the compressed RTF body would decompress beyond the limit; no HTML was taken from it",
            );
            (has_text, None)
        }
        RtfResult::Bad => {
            warnings.add(
                "rtf_unreadable",
                "the compressed RTF body could not be decompressed",
            );
            (has_text, None)
        }
        RtfResult::Ok(rtf) => {
            let html = extract_html_from_rtf(&rtf);
            if html.is_empty() {
                (has_text, None)
            } else {
                let mut html = html;
                let chars = limits.max_rtf_text_chars;
                if html.chars().count() > chars {
                    html = html.chars().take(chars).collect();
                    warnings.add(
                        "rtf_truncated",
                        "the HTML extracted from the compressed RTF body exceeds the limit; it is cut",
                    );
                }
                (has_text, Some(html))
            }
        }
    }
}

/// Result of bounded RTF decompression.
pub enum RtfResult {
    Ok(Vec<u8>),
    TooLarge,
    Bad,
}

fn decode_hex(s: &str) -> Result<Vec<u8>, ()> {
    if !s.len().is_multiple_of(2) || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(());
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let b = s.as_bytes();
    for i in (0..b.len()).step_by(2) {
        let hi = (b[i] as char).to_digit(16).ok_or(())? as u8;
        let lo = (b[i + 1] as char).to_digit(16).ok_or(())? as u8;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

/// The HTML embedded in a decompressed RTF body (`\fromhtml1`), or empty.
///
/// The upstream `extract_html_from_rtf` is not public; the worker re-implements the same
/// minimal projection over the decompressed bytes: collect `{\*\htmltag ...}` groups,
/// honour `\htmlrtf0` regions, and otherwise ignore RTF control words. Nothing in the RTF is
/// executed, rendered or fetched; the result is inert text.
pub fn extract_html_from_rtf(rtf: &[u8]) -> String {
    let Ok(s) = std::str::from_utf8(rtf) else {
        return String::new();
    };
    if !s.contains("\\fromhtml1") {
        return String::new();
    }
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut html = String::new();
    let mut i = 0;
    let mut in_htmlrtf = false;
    while i < len {
        if bytes[i] == b'\\' && i + 8 < len && &bytes[i..i + 8] == b"\\htmlrtf" {
            i += 8;
            if i < len && bytes[i] == b'0' {
                in_htmlrtf = false;
                i += 1;
            } else {
                in_htmlrtf = true;
            }
            if i < len && bytes[i] == b' ' {
                i += 1;
            }
            continue;
        }
        if i + 12 < len && &bytes[i..i + 12] == b"{\\*\\htmltag " {
            i += 12;
            while i < len && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i < len && bytes[i] == b' ' {
                i += 1;
            }
            let mut depth = 1;
            while i < len && depth > 0 {
                match bytes[i] {
                    b'{' => {
                        depth += 1;
                        i += 1;
                    }
                    b'}' => {
                        depth -= 1;
                        i += 1;
                    }
                    b'\\' if i + 1 < len => match bytes[i + 1] {
                        b'\\' => {
                            html.push('\\');
                            i += 2;
                        }
                        b'{' => {
                            html.push('{');
                            i += 2;
                        }
                        b'}' => {
                            html.push('}');
                            i += 2;
                        }
                        b'\'' if i + 3 < len => {
                            let hex = std::str::from_utf8(&bytes[i + 2..i + 4]).unwrap_or("3f");
                            if let Ok(v) = u8::from_str_radix(hex, 16) {
                                html.push(v as char);
                            }
                            i += 4;
                        }
                        _ => {
                            i += 1;
                            while i < len && bytes[i].is_ascii_alphabetic() {
                                i += 1;
                            }
                            if i < len && (bytes[i] == b'-' || bytes[i].is_ascii_digit()) {
                                i += 1;
                                while i < len && bytes[i].is_ascii_digit() {
                                    i += 1;
                                }
                            }
                            if i < len && bytes[i] == b' ' {
                                i += 1;
                            }
                        }
                    },
                    _ => {
                        html.push(bytes[i] as char);
                        i += 1;
                    }
                }
            }
            continue;
        }
        if in_htmlrtf {
            i += 1;
            continue;
        }
        if bytes[i] == b'{' || bytes[i] == b'}' {
            i += 1;
            continue;
        }
        if bytes[i] == b'\\' {
            i += 1;
            if i < len {
                match bytes[i] {
                    b'\\' => {
                        html.push('\\');
                        i += 1;
                    }
                    b'{' => {
                        html.push('{');
                        i += 1;
                    }
                    b'}' => {
                        html.push('}');
                        i += 1;
                    }
                    b'\'' if i + 2 < len => {
                        let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("3f");
                        if let Ok(v) = u8::from_str_radix(hex, 16) {
                            html.push(v as char);
                        }
                        i += 3;
                    }
                    b'\r' | b'\n' => {
                        i += 1;
                    }
                    _ => {
                        while i < len && bytes[i].is_ascii_alphabetic() {
                            i += 1;
                        }
                        if i < len && (bytes[i] == b'-' || bytes[i].is_ascii_digit()) {
                            i += 1;
                            while i < len && bytes[i].is_ascii_digit() {
                                i += 1;
                            }
                        }
                        if i < len && bytes[i] == b' ' {
                            i += 1;
                        }
                    }
                }
            }
            continue;
        }
        if bytes[i] == b'\r' || bytes[i] == b'\n' {
            i += 1;
            continue;
        }
        html.push(bytes[i] as char);
        i += 1;
    }
    html
}

/// The upstream crate exposes no bounded decompressor; the worker calls its own over the
/// crate's `RtfCompressed` bytes.
pub fn bounded_rtf(raw: &[u8], limit: usize) -> RtfResult {
    decompress_rtf(raw, limit)
}

/// MS-OXRTFCP decompression, bounded: never produces more than `limit` bytes. This is the
/// same algorithm the upstream crate uses (`decompress_rtf`), with the expanded size
/// checked against the header's claimed `raw_size` and the caller's limit.
pub fn decompress_rtf(data: &[u8], limit: usize) -> RtfResult {
    const INIT_DICT: &[u8] = b"{\\rtf1\\ansi\\mac\\deff0\\deftab720{\\fonttbl;}\
{\\f0\\fnil \\froman \\fswiss \\fmodern \\fscript \\fdecor MS Sans SerifSymbolArial\
Times New RomanCourier{\\colortbl\\red0\\green0\\blue0\r\n\\par \
\\pard\\plain\\f0\\fs20\\b\\i\\ul\\ob\\strike\\scaps\\shad\\outl\\pn\\v\\super\\sub\\nosupersub\
{\\*\\teletypertab{\\stylesheet{\\Normal;}}";
    const INIT_DICT_LEN: usize = 207;
    const COMP_MAGIC: u32 = 0x75465A4C; // "LZFu"
    const UNCOMP_MAGIC: u32 = 0x414C454D; // "MELA"
    if data.len() < 16 {
        return RtfResult::Bad;
    }
    let comp_size = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
    let raw_size = u32::from_le_bytes([data[4], data[5], data[6], data[7]]) as usize;
    let magic = u32::from_le_bytes([data[8], data[9], data[10], data[11]]);
    if comp_size.saturating_add(4) > data.len() {
        return RtfResult::Bad;
    }
    if magic == UNCOMP_MAGIC {
        if raw_size.min(data.len() - 16) > limit {
            return RtfResult::TooLarge;
        }
        return RtfResult::Ok(data[16..16 + raw_size.min(data.len() - 16)].to_vec());
    }
    if magic != COMP_MAGIC {
        return RtfResult::Bad;
    }
    if raw_size > limit {
        return RtfResult::TooLarge;
    }
    let mut dict = [0u8; 4096];
    dict[..INIT_DICT_LEN].copy_from_slice(&INIT_DICT[..INIT_DICT_LEN]);
    let mut write_pos = INIT_DICT_LEN;
    let mut output = Vec::with_capacity(raw_size.min(1 << 20));
    let mut pos = 16usize;
    let end = comp_size.saturating_add(4).min(data.len());
    'outer: while pos < end {
        let control = data[pos];
        pos += 1;
        for bit in 0..8 {
            if pos >= end || output.len() >= raw_size {
                break 'outer;
            }
            if (control >> bit) & 1 == 1 {
                if pos + 1 >= end {
                    break 'outer;
                }
                let hi = data[pos] as u16;
                let lo = data[pos + 1] as u16;
                pos += 2;
                let offset = ((hi << 4) | (lo >> 4)) as usize;
                let length = (lo & 0x0F) as usize + 2;
                for j in 0..length {
                    if output.len() >= raw_size {
                        break;
                    }
                    let byte = dict[(offset + j) % 4096];
                    output.push(byte);
                    dict[write_pos % 4096] = byte;
                    write_pos += 1;
                }
            } else {
                let byte = data[pos];
                pos += 1;
                output.push(byte);
                dict[write_pos % 4096] = byte;
                write_pos += 1;
            }
        }
    }
    RtfResult::Ok(output)
}
