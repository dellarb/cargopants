//! `attachments.list` and `attachments.extract`.
//!
//! Listing returns descriptors only — never attachment bytes: `id` (deterministic for the
//! same message), `filename` (untrusted metadata, never a path), `content_type`,
//! `size` (decoded bytes), `disposition`, `inline`, `content_id`, `embedded_message` and
//! `message_depth` (0 for the message's own parts, higher inside an embedded message).
//!
//! Extraction takes the original message and one identifier from that listing and returns
//! the decoded bytes as a bounded, inert binary reply (`application/octet-stream`), with the
//! descriptor and the message metadata in `Extension-Meta`. Nothing is written anywhere and
//! no other extension is invoked on the result.

use super::inspect::summary;
use super::message::*;
use crate::{Fail, Limits, Output};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListO {}

/// The identifier syntax the worker accepts: `m` or `m.N(.N)*` with small positive indexes.
fn valid_id(id: &str) -> bool {
    if id.len() > 64 {
        return false;
    }
    let mut parts = id.split('.');
    if parts.next() != Some("m") {
        return false;
    }
    let mut n = 0usize;
    for p in parts {
        n += 1;
        if p.is_empty() || p.len() > 6 || !p.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        if p.parse::<u32>().is_err() || p.starts_with('0') {
            return false;
        }
    }
    n <= 32
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExtractO {
    id: String,
}

/// Collect descriptors plus any warnings the walk produced.
pub fn collect(
    msg: &mail_parser::Message<'_>,
    limits: &Limits,
    warnings: &mut Warnings,
) -> Vec<Descriptor> {
    descriptors(msg, limits, warnings)
}

fn descriptor_json(d: &Descriptor, limits: &Limits, budget: &mut Budget) -> Value {
    let filename = d
        .filename
        .as_deref()
        .map(|f| budget.take(f, limits.max_header_value_chars));
    let ctype = budget.take(&d.content_type, limits.max_header_value_chars);
    let content_id = d
        .content_id
        .as_deref()
        .map(|c| budget.take(c, limits.max_header_value_chars));
    let disposition = d
        .disposition
        .as_deref()
        .map(|x| budget.take(x, limits.max_header_value_chars));
    json!({
        "id": d.id,
        "filename": filename,
        "content_type": ctype,
        "size": d.size,
        "disposition": disposition,
        "inline": d.inline,
        "content_id": content_id,
        "embedded_message": d.embedded_message,
        "message_depth": d.message_depth,
    })
}

pub fn list(options: Value, data: Vec<u8>, limits: &Limits) -> Result<Output, Fail> {
    let _: ListO = crate::opts(options)?;
    let msg = parse(&data, limits).ok_or_else(refuse_empty)?;
    let mut warnings = Warnings::default();
    let mut email = summary(&msg, limits, &mut warnings);
    let mut walk_warnings = Warnings::default();
    let mut list = collect(&msg, limits, &mut walk_warnings);
    let total = list.len();
    let more = total > limits.max_listed;
    if more {
        list.truncate(limits.max_listed);
        walk_warnings.add(
            "list_truncated",
            "more attachments and embedded messages than the listing limit; the rest are omitted",
        );
    }
    for (c, m) in &walk_warnings.0 {
        warnings.add(c, m);
    }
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
        if warnings
            .0
            .iter()
            .any(|(c, _)| super::inspect::is_truncation(c))
        {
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
            "id must be an attachment identifier from attachments.list (m, m.1, m.1.2, ...)",
        ));
    }
    let msg = parse(&data, limits).ok_or_else(refuse_empty)?;
    let mut warnings = Warnings::default();
    let email = summary(&msg, limits, &mut warnings);
    let mut walk_warnings = Warnings::default();
    let list = collect(&msg, limits, &mut walk_warnings);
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
    let Some((_part, bytes)) = attachment_bytes(&msg, &o.id, limits) else {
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
        "message_depth": d.message_depth,
        "message_id": email["message_id"],
        "truncated": false,
    });
    Ok(Output::bytes(
        "application/octet-stream",
        meta,
        bytes.to_vec(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_m_or_dotted_indexes() {
        for ok in ["m", "m.1", "m.1.2", "m.12.3.4"] {
            assert!(valid_id(ok), "{ok}");
        }
        for bad in [
            "", "x", "m.", ".m", "m..1", "m.0", "m.01", "m.a", "m.-1", "m/1", "m 1",
        ] {
            assert!(!valid_id(bad), "{bad}");
        }
        assert!(!valid_id(&format!("m.{}", "1".repeat(70))));
    }
}
