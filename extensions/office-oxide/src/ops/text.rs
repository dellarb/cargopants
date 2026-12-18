//! Plain text and Markdown: `text.extract`, `text.markdown`.
//!
//! Plain text is the IR rendered by Office Oxide's own plain-text renderer: a form feed
//! (`\u{c}`) marks a page, worksheet or slide boundary, exactly as the upstream renderer
//! writes it; the worker never rewrites content. Markdown renders the structured IR (or a
//! workbook sheet by sheet), so headings, tables and lists keep their Markdown structure.
//! Embedded images are never inlined unless asked for, and never by default.

use super::doc::{Opened, damage_json, open_with};
use crate::{Fail, Limits, Output, opts};
use office_oxide::Document;
use office_oxide::ir_render::{ImageEmbed, MarkdownOptions};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TextO {
    /// Keep text formatted as hidden (Word `w:vanish`, PowerPoint hidden runs). Off by default.
    #[serde(default)]
    include_hidden: bool,
    /// Keep text a tracked change deleted. Off by default.
    #[serde(default)]
    include_deleted: bool,
    /// Refuse a document whose extraction is known to be incomplete (damaged parts or a limit
    /// cut) with `limit_exceeded` instead of returning the partial result with warnings.
    #[serde(default)]
    strict: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MarkdownO {
    #[serde(default)]
    include_hidden: bool,
    #[serde(default)]
    include_deleted: bool,
    #[serde(default)]
    strict: bool,
    /// Inline embedded images as base64 `data:` payloads at their position. Off by default:
    /// images are described by alt text only. Bounded by the output limit.
    #[serde(default)]
    embed_images: bool,
}

/// Refuse a result whose own report says content is missing, when the caller asked for strict.
fn strict_check(doc: &Document) -> Result<(), Fail> {
    let losses: Vec<String> = doc
        .damage()
        .into_iter()
        .filter(|d| d.is_loss())
        .take(5)
        .map(|d| d.to_string().chars().take(200).collect())
        .collect();
    if !losses.is_empty() {
        return Err(Fail::limit(format!(
            "the document could only be read partially: {}",
            losses.join("; ")
        )));
    }
    Ok(())
}

fn bounded(mut text: String, limit: usize) -> (String, bool) {
    let truncated = text.chars().count() > limit;
    if truncated {
        text = text.chars().take(limit).collect();
    }
    (text, truncated)
}

fn notes(warnings: Vec<String>) -> Vec<String> {
    warnings
        .into_iter()
        .take(200)
        .map(|w| w.chars().take(300).collect())
        .collect()
}

pub fn extract(options: Value, data: Vec<u8>, limits: &Limits) -> Result<Output, Fail> {
    let o: TextO = opts(options)?;
    let opened = open_with(data, limits, o.include_hidden, o.include_deleted)?;
    if o.strict {
        strict_check(&opened.doc)?;
    }
    let ir = opened.doc.to_ir();
    let full = ir.plain_text();
    let (text, cut) = bounded(full, limits.max_text_output_chars);
    let mut warnings = ir.metadata.warnings.clone();
    if cut {
        warnings.push(format!(
            "text truncated at {} characters (its own text budget)",
            limits.max_text_output_chars
        ));
    }
    Ok(Output::json(json!({
        "format": opened.kind.name(),
        "text": text,
        "char_count": text.chars().count(),
        "section_count": ir.sections.len(),
        "text_truncated": ir.metadata.text_truncated || cut,
        "warnings": notes(warnings),
        "damage": damage_json(&opened.doc, 200),
    })))
}

pub fn markdown(options: Value, data: Vec<u8>, limits: &Limits) -> Result<Output, Fail> {
    let o: MarkdownO = opts(options)?;
    let Opened { kind, doc, .. } = open_with(data, limits, o.include_hidden, o.include_deleted)?;
    if o.strict {
        strict_check(&doc)?;
    }
    let embed = if o.embed_images {
        ImageEmbed::Base64
    } else {
        ImageEmbed::None
    };
    // A workbook renders a sheet at a time (bounded memory); the other formats build the
    // document once. A result beyond the output ceiling is cut at the text budget and says so;
    // the gateway's output limit is the hard backstop.
    let mut buf: Vec<u8> = Vec::new();
    {
        let mut sink = std::io::Cursor::new(&mut buf);
        doc.write_markdown_with(MarkdownOptions { image_embed: embed }, &mut sink)
            .map_err(|_| Fail::new("internal", "the markdown result could not be written"))?;
    }
    let (text, cut) = bounded(
        String::from_utf8_lossy(&buf).into_owned(),
        limits.max_text_output_chars,
    );
    let mut warnings: Vec<String> = Vec::new();
    let mut truncated = cut;
    if let Some(xlsx) = doc.as_xlsx() {
        for sheet in xlsx.sheets_ir() {
            warnings.extend(sheet.warnings);
            truncated |= sheet.text_truncated;
        }
    }
    if cut {
        warnings.push(format!(
            "markdown truncated at {} characters (its own text budget)",
            limits.max_text_output_chars
        ));
    }
    Ok(Output::json(json!({
        "format": kind.name(),
        "text": text,
        "char_count": text.chars().count(),
        "text_truncated": truncated,
        "warnings": notes(warnings),
        "damage": damage_json(&doc, 200),
    })))
}
