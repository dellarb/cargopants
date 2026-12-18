//! `attachments.list` and `attachments.extract` (MSG).
//!
//! Listing returns descriptors only — never attachment bytes: `id` (deterministic for the
//! same message: `a.N`, or `a.N.M` inside an embedded message), `filename` (untrusted
//! metadata, never a path), `content_type`, `size` (decoded bytes), `disposition` (`inline`
//! or `attachment`), `inline`, `content_id`, `embedded_message` and `message_depth`.
//!
//! Extraction takes the original message and one identifier from that listing and returns
//! the decoded bytes as a bounded, inert binary reply (`application/octet-stream`), with the
//! descriptor and the message metadata in `Extension-Meta`. Nothing is written anywhere and
//! no other extension is invoked on the result.

use super::inspect::summary_of;
use super::message::*;
use crate::{Fail, Limits, Output};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListO {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExtractO {
    id: String,
}

fn descriptor_json(d: &Descriptor, limits: &Limits, budget: &mut Budget) -> Value {
    let filename = d
        .filename
        .as_deref()
        .map(|f| budget.take(f, limits.max_header_value_chars));
    let ctype = d
        .content_type
        .as_deref()
        .map(|c| budget.take(c, limits.max_header_value_chars));
    let content_id = d
        .content_id
        .as_deref()
        .map(|c| budget.take(c, limits.max_header_value_chars));
    json!({
        "id": d.id,
        "filename": filename,
        "content_type": ctype,
        "size": d.size,
        "disposition": d.disposition,
        "inline": d.inline,
        "content_id": content_id,
        "embedded_message": d.embedded_message,
        "message_depth": d.message_depth,
    })
}

pub fn list(options: Value, data: Vec<u8>, limits: &Limits) -> Result<Output, Fail> {
    let _: ListO = crate::opts(options)?;
    let msg = parse(&data, limits)?;
    let mut warnings = Warnings::default();
    let mut email = summary_of(&msg, limits, &mut warnings);
    let mut prefix = Vec::new();
    let (list, _) = super::message::descriptors(&msg, limits, &mut prefix, 1, &mut warnings);
    let total = list.len();
    let more = total > limits.max_listed.min(limits.max_attachments);
    let list = if more {
        warnings.add(
            "list_truncated",
            "more attachments and embedded messages than the listing limit; the rest are omitted",
        );
        &list[..limits.max_listed.min(limits.max_attachments)]
    } else {
        &list[..]
    };
    let mut metadata = Budget::new(limits.max_metadata_chars);
    let attachments: Vec<Value> = list
        .iter()
        .map(|d| descriptor_json(d, limits, &mut metadata))
        .collect();
    if metadata.cut {
        warnings.add(
            "metadata_truncated",
            "attachment descriptors exceed the metadata budget; values are cut",
        );
    }
    let attachment_count = list.iter().filter(|d| !d.embedded_message).count();
    let embedded_count = list.iter().filter(|d| d.embedded_message).count();
    if let Some(obj) = email.as_object_mut() {
        obj.insert("attachments".into(), json!(attachments));
        obj.insert("listed".into(), json!(list.len()));
        obj.insert("more".into(), json!(more));
        obj.insert("attachment_count".into(), json!(attachment_count));
        obj.insert("embedded_message_count".into(), json!(embedded_count));
        if warnings.0.iter().any(|(c, _)| is_truncation(c)) {
            obj.insert("truncated".into(), json!(true));
        }
        obj.insert("warnings".into(), warnings.json());
    }
    Ok(Output::json(email))
}

pub fn extract(options: Value, data: Vec<u8>, limits: &Limits) -> Result<Output, Fail> {
    let o: ExtractO = crate::opts(options)?;
    if !valid_id(&o.id) {
        return Err(Fail::options(
            "id must be an attachment identifier from attachments.list (a.0, a.0.1, ...)",
        ));
    }
    let msg = parse(&data, limits)?;
    let mut warnings = Warnings::default();
    let email = summary_of(&msg, limits, &mut warnings);
    // Parse the path out of the validated identifier: `a.N(.N)*`.
    let path: Vec<usize> =
        o.id.split('.')
            .skip(1)
            .map(|p| p.parse::<usize>().unwrap_or(usize::MAX))
            .collect();
    let mut prefix = Vec::new();
    let (list, _) = super::message::descriptors(&msg, limits, &mut prefix, 1, &mut warnings);
    let Some(d) = list.iter().find(|d| d.id == o.id) else {
        return Err(Fail::new(
            "not_found",
            "the message has no attachment with that id; list them with attachments.list",
        ));
    };
    let cap = limits
        .max_attachment_bytes
        .min(limits.max_attachment_output_bytes);
    if d.size > cap {
        return Err(Fail::limit(
            "the attachment is larger than the per-attachment limit",
        ));
    }
    let Some((bytes, depth)) = resolve_payload(&msg, &path, limits) else {
        return Err(Fail::new(
            "not_found",
            "the message has no attachment with that id; list them with attachments.list",
        ));
    };
    if bytes.len() > cap {
        return Err(Fail::limit(
            "the attachment is larger than the per-attachment limit",
        ));
    }
    let mut budget = Budget::new(limits.max_metadata_chars);
    let descriptor = descriptor_json(d, limits, &mut budget);
    let meta = json!({
        "id": d.id,
        "filename": descriptor["filename"],
        "content_type": descriptor["content_type"],
        "size": bytes.len(),
        "disposition": d.disposition,
        "inline": d.inline,
        "content_id": descriptor["content_id"],
        "embedded_message": d.embedded_message,
        "message_depth": depth,
        "message_id": email["message_id"],
        "truncated": false,
    });
    Ok(Output::bytes("application/octet-stream", meta, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_a_or_dotted_indexes() {
        for ok in ["a.0", "a.0.1", "a.12.3.4", "a.0.0"] {
            assert!(valid_id(ok), "{ok}");
        }
        for bad in [
            "m", "", "x", "a.", ".a", "a..1", "a.01", "a.x", "a.-1", "a/1", "a 1", "a.1.",
        ] {
            assert!(!valid_id(bad), "{bad}");
        }
        assert!(!valid_id(&format!("a.{}", "1".repeat(70))));
        assert_eq!(id_of(&[0]), "a.0");
        assert_eq!(id_of(&[2, 1, 0]), "a.2.1.0");
    }
}
