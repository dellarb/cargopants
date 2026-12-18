//! Walking one parsed message: its MIME tree, its attachment descriptors and its text.
//!
//! Everything here is bounded: the walk visits at most `max_mime_parts` parts, descends at
//! most `max_mime_depth` levels of multipart nesting and `max_message_depth` levels of
//! embedded messages, reads at most `max_headers_per_part` headers per part, lists at most
//! `max_attachments` attachments and `max_listed` descriptors, and every text field it hands
//! out is cut to the registered character budgets with a warning. A cut is always reported,
//! never silent.
//!
//! Attachment identifiers are derived from the part's position in the MIME tree (the dotted
//! path of 1-based part indexes from the root `m`), so they are deterministic for the same
//! input: the same message always yields the same identifier for the same part.

use crate::{Fail, Limits};
use mail_parser::{
    Address, HeaderName, HeaderValue, Message, MessageParser, MessagePart, MimeHeaders, PartType,
};
use serde_json::{Value, json};
use std::collections::HashSet;

/// The parser configuration: the minimal header set (MIME, Date, Subject, From, Reply-To, To,
/// Cc, Bcc) with RFC 2047 decoding; every other header is kept raw for the relevant-headers
/// list. Bodies are decoded by the MIME parser itself (base64, quoted-printable, charsets).
pub fn parser() -> MessageParser {
    MessageParser::new().with_minimal_headers()
}

/// Parse the message bytes. `None` when the input carries no header field at all.
pub fn parse<'x>(data: &'x [u8], _limits: &Limits) -> Option<Message<'x>> {
    let msg = parser().parse(data)?;
    // The upstream parser is lenient and will make a message out of any bytes; a message
    // with no usable header field is not an email and is refused as malformed instead. (Its
    // recoveries of malformed messages that do have headers — a line without a name before
    // the header block, a header without a body — are accepted.)
    if !msg.root_part().headers().iter().any(valid_header_field) {
        return None;
    }
    Some(msg)
}

/// Whether a parsed root header field is a real one: a name of name characters. (The
/// upstream parser also yields a placeholder field for a body with no header block at all;
/// that is not a header field.)
fn valid_header_field(h: &mail_parser::Header<'_>) -> bool {
    let n = h.name.as_str();
    !n.is_empty()
        && n.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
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
    /// the budget marks the budget cut; a value cut only by its own per-value cap does not
    /// (the caller owns that cut's warning).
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

/// One header value as plain text: text, list items joined, addresses rendered, dates
/// formatted. Structured values never come back here; the relevant-header list uses the raw
/// message text instead.
pub fn header_text(v: &HeaderValue<'_>) -> Option<String> {
    match v {
        HeaderValue::Text(t) => Some(t.to_string()),
        HeaderValue::TextList(list) => Some(list.join(", ")),
        HeaderValue::Address(a) => Some(address_text(a)),
        HeaderValue::DateTime(d) => Some(date_text(d)),
        HeaderValue::ContentType(ct) => {
            let mut s = ct.c_type.to_string();
            if let Some(st) = &ct.c_subtype {
                s.push('/');
                s.push_str(st);
            }
            if let Some(attrs) = &ct.attributes {
                for a in attrs {
                    s.push_str("; ");
                    s.push_str(&a.name);
                    s.push('=');
                    s.push_str(&a.value);
                }
            }
            Some(s)
        }
        _ => None,
    }
}

pub fn date_text(d: &mail_parser::DateTime) -> String {
    let sign = if d.tz_before_gmt { '-' } else { '+' };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{}{:02}:{:02}",
        d.year, d.month, d.day, d.hour, d.minute, d.second, sign, d.tz_hour, d.tz_minute
    )
}

/// Render an address list or group as RFC 5322 style text: `Name <a@b>, other@c`.
pub fn address_text(a: &Address<'_>) -> String {
    let mut out = Vec::new();
    match a {
        Address::List(list) => {
            for addr in list {
                out.push(one_address(addr));
            }
        }
        Address::Group(groups) => {
            for g in groups {
                let members: Vec<String> = g.addresses.iter().map(one_address).collect();
                out.push(format!(
                    "{}: {};",
                    g.name.as_deref().unwrap_or(""),
                    members.join(", ")
                ));
            }
        }
    }
    out.join(", ")
}

