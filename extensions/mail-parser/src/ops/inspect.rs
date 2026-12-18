//! `inspect`: the structured metadata of one message, bounded and exact.
//!
//! Every field is present with `null` when the message does not carry it; an empty list is a
//! header present with no members (`To:` with nothing after it); a missing list is `null`.
//! Nothing is inferred: a field the message does not have is `null`, never a default.

use super::message::*;
use crate::{Fail, Limits, Output};
use mail_parser::HeaderName;
use serde_json::{Value, json};

/// Options of `inspect`: none. Unknown options are refused.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct InspectO {}

pub fn inspect(options: Value, data: Vec<u8>, limits: &Limits) -> Result<Output, Fail> {
    let _: InspectO = crate::opts(options)?;
    let msg = parse(&data, limits).ok_or_else(refuse_empty)?;
    let mut warnings = Warnings::default();
    Ok(Output::json(summary(&msg, limits, &mut warnings)))
}

/// The metadata block shared by `inspect`, `extract`, `attachments.list` and
/// `attachments.extract` (as `email`).
pub fn summary(msg: &mail_parser::Message<'_>, limits: &Limits, warnings: &mut Warnings) -> Value {
    let mut budget = Budget::new(limits.max_metadata_chars);
    if msg.root_part().headers().len() > limits.max_headers_per_part {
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
    let text =
        |msg: &mail_parser::Message<'_>, name: HeaderName<'_>, budget: &mut Budget| -> Value {
            match root_header(msg, name, limits, budget) {
                Some(s) => json!(s),
                None => Value::Null,
            }
        };
    let message_id = text(msg, HeaderName::MessageId, &mut budget);
    let subject = text(msg, HeaderName::Subject, &mut budget);
    let from = root_addresses(msg, HeaderName::From)
        .map(Value::Array)
        .unwrap_or(Value::Null);
    let to = root_addresses(msg, HeaderName::To)
        .map(Value::Array)
        .unwrap_or(Value::Null);
    let cc = root_addresses(msg, HeaderName::Cc)
        .map(Value::Array)
        .unwrap_or(Value::Null);
    let bcc = root_addresses(msg, HeaderName::Bcc)
        .map(Value::Array)
        .unwrap_or(Value::Null);
    let reply_to = root_addresses(msg, HeaderName::ReplyTo)
        .map(Value::Array)
        .unwrap_or(Value::Null);
    let sender = root_addresses(msg, HeaderName::Sender)
        .map(Value::Array)
        .unwrap_or(Value::Null);
    let date = msg
        .date()
        .map(|d| json!(date_text(d)))
        .unwrap_or(Value::Null);
    let delivery_date = text(msg, HeaderName::DeliveryDate, &mut budget);
    if budget.cut {
        budget.cut = false;
        warnings.add(
            "metadata_truncated",
            "the message header text exceeds the metadata budget; values are cut",
        );
    }
    let content_type = content_type_of(msg.root_part());
    let mut body_formats = Vec::new();
    if has_text(msg) {
        body_formats.push("text");
    }
    if has_html(msg) {
        body_formats.push("html");
    }
    let descriptors = super::attachments::collect(msg, limits, warnings);
    let mut attachment_count = 0;
    let mut embedded_count = 0;
    for d in &descriptors {
        if d.embedded_message {
            embedded_count += 1;
        } else {
            attachment_count += 1;
        }
    }
    let mut walk = Walk::new(limits);
    let mut part_count = 0;
    walk.each(msg, |_, _| {
        part_count += 1;
    });
    if walk.truncated_parts {
        warnings.add(
            "parts_truncated",
            "the message has more MIME parts than the limit; later parts are not listed",
        );
    }
    if walk.truncated_depth {
        warnings.add(
            "parts_truncated",
            "the message is nested deeper than the limit; later parts are not listed",
        );
    }
    let truncated = warnings.0.iter().any(|(c, _)| is_truncation(c));
    json!({
        "format": "eml",
        "message_id": message_id,
        "subject": subject,
        "from": from,
        "sender": sender,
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
        "part_count": part_count,
        "warnings": warnings.json(),
        "truncated": truncated,
    })
}

pub fn is_truncation(code: &str) -> bool {
    matches!(
        code,
        "metadata_truncated"
            | "headers_truncated"
            | "parts_truncated"
            | "attachments_truncated"
            | "list_truncated"
            | "header_bytes_exceeded"
            | "header_value_truncated"
    )
}
