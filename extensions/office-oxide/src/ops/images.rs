//! Embedded images: `images.list`, `images.extract`.
//!
//! Images are returned as inert bytes with their own stored media type where it is one the
//! gateway allows (`image/png`, `image/jpeg`), and as `application/octet-stream` otherwise
//! (GIF, BMP, TIFF, EMF, WMF and anything unrecognised). The worker never decodes, renders or
//! resamples an image. Images are numbered from 0 in document order (a repeated use of one
//! stored picture is listed once, where it first appears). Linked (external) images have no
//! bytes: they are listed with their `source_url` and never fetched.

use super::doc::open;
use crate::{Fail, Limits, Output, opts};
use office_oxide::ir::{Element, Image, ImageFormat};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FilterO {
    /// Keep only images in this 0-based section (page, worksheet or slide).
    section: Option<usize>,
    /// Most images to list (default and ceiling: the registered unit limit).
    limit: Option<usize>,
    /// First image index to return.
    #[serde(default)]
    offset: usize,
}

struct Found<'a> {
    index: usize,
    section: usize,
    image: &'a Image,
    byte_len: Option<usize>,
}

/// Walk the IR in document order and find every image, nested ones included (table cells,
/// text boxes, list items).
fn find_images<'a>(doc: &'a office_oxide::ir::DocumentIR) -> Vec<Found<'a>> {
    let mut out = Vec::new();
    for (si, section) in doc.sections.iter().enumerate() {
        let mut stack: Vec<&'a Element> = section.elements.iter().rev().collect();
        while let Some(e) = stack.pop() {
            match e {
                Element::Image(i) => {
                    let index = out.len();
                    out.push(Found {
                        index,
                        section: si,
                        image: i,
                        byte_len: i.byte_len(),
                    });
                }
                Element::TextBox(tb) => stack.extend(tb.content.iter().rev()),
                Element::Footnote(n) | Element::Endnote(n) => stack.extend(n.content.iter().rev()),
                Element::Table(t) => {
                    for row in t.rows.iter().rev() {
                        for cell in row.cells.iter().rev() {
                            stack.extend(cell.content.iter().rev());
                        }
                    }
                }
                Element::List(l) => push_list(&mut stack, l),
                _ => {}
            }
        }
        if let Some(notes) = &section.speaker_notes {
            stack.extend(notes.iter().rev());
            while let Some(e) = stack.pop() {
                match e {
                    Element::Image(i) => {
                        let index = out.len();
                        out.push(Found {
                            index,
                            section: si,
                            image: i,
                            byte_len: i.byte_len(),
                        });
                    }
                    Element::Table(t) => {
                        for row in t.rows.iter().rev() {
                            for cell in row.cells.iter().rev() {
                                stack.extend(cell.content.iter().rev());
                            }
                        }
                    }
                    Element::List(l) => push_list(&mut stack, l),
                    Element::TextBox(tb) => stack.extend(tb.content.iter().rev()),
                    _ => {}
                }
            }
        }
    }
    out
}

fn push_list<'a>(stack: &mut Vec<&'a Element>, l: &'a office_oxide::ir::List) {
    for item in l.items.iter().rev() {
        stack.extend(item.content.iter().rev());
        if let Some(n) = &item.nested {
            push_list(stack, n);
        }
    }
}

fn format_name(f: &Option<ImageFormat>) -> Value {
    json!(f.as_ref().map(|f| f.extension()))
}

fn describe(f: &Found) -> Value {
    let i = f.image;
    json!({
        "index": f.index,
        "section": f.section,
        "alt_text": i.alt_text,
        "format": format_name(&i.format),
        "size": f.byte_len,
        "pixel_width": i.pixel_width,
        "pixel_height": i.pixel_height,
        "display_width_emu": i.display_width_emu,
        "display_height_emu": i.display_height_emu,
        "decorative": i.decorative,
        "hyperlink": i.hyperlink,
        "source_url": i.source_url,
        "has_bytes": f.byte_len.is_some(),
    })
}

pub fn list(options: Value, data: Vec<u8>, limits: &Limits) -> Result<Output, Fail> {
    let o: FilterO = opts(options)?;
    let opened = open(data, limits)?;
    let ir = opened.doc.to_ir();
    if let Some(section) = o.section
        && section >= ir.sections.len()
    {
        return Err(Fail::new(
            "section_out_of_range",
            format!(
                "section {section} does not exist; the document has {} sections",
                ir.sections.len()
            ),
        ));
    }
    let found: Vec<Found> = find_images(&ir)
        .into_iter()
        .filter(|f| o.section.is_none_or(|s| f.section == s))
        .collect();
    let limit = o.limit.unwrap_or(limits.max_units).min(limits.max_units);
    let total_bytes: u64 = found
        .iter()
        .filter_map(|f| f.byte_len)
        .map(|n| n as u64)
        .sum();
    let page: Vec<Value> = found
        .iter()
        .skip(o.offset)
        .take(limit)
        .map(describe)
        .collect();
    let more = found.len() > o.offset.saturating_add(limit);
    Ok(Output::json(json!({
        "format": opened.kind.name(),
        "image_count": found.len(),
        "total_bytes": total_bytes,
        "offset": o.offset,
        "images": page,
        "more": more,
        "warnings": ir.metadata.warnings.iter().take(200).map(|w| w.chars().take(300).collect::<String>()).collect::<Vec<_>>(),
        "damage": super::doc::damage_json(&opened.doc, 200),
    })))
}

/// The media type an image's stored bytes are served with: PNG and JPEG under their own
/// types, everything else inert.
fn media_type(f: &Option<ImageFormat>, data: &[u8]) -> &'static str {
    let is_png = matches!(f, Some(ImageFormat::Png)) || data.starts_with(&[0x89, b'P', b'N', b'G']);
    let is_jpeg = matches!(f, Some(ImageFormat::Jpeg)) || data.starts_with(&[0xFF, 0xD8, 0xFF]);
    if is_png {
        "image/png"
    } else if is_jpeg {
        "image/jpeg"
    } else {
        "application/octet-stream"
    }
}

pub fn extract(options: Value, data: Vec<u8>, limits: &Limits) -> Result<Output, Fail> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct O {
        index: u32,
    }
    let o: O = opts(options)?;
    let opened = open(data, limits)?;
    let ir = opened.doc.to_ir();
    let found = find_images(&ir);
    let Some(f) = found.get(o.index as usize) else {
        return Err(Fail::new(
            "not_found",
            format!(
                "the document has {} images; there is no image {}",
                found.len(),
                o.index
            ),
        ));
    };
    let Some(bytes) = f.image.data.as_ref() else {
        return Err(Fail::new(
            "not_found",
            "this image is linked, not embedded: the document does not carry its bytes (the link is never fetched)",
        ));
    };
    if bytes.len() > limits.max_image_bytes {
        return Err(Fail::limit(format!(
            "the image is {} bytes, larger than the {} byte image limit",
            bytes.len(),
            limits.max_image_bytes
        )));
    }
    let content_type = media_type(&f.image.format, bytes);
    let meta = json!({
        "index": f.index,
        "section": f.section,
        "format": format_name(&f.image.format),
        "size": bytes.len(),
        "alt_text": f.image.alt_text,
        "pixel_width": f.image.pixel_width,
        "pixel_height": f.image.pixel_height,
    });
    Ok(Output::bytes(content_type, meta, bytes.clone()))
}