fn one_address(a: &mail_parser::Addr<'_>) -> String {
    match (a.name.as_deref(), a.address.as_deref()) {
        (Some(n), Some(addr)) if !n.is_empty() => format!("{n} <{addr}>"),
        (_, Some(addr)) => addr.to_string(),
        (Some(n), None) => n.to_string(),
        _ => String::new(),
    }
}

/// Addresses as structured descriptors: every address of a list or group, flattened, each
/// with name and address where present. A group's name is in `group`.
pub fn addresses_json(a: &Address<'_>) -> Vec<Value> {
    let mut out = Vec::new();
    match a {
        Address::List(list) => {
            for addr in list {
                out.push(person_json(addr, None));
            }
        }
        Address::Group(groups) => {
            for g in groups {
                for addr in &g.addresses {
                    out.push(person_json(addr, g.name.as_deref()));
                }
            }
        }
    }
    out
}

fn person_json(a: &mail_parser::Addr<'_>, group: Option<&str>) -> Value {
    let mut v = json!({
        "name": a.name.as_deref(),
        "address": a.address.as_deref(),
    });
    if let Some(g) = group {
        v["group"] = json!(g);
    }
    v
}

/// The header names kept in `extract`'s `headers` list: delivery and conversation headers
/// that describe the message, never all of them and never any body content.
const RELEVANT_HEADERS: &[HeaderName<'static>] = &[
    HeaderName::Date,
    HeaderName::From,
    HeaderName::Sender,
    HeaderName::ReplyTo,
    HeaderName::To,
    HeaderName::Cc,
    HeaderName::Bcc,
    HeaderName::Subject,
    HeaderName::MessageId,
    HeaderName::InReplyTo,
    HeaderName::References,
    HeaderName::Received,
    HeaderName::ReturnPath,
    HeaderName::DeliveredTo,
    HeaderName::ContentType,
    HeaderName::ContentTransferEncoding,
    HeaderName::MimeVersion,
    HeaderName::ContentDisposition,
    HeaderName::ContentId,
    HeaderName::ContentLanguage,
    HeaderName::ListId,
    HeaderName::ListUnsubscribe,
    HeaderName::ListArchive,
    HeaderName::ListHelp,
    HeaderName::ListOwner,
    HeaderName::ListPost,
    HeaderName::ListSubscribe,
    HeaderName::AutoSubmitted,
    HeaderName::Organization,
    HeaderName::Priority,
    HeaderName::Importance,
    HeaderName::Sensitivity,
    HeaderName::Keywords,
    HeaderName::Comments,
];

/// Relevant headers of the root part as `{"name", "value"}` pairs, raw message text with
/// folding normalised to a single space (the raw field is never RFC 2047 decoded).
pub fn relevant_headers(
    msg: &Message<'_>,
    limits: &Limits,
    budget: &mut Budget,
    warnings: &mut Warnings,
) -> Vec<Value> {
    let raw = msg.raw_message();
    let mut out = Vec::new();
    let part = msg.root_part();
    if part.headers().len() > limits.max_headers_per_part {
        warnings.add(
            "headers_truncated",
            "the message has more header fields than the header limit; only the first are read",
        );
    }
    if root_header_bytes(msg) > limits.max_header_bytes {
        warnings.add(
            "header_bytes_exceeded",
            "the message header block is larger than the header size limit; values past it are cut",
        );
    }
    for h in part.headers().iter().take(limits.max_headers_per_part) {
        let name = h.name.as_str();
        let relevant = RELEVANT_HEADERS
            .iter()
            .any(|n| n.as_str().eq_ignore_ascii_case(name));
        if !relevant {
            continue;
        }
        if out.len() >= limits.max_listed {
            warnings.add(
                "headers_truncated",
                "more relevant headers than the listing limit; the rest are omitted",
            );
            break;
        }
        let bytes = raw
            .get(h.offset_start() as usize..h.offset_end() as usize)
            .unwrap_or_default();
        let text = String::from_utf8_lossy(bytes);
        let folded = text
            .split('\n')
            .map(|l| l.trim_end_matches('\r'))
            .collect::<Vec<_>>()
            .join(" ");
        let mut value = budget.take(folded.trim(), limits.max_header_value_chars);
        if folded.trim().chars().count() > value.chars().count() {
            warnings.add(
                "header_value_truncated",
                "a header value is longer than the per-value limit; it is cut",
            );
        }
        value.shrink_to_fit();
        out.push(json!({"name": name, "value": value}));
    }
    out
}

