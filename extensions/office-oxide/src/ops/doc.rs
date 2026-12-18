//! Opening a document from memory and describing it: `document.info`.

use crate::{Fail, Limits, Output, opts};
use office_oxide::Document;
use office_oxide::format::DocumentFormat;
use office_oxide::options::{DamageKind, ParseOptions};
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::Cursor;

/// The six formats Office Oxide reads, as this extension advertises them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Doc,
    Docx,
    Xls,
    Xlsx,
    Ppt,
    Pptx,
}
impl Kind {
    pub fn of(f: DocumentFormat) -> Kind {
        match f {
            DocumentFormat::Doc => Kind::Doc,
            DocumentFormat::Docx => Kind::Docx,
            DocumentFormat::Xls => Kind::Xls,
            DocumentFormat::Xlsx => Kind::Xlsx,
            DocumentFormat::Ppt => Kind::Ppt,
            DocumentFormat::Pptx => Kind::Pptx,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Kind::Doc => "doc",
            Kind::Docx => "docx",
            Kind::Xls => "xls",
            Kind::Xlsx => "xlsx",
            Kind::Ppt => "ppt",
            Kind::Pptx => "pptx",
        }
    }
    /// Whether this format carries worksheets.
    pub fn is_workbook(self) -> bool {
        matches!(self, Kind::Xls | Kind::Xlsx)
    }
    /// Whether this format carries slides.
    pub fn is_deck(self) -> bool {
        matches!(self, Kind::Ppt | Kind::Pptx)
    }
}

/// A document opened from the request bytes. Nothing about it is held after the call.
pub struct Opened {
    pub kind: Kind,
    pub input_bytes: u64,
    pub doc: Document,
}

/// Identify the format from the bytes alone, the way Office Oxide decides when opening from a
/// reader: an OOXML package is a zip whose `[Content_Types].xml` names its main part; a legacy
/// Office file is a compound file whose directory holds `WordDocument`, `Workbook`/`Book` or
/// `PowerPoint Document`. Anything else is refused as malformed. The caller's file name is
/// never trusted or needed.
fn sniff(data: &[u8]) -> Option<DocumentFormat> {
    // Zip: local file header of the first entry.
    if data.starts_with(b"PK\x03\x04") {
        let mut archive = zip::ZipArchive::new(Cursor::new(data)).ok()?;
        let mut read_bounded = |name: &str| -> Option<String> {
            use std::io::Read;
            let f = archive.by_name(name).ok()?;
            let mut text = String::new();
            f.take(256 * 1024).read_to_string(&mut text).ok()?;
            Some(text)
        };
        // The package-level relationships name the main part (the one relationship of type
        // officeDocument). Its content type says which application owns the package.
        let main = read_bounded("_rels/.rels").and_then(|rels| {
            for chunk in rels.split("<Relationship") {
                if !chunk.contains("officeDocument\"") {
                    continue;
                }
                let at = chunk.find("Target=\"")?;
                let rest = &chunk[at + 8..];
                let end = rest.find('"')?;
                return Some(rest[..end].trim_start_matches('/').to_string());
            }
            None
        });
        let types = read_bounded("[Content_Types].xml")?;
        let main_lower = main.as_deref().map(str::to_ascii_lowercase);
        // Every `<Override PartName="..." ContentType="..."/>`: the main part's exact content
        // type is matched in full, never as a loose substring. When the package names its main
        // part, only that part's override counts.
        for chunk in types.split("<Override") {
            let Some(part_at) = chunk.find("PartName=\"") else {
                continue;
            };
            let part = &chunk[part_at + 10..];
            let Some(part_end) = part.find('"') else {
                continue;
            };
            let part = part[..part_end].trim_start_matches('/');
            if let Some(main) = &main_lower
                && !part.eq_ignore_ascii_case(main)
            {
                continue;
            }
            let Some(at) = chunk.find("ContentType=\"") else {
                continue;
            };
            let rest = &chunk[at + 13..];
            let Some(end) = rest.find('"') else {
                continue;
            };
            let kind = match &rest[..end] {
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"
                | "application/vnd.openxmlformats-officedocument.wordprocessingml.template.main+xml"
                | "application/vnd.ms-word.document.macroEnabled.main+xml"
                | "application/vnd.ms-word.template.macroEnabledTemplate.main+xml" => {
                    Some(DocumentFormat::Docx)
                }
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"
                | "application/vnd.openxmlformats-officedocument.spreadsheetml.template.main+xml"
                | "application/vnd.ms-excel.sheet.macroEnabled.main+xml"
                | "application/vnd.ms-excel.template.macroEnabled.main+xml"
                | "application/vnd.ms-excel.addin.macroEnabled.main+xml" => {
                    Some(DocumentFormat::Xlsx)
                }
                "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"
                | "application/vnd.openxmlformats-officedocument.presentationml.slideshow.main+xml"
                | "application/vnd.openxmlformats-officedocument.presentationml.template.main+xml"
                | "application/vnd.ms-powerpoint.presentation.macroEnabled.main+xml"
                | "application/vnd.ms-powerpoint.slideshow.macroEnabled.main+xml"
                | "application/vnd.ms-powerpoint.template.macroEnabled.main+xml" => {
                    Some(DocumentFormat::Pptx)
                }
                _ => None,
            };
            if kind.is_some() {
                return kind;
            }
        }
        return None;
    }
    // OLE2 compound file.
    if data.starts_with(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]) {
        // The directory is encoded UTF-16LE; scan for the stream names in that encoding so a
        // damaged header that the reader repairs still gets the right format.
        let wide = |name: &str| -> Vec<u8> { name.bytes().flat_map(|b| [b, 0u8]).collect() };
        let has = |name: &str| {
            let needle = wide(name);
            data.windows(needle.len()).any(|w| w == needle.as_slice())
        };
        return if has("WordDocument") {
            Some(DocumentFormat::Doc)
        } else if has("Workbook") || has("Book") {
            Some(DocumentFormat::Xls)
        } else if has("PowerPoint Document") || has("PP97_DUALSTORAGE") {
            Some(DocumentFormat::Ppt)
        } else {
            None
        };
    }
    None
}

