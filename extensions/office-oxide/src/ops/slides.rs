//! Presentations: `slides.list`.
//!
//! A presentation's slides are the document's sections. Each slide is described with its
//! 0-based index, its title (the slide's first heading when it has one), its text in reading
//! order, its speaker notes when it has them, and whether it is hidden, carries an image, a
//! table or a chart. Notes and hidden slides are included; nothing is rendered or played.

use crate::{Fail, Limits, Output, opts};
use office_oxide::ir::{Element, InlineContent, Section};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListO {
    /// Include speaker notes for each slide (default true).
    notes: Option<bool>,
    /// Most slides per page (default and ceiling: the registered section limit).
    limit: Option<usize>,
    /// First slide index to return.
    #[serde(default)]
    offset: usize,
    #[serde(default)]
    include_hidden: bool,
    #[serde(default)]
    include_deleted: bool,
}

fn plain(elements: &[Element], out: &mut Vec<String>, chars: &mut usize) {
    for e in elements {
        if *chars == 0 {
            return;
        }
        let text = match e {
            Element::Heading(h) => Some(inline(&h.content, chars)),
            Element::Paragraph(p) => Some(inline(&p.content, chars)),
            Element::CodeBlock(c) => Some(take_text(&c.content, chars)),
            Element::TextBox(tb) => {
                plain(&tb.content, out, chars);
                continue;
            }
            Element::List(l) => {
                for item in &l.items {
                    plain(&item.content, out, chars);
                }
                continue;
            }
            Element::Footnote(n) | Element::Endnote(n) => {
                plain(&n.content, out, chars);
                continue;
            }
            _ => None,
        };
        if let Some(t) = text
            && !t.is_empty()
        {
            out.push(t);
        }
    }
}

fn take_text(text: &str, chars: &mut usize) -> String {
    let t: String = text.chars().take(*chars).collect();
    *chars = chars.saturating_sub(t.chars().count());
    t
}

fn inline(content: &[InlineContent], chars: &mut usize) -> String {
    let mut s = String::new();
    for item in content {
        match item {
            InlineContent::Text(t) => s.push_str(&take_text(&t.text, chars)),
            InlineContent::LineBreak => s.push('\n'),
            _ => {}
        }
    }
    s
}

fn counts(elements: &[Element], out: &mut Counts) {
    for e in elements {
        match e {
            Element::Image(_) => out.images += 1,
            Element::Table(_) => out.tables += 1,
            Element::Shape(_) => out.shapes += 1,
            Element::TextBox(tb) => counts(&tb.content, out),
            Element::List(l) => {
                for i in &l.items {
                    counts(&i.content, out);
                }
            }
            _ => {}
        }
    }
}

#[derive(Default)]
struct Counts {
    images: usize,
    tables: usize,
    shapes: usize,
}

fn slide_entry(
    kind: &str,
    section: &Section,
    index: usize,
    with_notes: bool,
    budget: &mut usize,
) -> Value {
    let mut counts_ = Counts::default();
    counts(&section.elements, &mut counts_);
    let title = section.title.clone().or_else(|| {
        section.elements.iter().find_map(|e| match e {
            Element::Heading(h) => {
                let mut c = usize::MAX;
                let t = inline(&h.content, &mut c);
                (!t.is_empty()).then_some(t)
            }
            _ => None,
        })
    });
    let mut lines = Vec::new();
    plain(&section.elements, &mut lines, budget);
    let mut v = json!({
        "index": index,
        "kind": kind,
        "title": title,
        "text": lines.join("\n"),
        "hidden": section.hidden,
        "image_count": counts_.images,
        "table_count": counts_.tables,
        "shape_count": counts_.shapes,
        "has_notes": section.speaker_notes.as_ref().is_some_and(|n| !n.is_empty()),
    });
    if with_notes {
        let mut note_lines = Vec::new();
        if let Some(notes) = &section.speaker_notes {
            plain(notes, &mut note_lines, budget);
        }
        v["notes"] = json!(note_lines.join("\n"));
    }
    if section
        .elements
        .iter()
        .any(|e| matches!(e, Element::TextBox(_)))
    {
        v["has_text_box"] = json!(true);
    }
    v
}

pub fn list(options: Value, data: Vec<u8>, limits: &Limits) -> Result<Output, Fail> {
    let o: ListO = opts(options)?;
    let opened = super::doc::open_with(data, limits, o.include_hidden, o.include_deleted)?;
    if !opened.kind.is_deck() {
        return Err(Fail::options(format!(
            "`slides.list` reads a presentation (PPT or PPTX); this document is {}",
            opened.kind.name().to_uppercase()
        )));
    }
    let ir = opened.doc.to_ir();
    let limit = o
        .limit
        .unwrap_or(limits.max_sections)
        .min(limits.max_sections);
    let with_notes = o.notes.unwrap_or(true);
    let mut budget = limits.max_text_output_chars;
    let mut slides = Vec::new();
    let mut more = false;
    for (i, s) in ir.sections.iter().enumerate().skip(o.offset) {
        if slides.len() >= limit {
            more = true;
            break;
        }
        slides.push(slide_entry("slide", s, i, with_notes, &mut budget));
        if budget == 0 {
            more = ir.sections.len() > i + 1;
            break;
        }
    }
    let cut = more;
    let mut warnings: Vec<String> = ir
        .metadata
        .warnings
        .iter()
        .take(200)
        .map(|w| w.chars().take(300).collect())
        .collect();
    if cut {
        warnings.push(
            "the slides were cut at the registered slide or text ceiling; use offset and limit to page through them".into(),
        );
    }
    Ok(Output::json(json!({
        "format": opened.kind.name(),
        "slide_count": ir.sections.len(),
        "offset": o.offset,
        "slides": slides,
        "more": more,
        "truncated": cut,
        "text_truncated": ir.metadata.text_truncated || cut,
        "warnings": warnings,
        "damage": super::doc::damage_json(&opened.doc, 200),
    })))
}