/// Bytes of the root part's header block (from the first header field to the end of the last).
pub fn root_header_bytes(msg: &Message<'_>) -> usize {
    let part = msg.root_part();
    let raw = msg.raw_message();
    if part.headers().is_empty() {
        return 0;
    }
    let end = part
        .headers()
        .last()
        .map_or(0, |h| h.offset_end() as usize)
        .min(raw.len());
    let start = part.headers()[0].offset_field() as usize;
    end.saturating_sub(start)
}

/// Everything one part's walk knows about it.
pub struct PartInfo<'a> {
    pub id: String,
    pub part: &'a MessagePart<'a>,
    /// Index of the part in its owning message.
    pub part_index: u32,
    /// Depth of embedded message containment (root message = 0).
    pub message_depth: usize,
}

pub fn content_type_of(part: &MessagePart<'_>) -> String {
    match part.content_type() {
        Some(ct) => {
            let mut s = ct.c_type.to_string();
            if let Some(st) = &ct.c_subtype {
                s.push('/');
                s.push_str(st);
            }
            s
        }
        None if part.is_text_html() => "text/html".to_string(),
        None => "text/plain".to_string(),
    }
}

pub fn disposition_of(part: &MessagePart<'_>) -> Option<String> {
    part.content_disposition().map(|cd| {
        let mut s = cd.c_type.to_string();
        if let Some(st) = &cd.c_subtype {
            s.push('/');
            s.push_str(st);
        }
        s
    })
}

/// The attachment filename as the message gives it (Content-Disposition filename first, then
/// Content-Type name). Untrusted metadata: never a path, never used on the filesystem.
pub fn filename_of(part: &MessagePart<'_>) -> Option<String> {
    part.attachment_name().map(|s| s.to_string())
}

/// Whether a part is an embedded message (`message/rfc822`, or a nested message the parser
/// kept as `PartType::Message`).
pub fn is_embedded(part: &MessagePart<'_>) -> bool {
    part.is_message()
        || part.content_type().is_some_and(|ct| {
            ct.c_type.eq_ignore_ascii_case("message")
                && ct
                    .c_subtype
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case("rfc822"))
        })
}

/// The ids of the parts the MIME parser classifies as the message body (its plain-text and
/// HTML body lists). A text part that is a chosen body is not an attachment descriptor; any
/// other leaf part (attachments, inline content, text parts beside the body, nested
/// messages) is one.
pub fn body_ids(msg: &Message<'_>) -> HashSet<u32> {
    msg.text_body
        .iter()
        .chain(msg.html_body.iter())
        .copied()
        .collect()
}

/// The ids of the parts the MIME parser classifies as attachments of a message.
pub fn listed_ids(msg: &Message<'_>) -> HashSet<u32> {
    msg.attachments.iter().copied().collect()
}

/// Whether a part of a message is an attachment or inline descriptor: the MIME parser lists
/// it as an attachment (binary parts, inline content, nested messages, and text parts that
/// are not the chosen body) and it is not one of the message's body parts (the parser copies
/// a lone body part into its attachment list under some multipart shapes). A bare text part
/// that the parser dropped from both lists is not a descriptor either: it is not something a
/// caller can extract by id from the listing, and the listing is what defines the ids.
pub fn is_descriptor(
    part: &MessagePart<'_>,
    part_index: u32,
    bodies: &HashSet<u32>,
    listed: &HashSet<u32>,
) -> bool {
    !part.is_multipart() && listed.contains(&part_index) && !bodies.contains(&part_index)
}

/// Per-message sets the walk carries down: the body part ids, the parser's attachment ids,
/// and the embedded-message depth of the parts being reported.
pub struct Sets {
    pub bodies: HashSet<u32>,
    pub listed: HashSet<u32>,
    pub message_depth: usize,
}

/// Walks a message's MIME tree in document order. A part's identifier is its 1-based index
/// path under its owning message's root, the root itself being `m`; the parts of an
/// embedded message hang under the embedded part's identifier.
///
/// The walk is bounded: at most `max_mime_parts` parts are visited, multiparts nest at most
/// `max_mime_depth` deep and embedded messages at most `max_message_depth` deep. The root of
/// each message is reported first, along with that message's body part ids.
pub struct Walk<'a, 'b> {
    pub limits: &'b Limits,
    pub visits: usize,
    pub truncated_parts: bool,
    pub truncated_depth: bool,
    _marker: std::marker::PhantomData<&'a ()>,
}