/// Open one document from memory under the registered limits. An encrypted document is named
/// as such (Office Oxide decrypts nothing; the default-password feature is not built). Hidden
/// and tracked-deleted text are left out unless asked for.
pub fn open(data: Vec<u8>, limits: &Limits) -> Result<Opened, Fail> {
    open_with(data, limits, false, false)
}

pub fn open_with(
    data: Vec<u8>,
    limits: &Limits,
    include_hidden: bool,
    include_deleted: bool,
) -> Result<Opened, Fail> {
    let input_bytes = data.len() as u64;
    let format = sniff(&data).ok_or_else(|| {
        Fail::new(
            "malformed_document",
            "the document is not a readable DOC, DOCX, XLS, XLSX, PPT or PPTX file",
        )
    })?;
    limits.apply();
    // Report damaged or cut content instead of refusing it: the partial result says what is
    // missing (`warnings`, `text_truncated`, `damage`). Pictures are inflated when used.
    let mut options = ParseOptions::default();
    options.include_hidden_text = include_hidden;
    options.include_deleted_text = include_deleted;
    let doc = Document::from_reader_with(Cursor::new(data), format, &options).map_err(|e| {
        let text = e.to_string();
        if text.contains("password-protected") || text.contains("encrypted") {
            Fail::new(
                "encrypted_document",
                "the document is password protected or its encryption is unsupported",
            )
        } else if text.contains("PackageLimit")
            || text.contains("DecompressionLimit")
            || text.contains("limit")
        {
            Fail::limit(format!(
                "the document exceeds an extraction limit: {}",
                first_line(&text)
            ))
        } else {
            Fail::new(
                "malformed_document",
                format!(
                    "the document could not be parsed as {}: {}",
                    Kind::of(format).name().to_uppercase(),
                    first_line(&text)
                ),
            )
        }
    })?;
    Ok(Opened {
        kind: Kind::of(format),
        input_bytes,
        doc,
    })
}

/// First line of an upstream error, bounded: its messages never carry document content, and
/// this keeps them from carrying a path or a long dump either.
pub fn first_line(message: &str) -> String {
    message
        .lines()
        .next()
        .unwrap_or("")
        .chars()
        .take(200)
        .collect()
}

