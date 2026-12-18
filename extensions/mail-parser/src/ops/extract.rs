//! `extract`: the whole message as structured data — metadata, the plain-text and HTML
//! bodies, attachments and embedded messages, the relevant headers, warnings, and partial or
//! truncated indicators.
//!
//! HTML is returned as untrusted text: nothing is rendered or executed, and links, images
//! and external resources in it are described by the message, never fetched. Every list and
//! every text is bounded by the registered limits; a cut is always reported.
//!
//! Bodies: the plain-text body is the root message's text bodies in the order the MIME
//! parser found them (a multipart/alternative carries its text/plain alternative); the HTML
//! body likewise. Bodies of embedded messages are not inlined; they are reachable through
//! the embedded message's own identifier in an `attachments.extract` reply.

use super::inspect::summary;
use super::message::*;
use crate::{Fail, Limits, Output};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExtractO {
    /// Include the message's relevant headers (default true).
    #[serde(default = "yes")]
    headers: bool,
    /// Include the plain-text and HTML bodies (default true).
    #[serde(default = "yes")]
    bodies: bool,
    /// Plain-text body budget in characters (default and ceiling: the registered limit).
    max_text_chars: Option<usize>,
}
fn yes() -> bool {
    true
}

pub fn extract(options: Value, data: Vec<u8>, limits: &Limits) -> Result<Output, Fail> {
    let o: ExtractO = crate::opts(options)?;
    let text_cap = o.max_text_chars.unwrap_or(limits.max_text_chars);
    if text_cap > limits.max_text_chars {
        return Err(Fail::options(format!(
            "max_text_chars cannot exceed the registered limit of {}",
            limits.max_text_chars
        )));
    }
    let msg = parse(&data, limits).ok_or_else(refuse_empty)?;
    let mut warnings = Warnings::default();
    let mut out = summary(&msg, limits, &mut warnings);
    if o.headers {
        let mut budget = Budget::new(limits.max_metadata_chars);
        let headers = relevant_headers(&msg, limits, &mut budget, &mut warnings);
        if let Some(obj) = out.as_object_mut() {
            obj.insert("headers".into(), json!(headers));
        }
    }
    let mut body = Budget::new(text_cap);
    let text = if o.bodies {
        text_body(&msg)
    } else {
        String::new()
    };
    let html = if o.bodies {
        html_body(&msg)
    } else {
        String::new()
    };
    let text_out = body.take(&text, text_cap);
    let html_out = body.take(&html, text_cap);
    let text_truncated = text_out.chars().count() < text.chars().count();
    let html_truncated = html_out.chars().count() < html.chars().count();
    let bodies_truncated = text_truncated || html_truncated;
    if bodies_truncated {
        warnings.add(
            "body_truncated",
            "the body text exceeds the text budget; the result carries the beginning only",
        );
    }
    let mut walk_warnings = Warnings::default();
    let mut list = descriptors(&msg, limits, &mut walk_warnings);
    let more = list.len() > limits.max_listed;
    if more {
        list.truncate(limits.max_listed);
        warnings.add(
            "list_truncated",
            "more attachments and embedded messages than the listing limit; the rest are omitted",
        );
    }
    for (c, m) in &walk_warnings.0 {
        warnings.add(c, m);
    }
    let mut metadata = Budget::new(limits.max_metadata_chars);
    let mut attachments = Vec::new();
    let mut embedded = Vec::new();
    for d in &list {
        let v = descriptor_json(d, limits, &mut metadata);
        if d.embedded_message {
            embedded.push(v);
        } else {
            attachments.push(v);
        }
    }
    if metadata.cut {
        warnings.add(
            "metadata_truncated",
            "attachment descriptors exceed the metadata budget; values are cut",
        );
    }
    if let Some(obj) = out.as_object_mut() {
        obj.insert("text".into(), json!(text_out));
        obj.insert("html".into(), json!(html_out));
        obj.insert("text_truncated".into(), json!(text_truncated));
        obj.insert("html_truncated".into(), json!(html_truncated));
        obj.insert("body_truncated".into(), json!(bodies_truncated));
        obj.insert(
            "body_lengths".into(),
            json!({"text": text.chars().count(), "html": html.chars().count()}),
        );
        obj.insert("attachments".into(), json!(attachments));
        obj.insert("embedded_messages".into(), json!(embedded));
        obj.insert(
            "attachment_count".into(),
            json!(list.iter().filter(|d| !d.embedded_message).count()),
        );
        obj.insert(
            "embedded_message_count".into(),
            json!(list.iter().filter(|d| d.embedded_message).count()),
        );
        obj.insert("listed".into(), json!(list.len()));
        obj.insert("more".into(), json!(more));
        if warnings
            .0
            .iter()
            .any(|(c, _)| super::inspect::is_truncation(c))
            || bodies_truncated
        {
            obj.insert("truncated".into(), Value::Bool(true));
        }
        // Partial: the message held parts the walk could not reach (parts or depth limit);
        // the body and metadata above are still returned, with the warning saying what is
        // missing. A truncated body is not partial: the message itself was read.
        let partial = warnings.0.iter().any(|(c, _)| {
            matches!(
                *c,
                "parts_truncated" | "attachments_truncated" | "list_truncated"
            )
        });
        obj.insert("partial".into(), json!(partial));
        obj.insert("warnings".into(), warnings.json());
    }
    Ok(Output::json(out))
}

fn descriptor_json(d: &Descriptor, limits: &Limits, budget: &mut Budget) -> Value {
    let filename = d
        .filename
        .as_deref()
        .map(|f| budget.take(f, limits.max_header_value_chars));
    json!({
        "id": d.id,
        "filename": filename,
        "content_type": budget.take(&d.content_type, limits.max_header_value_chars),
        "size": d.size,
        "disposition": d.disposition.as_deref().map(|x| budget.take(x, limits.max_header_value_chars)),
        "inline": d.inline,
        "content_id": d.content_id.as_deref().map(|c| budget.take(c, limits.max_header_value_chars)),
        "embedded_message": d.embedded_message,
        "message_depth": d.message_depth,
    })
}