impl<'a, 'b> Walk<'a, 'b> {
    pub fn new(limits: &'b Limits) -> Walk<'a, 'b> {
        Walk {
            limits,
            visits: 0,
            truncated_parts: false,
            truncated_depth: false,
            _marker: std::marker::PhantomData,
        }
    }

    /// Walk the whole message tree. `f` is called for every part (the root of each message
    /// and its descendants) with the part info and the body ids of the message that owns it.
    pub fn each(&mut self, msg: &'a Message<'a>, f: impl FnMut(&PartInfo<'a>, &Sets)) {
        let sets = Sets {
            bodies: body_ids(msg),
            listed: listed_ids(msg),
            message_depth: 0,
        };
        self.visits += 1;
        let root = msg.root_part();
        let info = PartInfo {
            id: "m".to_string(),
            part: root,
            part_index: 0,
            message_depth: 0,
        };
        let mut f = f;
        f(&info, &sets);
        self.walk_children(msg, root, "m", 0, &sets, &mut f);
    }

    /// Walk the parts under `parent` of the message `owner`.
    fn walk_children(
        &mut self,
        owner: &'a Message<'a>,
        parent: &'a MessagePart<'a>,
        parent_id: &str,
        depth: usize,
        sets: &Sets,
        f: &mut impl FnMut(&PartInfo<'a>, &Sets),
    ) {
        let Some(subs) = parent.sub_parts() else {
            return;
        };
        if depth + 1 > self.limits.max_mime_depth {
            self.truncated_depth = true;
            return;
        }
        for (i, sub_id) in subs.iter().enumerate() {
            let Some(sub) = owner.part(*sub_id) else {
                continue;
            };
            if self.visits >= self.limits.max_mime_parts {
                self.truncated_parts = true;
                return;
            }
            self.visits += 1;
            let id = format!("{parent_id}.{}", i + 1);
            let info = PartInfo {
                id: id.clone(),
                part: sub,
                part_index: *sub_id,
                message_depth: sets.message_depth,
            };
            f(&info, sets);
            if let Some(nested) = sub.message() {
                if sets.message_depth + 1 > self.limits.max_message_depth {
                    self.truncated_depth = true;
                    continue;
                }
                let nested_sets = Sets {
                    bodies: body_ids(nested),
                    listed: listed_ids(nested),
                    message_depth: sets.message_depth + 1,
                };
                let root = nested.root_part();
                self.walk_children(nested, root, &id, depth, &nested_sets, f);
            } else {
                self.walk_children(owner, sub, &id, depth + 1, sets, f);
            }
        }
    }
}

/// One attachment/inline descriptor.
pub struct Descriptor {
    pub id: String,
    pub filename: Option<String>,
    pub content_type: String,
    pub disposition: Option<String>,
    pub content_id: Option<String>,
    pub embedded_message: bool,
    pub size: usize,
    pub inline: bool,
    pub message_depth: usize,
}

/// Collect the attachment descriptors of a message (and of nested messages, marked with their
/// depth) in document order. The root itself is never an attachment. A message with more
/// attachments than the limit keeps the first `max_attachments`; an embedded message deeper
/// than the limit is listed but its own parts are not.
pub fn descriptors(msg: &Message<'_>, limits: &Limits, warnings: &mut Warnings) -> Vec<Descriptor> {
    let mut out: Vec<Descriptor> = Vec::new();
    let mut over_limit = false;
    let mut too_large = false;
    {
        let mut walk = Walk::new(limits);
        let mut first = true;
        walk.each(msg, |info, sets| {
            if first {
                first = false;
                return;
            }
            if !is_descriptor(info.part, info.part_index, &sets.bodies, &sets.listed) {
                return;
            }
            if out.len() >= limits.max_attachments {
                over_limit = true;
                return;
            }
            let embedded = is_embedded(info.part);
            let ctype = content_type_of(info.part);
            let disposition = disposition_of(info.part);
            let inline = embedded
                || disposition
                    .as_deref()
                    .is_some_and(|d| d.eq_ignore_ascii_case("inline"))
                || info.part.content_id().is_some();
            let bytes: &[u8] = info.part.contents();
            if bytes.len() > limits.max_attachment_bytes {
                too_large = true;
            }
            out.push(Descriptor {
                id: info.id.clone(),
                filename: filename_of(info.part),
                content_type: ctype,
                disposition,
                content_id: info.part.content_id().map(|s| s.to_string()),
                embedded_message: embedded,
                size: bytes.len(),
                inline,
                message_depth: info.message_depth,
            });
        });
        if walk.truncated_parts || walk.truncated_depth {
            warnings.add(
                "parts_truncated",
                "the message has more or deeper MIME parts than the limit; later parts are not listed",
            );
        }
    }
    if over_limit {
        warnings.add(
            "attachments_truncated",
            "the message has more attachments than the limit; the rest are not listed",
        );
    }
    if too_large {
        warnings.add(
            "attachment_too_large",
            "an attachment is larger than the per-attachment limit and cannot be extracted; it is listed with its size",
        );
    }
    if out.len() > limits.max_listed {
        out.truncate(limits.max_listed);
    }
    out
}

/// The part for a descriptor id: walk again to the matching part and return its decoded
/// contents (or `None` when no such attachment descriptor exists in the message).
pub fn attachment_bytes<'a>(
    msg: &'a Message<'a>,
    id: &str,
    limits: &Limits,
) -> Option<(&'a MessagePart<'a>, &'a [u8])> {
    let mut found = None;
    let mut first = true;
    let mut walk = Walk::new(limits);
    walk.each(msg, |info, sets| {
        if first {
            first = false;
            return;
        }
        if found.is_none()
            && info.id == id
            && is_descriptor(info.part, info.part_index, &sets.bodies, &sets.listed)
        {
            found = Some(info.part);
        }
    });
    found.map(|p| (p, p.contents()))
}

/// The plain-text body of a message: its text body parts in the order the MIME parser found
/// them, skipping any the parser also lists as an attachment (a lone non-text part lands in
/// its text list). A multipart/alternative carries its text/plain alternative.
pub fn text_body(msg: &Message<'_>) -> String {
    msg.text_body
        .iter()
        .filter(|id| !msg.attachments.contains(id))
        .filter_map(|id| msg.part(*id))
        .filter(|p| p.is_text() && !p.is_text_html())
        .filter_map(|p| p.text_contents().map(str::to_string))
        .collect::<Vec<_>>()
        .join("\r\n")
}

/// The HTML body of a message, as untrusted text: nothing in it is rendered or fetched.
pub fn html_body(msg: &Message<'_>) -> String {
    msg.html_body
        .iter()
        .filter(|id| !msg.attachments.contains(id))
        .filter_map(|id| msg.part(*id))
        .filter(|p| p.is_text_html())
        .filter_map(|p| p.text_contents().map(str::to_string))
        .collect::<Vec<_>>()
        .join("\r\n")
}

/// Whether a message has a plain-text body part.
pub fn has_text(msg: &Message<'_>) -> bool {
    msg.text_body
        .iter()
        .filter(|id| !msg.attachments.contains(id))
        .filter_map(|id| msg.part(*id))
        .any(|p| p.is_text() && !p.is_text_html())
}

/// Whether a message has an HTML body part.
pub fn has_html(msg: &Message<'_>) -> bool {
    msg.html_body
        .iter()
        .filter(|id| !msg.attachments.contains(id))
        .filter_map(|id| msg.part(*id))
        .any(|p| p.is_text_html())
}

/// A single header value of the root part as decoded text, cut to `max_header_value_chars`.
pub fn root_header(
    msg: &Message<'_>,
    name: HeaderName<'_>,
    limits: &Limits,
    budget: &mut Budget,
) -> Option<String> {
    let v = msg.header(name)?;
    let text = header_text(v)?;
    Some(budget.take(&text, limits.max_header_value_chars))
}

/// All addresses of a root header as structured descriptors.
pub fn root_addresses(msg: &Message<'_>, name: HeaderName<'_>) -> Option<Vec<Value>> {
    match msg.header(name)? {
        HeaderValue::Address(a) => Some(addresses_json(a)),
        _ => None,
    }
}

/// Ensure the part type matches the content: used by tests.
#[allow(dead_code)]
pub fn body_kind(part: &MessagePart<'_>) -> &'static str {
    match &part.body {
        PartType::Text(_) => "text",
        PartType::Html(_) => "html",
        PartType::Binary(_) => "binary",
        PartType::InlineBinary(_) => "inline_binary",
        PartType::Message(_) => "message",
        PartType::Multipart(_) => "multipart",
    }
}

/// Refuse a message that is not an email at all: it parsed to nothing.
pub fn refuse_empty() -> Fail {
    Fail::new(
        "malformed_document",
        "the input is not an RFC 5322 message: no header fields were found",
    )
}