/// The damage report as JSON entries, bounded by count.
pub fn damage_json(doc: &Document, max: usize) -> Vec<Value> {
    doc.damage()
        .into_iter()
        .take(max)
        .map(|d| {
            json!({
                "kind": match d.kind {
                    DamageKind::UnreadablePart => "unreadable_part",
                    DamageKind::Truncated => "truncated",
                    DamageKind::Recovered => "recovered",
                    #[allow(unreachable_patterns)]
                    _ => "other",
                },
                "part": d.part,
                "detail": d.detail.chars().take(300).collect::<String>(),
            })
        })
        .collect()
}

/// Document metadata as JSON: the properties Office Oxide reads, the flags, and the custom
/// properties. Never the thumbnail bytes.
pub fn metadata_json(meta: &office_oxide::ir::Metadata) -> Value {
    json!({
        "format": meta.format.extension(),
        "title": meta.title,
        "author": meta.author,
        "subject": meta.subject,
        "keywords": meta.keywords,
        "description": meta.description,
        "category": meta.category,
        "company": meta.company,
        "manager": meta.manager,
        "created": meta.created,
        "modified": meta.modified,
        "last_modified_by": meta.last_modified_by,
        "revision": meta.revision,
        "content_status": meta.content_status,
        "language": meta.language,
        "has_macros": meta.has_macros,
        "has_digital_signature": meta.has_digital_signature,
        "has_thumbnail": meta.thumbnail.is_some(),
        "custom_properties": meta.custom_properties.iter().take(200).map(|p| json!({"name": p.name, "value": p.value, "type": p.value_type})).collect::<Vec<_>>(),
        "defined_names": meta.defined_names.iter().take(500).map(|n| json!({"name": n.name, "value": n.value, "local_sheet_id": n.local_sheet_id, "hidden": n.hidden})).collect::<Vec<_>>(),
    })
}

pub fn info(options: Value, data: Vec<u8>, limits: &Limits) -> Result<Output, Fail> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct O {}
    let _: O = opts(options)?;
    let opened = open(data, limits)?;
    let doc = &opened.doc;
    let ir = doc.to_ir();
    let meta = &ir.metadata;
    let mut kinds: std::collections::BTreeMap<&'static str, usize> = Default::default();
    for element in ir.sections.iter().flat_map(|s| &s.elements) {
        *kinds.entry(element_kind(element)).or_default() += 1;
    }
    let sections: Vec<Value> = ir
        .sections
        .iter()
        .take(limits.max_sections)
        .enumerate()
        .map(|(i, s)| {
            let mut v = json!({
                "index": i,
                "title": s.title,
                "element_count": s.elements.len(),
                "hidden": s.hidden,
                "has_speaker_notes": s.speaker_notes.is_some(),
            });
            if let Some(kind) = s.sheet_kind {
                v["sheet_kind"] = json!(sheet_kind_name(kind));
            }
            v
        })
        .collect();
    Ok(Output::json(json!({
        "format": opened.kind.name(),
        "input_bytes": opened.input_bytes,
        "metadata": metadata_json(meta),
        "section_count": ir.sections.len(),
        "sections": sections,
        "section_kinds": kinds,
        "warnings": meta.warnings.iter().take(200).map(|w| w.chars().take(300).collect::<String>()).collect::<Vec<_>>(),
        "text_truncated": meta.text_truncated,
        "damage": damage_json(doc, 200),
    })))
}

pub fn element_kind(e: &office_oxide::ir::Element) -> &'static str {
    use office_oxide::ir::Element::*;
    match e {
        Heading(_) => "heading",
        Paragraph(_) => "paragraph",
        Table(_) => "table",
        List(_) => "list",
        Image(_) => "image",
        ThematicBreak => "thematic_break",
        TextBox(_) => "text_box",
        PageBreak => "page_break",
        ColumnBreak => "column_break",
        Footnote(_) => "footnote",
        Endnote(_) => "endnote",
        CodeBlock(_) => "code_block",
        Shape(_) => "shape",
        _ => "other",
    }
}

pub fn sheet_kind_name(kind: office_oxide::ir::SheetKind) -> &'static str {
    use office_oxide::ir::SheetKind;
    match kind {
        SheetKind::Worksheet => "worksheet",
        SheetKind::Macro => "macro",
        SheetKind::Chart => "chart",
        SheetKind::Dialog => "dialog",
        #[allow(unreachable_patterns)]
        _ => "other",
    }
}
