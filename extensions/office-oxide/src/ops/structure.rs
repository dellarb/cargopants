//! Structure: `structure.get`, `paragraphs.list`, `tables.list`.
//!
//! The results are a bounded projection of Office Oxide's format-agnostic document IR.
//! Section boundaries are pages (Word), parts, worksheets and slides; every section is
//! numbered from 0 in document order and carries a kind. Results are cut, never grown: a
//! document beyond the configured node, unit or section ceilings returns what was read with
//! `truncated: true` and a warning, and the extraction's own cuts and repairs are reported in
//! `warnings`, `text_truncated` and `damage`.

use super::doc::{Kind, damage_json, open};
use crate::{Fail, Limits, Output, opts};
use office_oxide::ir::{
    DocumentIR, Element, Heading, InlineContent, List, Paragraph, Section, Table,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FilterO {
    /// Keep only elements whose section has this 0-based index (a page, worksheet or slide).
    section: Option<usize>,
    /// Keep only elements nested inside a table.
    #[serde(default)]
    in_table: bool,
    /// First unit to return (paging through a long result).
    #[serde(default)]
    offset: usize,
    /// Most units to return (default and ceiling: the registered unit limit).
    limit: Option<usize>,
    #[serde(default)]
    include_hidden: bool,
    #[serde(default)]
    include_deleted: bool,
}

/// The node budget a projection spends. Once `nodes` or `chars` is spent, projection stops and
/// reports a cut.
pub struct Budget {
    pub nodes: usize,
    pub chars: usize,
    pub cut: bool,
}
impl Budget {
    pub fn new(limits: &Limits) -> Budget {
        Budget {
            nodes: limits.max_nodes,
            chars: limits.max_text_output_chars,
            cut: false,
        }
    }
    /// Spend one node (a heading, paragraph, table, row, cell, list or image). `false` once
    /// the budget is gone.
    pub fn node(&mut self) -> bool {
        if self.nodes == 0 {
            self.cut = true;
            return false;
        }
        self.nodes -= 1;
        true
    }
    /// Take at most `text` (bounded to what is left of the character budget).
    pub fn text(&mut self, text: &str) -> String {
        let take = text.chars().take(self.chars);
        let out: String = take.collect();
        if out.chars().count() < text.chars().count() {
            self.cut = true;
        }
        self.chars = self.chars.saturating_sub(out.chars().count());
        out
    }
    /// Note a cut without spending anything.
    pub fn cut(&mut self) {
        self.cut = true;
    }
}

/// One inline run of a heading or paragraph: its text and the formatting worth keeping.
pub fn inline_json(content: &[InlineContent], budget: &mut Budget) -> (String, Vec<Value>) {
    let mut text = String::new();
    let mut runs = Vec::new();
    for item in content {
        match item {
            InlineContent::Text(span) => {
                let t = budget.text(&span.text);
                text.push_str(&t);
                let mut run = serde_json::Map::new();
                run.insert("text".into(), json!(t));
                if span.bold {
                    run.insert("bold".into(), json!(true));
                }
                if span.italic {
                    run.insert("italic".into(), json!(true));
                }
                if span.strikethrough {
                    run.insert("strikethrough".into(), json!(true));
                }
                if span.underline.is_some() {
                    run.insert("underline".into(), json!(true));
                }
                if let Some(link) = &span.hyperlink {
                    run.insert(
                        "hyperlink".into(),
                        json!(link.chars().take(2000).collect::<String>()),
                    );
                }
                runs.push(Value::Object(run));
            }
            InlineContent::LineBreak => {
                text.push('\n');
                runs.push(json!({"line_break": true}));
            }
            InlineContent::FootnoteRef(r) | InlineContent::EndnoteRef(r) => {
                runs.push(json!({"note_id": r.note_id, "marker": r.marker}));
            }
            InlineContent::CommentStart(a) | InlineContent::CommentRef(a) => {
                runs.push(json!({"comment_id": a.comment_id}));
            }
            _ => {}
        }
    }
    (text, runs)
}

fn heading_json(
    h: &Heading,
    section: usize,
    depth: usize,
    in_table: bool,
    budget: &mut Budget,
) -> Value {
    let (text, runs) = inline_json(&h.content, budget);
    json!({
        "type": "heading",
        "section": section,
        "depth": depth,
        "in_table": in_table,
        "level": h.level,
        "text": text,
        "runs": runs,
    })
}

fn paragraph_json(
    p: &Paragraph,
    section: usize,
    depth: usize,
    in_table: bool,
    budget: &mut Budget,
) -> Value {
    let (text, runs) = inline_json(&p.content, budget);
    let mut v = json!({
        "type": "paragraph",
        "section": section,
        "depth": depth,
        "in_table": in_table,
        "text": text,
        "runs": runs,
    });
    if let Some(style) = &p.style {
        v["style"] = json!(style);
    }
    v
}

fn list_json(l: &List, section: usize, depth: usize, in_table: bool, budget: &mut Budget) -> Value {
    let mut items = Vec::new();
    let mut nested = Vec::new();
    for item in &l.items {
        if !budget.node() {
            break;
        }
        let mut texts = Vec::new();
        for e in &item.content {
            if let Some(t) = element_text(e, budget) {
                texts.push(t);
            }
        }
        items.push(texts.join("\n"));
        if let Some(n) = &item.nested {
            nested.push(nested_list_json(n, section, depth + 1, in_table, budget));
        }
    }
    json!({
        "type": "list",
        "section": section,
        "depth": depth,
        "in_table": in_table,
        "ordered": l.ordered,
        "start_number": l.start_number,
        "items": items,
        "nested": nested,
    })
}

fn nested_list_json(
    l: &List,
    section: usize,
    depth: usize,
    in_table: bool,
    budget: &mut Budget,
) -> Value {
    list_json(l, section, depth, in_table, budget)
}

/// The plain text of a simple block (used for list items, notes, header and footer flow).
pub fn element_text(e: &Element, budget: &mut Budget) -> Option<String> {
    match e {
        Element::Heading(h) => Some(inline_json(&h.content, budget).0),
        Element::Paragraph(p) => Some(inline_json(&p.content, budget).0),
        Element::CodeBlock(c) => Some(budget.text(&c.content)),
        Element::TextBox(t) => Some(elements_text(&t.content, budget)),
        Element::Footnote(n) | Element::Endnote(n) => Some(elements_text(&n.content, budget)),
        _ => None,
    }
}

pub fn elements_text(elements: &[Element], budget: &mut Budget) -> String {
    elements
        .iter()
        .filter_map(|e| element_text(e, budget))
        .collect::<Vec<_>>()
        .join("\n")
}

fn cell_text(cell: &office_oxide::ir::TableCell, budget: &mut Budget) -> String {
    elements_text(&cell.content, budget)
}

pub fn table_json(
    t: &Table,
    section: usize,
    depth: usize,
    in_table: bool,
    budget: &mut Budget,
) -> Value {
    let mut rows = Vec::new();
    let mut truncated_rows = false;
    for row in &t.rows {
        if !budget.node() {
            truncated_rows = true;
            break;
        }
        let mut cells = Vec::new();
        for cell in &row.cells {
            if !budget.node() {
                truncated_rows = true;
                break;
            }
            let raw = cell_text(cell, budget);
            let text = budget.text(&raw);
            let mut c = json!({"text": text});
            if cell.col_span > 1 {
                c["col_span"] = json!(cell.col_span);
            }
            if cell.row_span > 1 {
                c["row_span"] = json!(cell.row_span);
            }
            if let Some(kind) = cell.data_type {
                c["data_type"] = json!(data_type_name(kind));
            }
            if let Some(formula) = &cell.formula {
                // The formula text only: the cached value above is what Office last computed;
                // nothing is calculated here.
                c["formula"] = json!(formula.chars().take(2000).collect::<String>());
            }
            cells.push(c);
        }
        let mut r = json!({"index": rows.len(), "header": row.is_header, "cells": cells});
        if !row.cells.is_empty() && cells.len() < row.cells.len() || truncated_rows {
            r["truncated"] = json!(true);
        }
        rows.push(r);
    }
    let mut v = json!({
        "type": "table",
        "section": section,
        "depth": depth,
        "in_table": in_table,
        "row_count": t.rows.len(),
        "rows": rows,
    });
    if let Some(caption) = &t.caption {
        v["caption"] = json!(budget.text(caption));
    }
    if truncated_rows {
        v["truncated"] = json!(true);
    }
    v
}

pub fn data_type_name(kind: office_oxide::ir::CellDataType) -> &'static str {
    use office_oxide::ir::CellDataType;
    match kind {
        CellDataType::Text => "text",
        CellDataType::Number => "number",
        CellDataType::Date => "date",
        CellDataType::Boolean => "boolean",
        CellDataType::Error => "error",
        #[allow(unreachable_patterns)]
        _ => "other",
    }
}

/// Every structural element of one section, flattened in document order. Tables are
/// described as tables with their cells' text (their own content is not re-emitted here).
pub fn section_elements(
    section: &Section,
    index: usize,
    budget: &mut Budget,
    out: &mut Vec<Value>,
) {
    walk(&section.elements, index, 0, false, budget, out);
    if let Some(notes) = &section.speaker_notes
        && !notes.is_empty()
        && budget.node()
    {
        let raw = elements_text(notes, budget);
        let text = budget.text(&raw);
        out.push(json!({"type": "speaker_notes", "section": index, "depth": 0, "in_table": false, "text": text}));
    }
}

fn walk(
    elements: &[Element],
    section: usize,
    depth: usize,
    in_table: bool,
    budget: &mut Budget,
    out: &mut Vec<Value>,
) {
    for e in elements {
        if !budget.node() {
            return;
        }
        match e {
            Element::Heading(h) => out.push(heading_json(h, section, depth, in_table, budget)),
            Element::Paragraph(p) => out.push(paragraph_json(p, section, depth, in_table, budget)),
            Element::Table(t) => out.push(table_json(t, section, depth, in_table, budget)),
            Element::List(l) => out.push(list_json(l, section, depth, in_table, budget)),
            Element::Image(i) => out.push(json!({
                "type": "image",
                "section": section,
                "depth": depth,
                "in_table": in_table,
                "alt_text": i.alt_text,
                "format": i.format.as_ref().map(|f| f.extension()),
                "pixel_width": i.pixel_width,
                "pixel_height": i.pixel_height,
                "source_url": i.source_url,
            })),
            Element::TextBox(tb) => {
                out.push(json!({"type": "text_box", "section": section, "depth": depth, "in_table": in_table}));
                walk(&tb.content, section, depth + 1, in_table, budget, out);
            }
            Element::Footnote(n) | Element::Endnote(n) => {
                let note_type = if matches!(e, Element::Footnote(_)) { "footnote" } else { "endnote" };
                let raw = elements_text(&n.content, budget);
                let text = budget.text(&raw);
                out.push(json!({"type": note_type, "section": section, "depth": depth, "in_table": in_table, "id": n.id, "marker": n.marker, "author": n.author, "text": text}));
            }
            Element::CodeBlock(c) => out.push(json!({
                "type": "code_block",
                "section": section,
                "depth": depth,
                "in_table": in_table,
                "language": c.language,
                "text": budget.text(&c.content),
            })),
            Element::ThematicBreak => out.push(json!({"type": "thematic_break", "section": section, "depth": depth, "in_table": in_table})),
            Element::PageBreak => out.push(json!({"type": "page_break", "section": section, "depth": depth, "in_table": in_table})),
            Element::ColumnBreak => out.push(json!({"type": "column_break", "section": section, "depth": depth, "in_table": in_table})),
            Element::Shape(_) => out.push(json!({"type": "shape", "section": section, "depth": depth, "in_table": in_table})),
            _ => {}
        }
    }
}

/// One section's entry for a `sections` array.
pub fn section_json(kind: Kind, section: &Section, index: usize) -> Value {
    let mut v = json!({
        "index": index,
        "title": section.title,
        "kind": if kind.is_workbook() { "worksheet" } else if kind.is_deck() { "slide" } else { "page" },
        "element_count": section.elements.len(),
        "hidden": section.hidden,
        "has_speaker_notes": section.speaker_notes.is_some(),
    });
    if let Some(sk) = section.sheet_kind {
        v["sheet_kind"] = json!(super::doc::sheet_kind_name(sk));
    }
    if let Some(h) = &section.header {
        v["has_header"] = json!(!h.content.is_empty());
    }
    if let Some(f) = &section.footer {
        v["has_footer"] = json!(!f.content.is_empty());
    }
    if let Some(f) = &section.first_page_header {
        v["has_first_page_header"] = json!(!f.content.is_empty());
    }
    if let Some(f) = &section.first_page_footer {
        v["has_first_page_footer"] = json!(!f.content.is_empty());
    }
    v
}

fn sections_of(
    ir: &DocumentIR,
    kind: Kind,
    limits: &Limits,
    budget: &mut Budget,
) -> (Vec<Value>, bool) {
    let mut out = Vec::new();
    let mut cut = false;
    for (i, s) in ir.sections.iter().enumerate() {
        if out.len() >= limits.max_sections {
            cut = true;
            break;
        }
        out.push(section_json(kind, s, i));
    }
    if cut {
        budget.cut();
    }
    (out, cut)
}

pub fn get(options: Value, data: Vec<u8>, limits: &Limits) -> Result<Output, Fail> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct O {
        /// Cap the elements returned; the rest are reported in `elements_truncated`.
        max_elements: Option<usize>,
    }
    let o: O = opts(options)?;
    let opened = open(data, limits)?;
    let ir: DocumentIR = opened.doc.to_ir();
    let mut budget = Budget::new(limits);
    let (sections, sections_cut) = sections_of(&ir, opened.kind, limits, &mut budget);
    let max_elements = o.max_elements.unwrap_or(limits.max_units);
    let mut elements = Vec::new();
    for (i, s) in ir.sections.iter().enumerate().take(limits.max_sections) {
        let mut part = Vec::new();
        section_elements(s, i, &mut budget, &mut part);
        elements.extend(part);
        if budget.cut {
            break;
        }
    }
    let elements_cut = elements.len() > max_elements;
    if elements_cut {
        elements.truncate(max_elements);
        budget.cut();
    }
    let mut warnings: Vec<String> = ir
        .metadata
        .warnings
        .iter()
        .take(200)
        .map(|w| w.chars().take(300).collect())
        .collect();
    if budget.cut {
        warnings.push(format!(
            "the structured result was cut at {} elements or {} characters",
            limits.max_nodes, limits.max_text_output_chars
        ));
    }
    Ok(Output::json(json!({
        "format": opened.kind.name(),
        "metadata": super::doc::metadata_json(&ir.metadata),
        "section_count": ir.sections.len(),
        "sections": sections,
        "element_count": elements.len(),
        "elements": elements,
        "elements_truncated": elements_cut || budget.cut,
        "sections_truncated": sections_cut,
        "text_truncated": ir.metadata.text_truncated || budget.cut,
        "warnings": warnings,
        "damage": damage_json(&opened.doc, 200),
    })))
}

fn filter_section<'a>(ir: &'a DocumentIR, o: &FilterO) -> Result<Vec<&'a Section>, Fail> {
    match o.section {
        Some(i) => ir.sections.get(i).map(|s| vec![s]).ok_or_else(|| {
            Fail::new(
                "section_out_of_range",
                format!(
                    "section {i} does not exist; the document has {} sections",
                    ir.sections.len()
                ),
            )
        }),
        None => Ok(ir.sections.iter().collect()),
    }
}

/// Collect the units of a filtered result (headings and paragraphs, or tables), honouring
/// `offset` and `limit`. Returns the units selected and whether anything was left out.
fn select_units(
    ir: &DocumentIR,
    o: &FilterO,
    limits: &Limits,
    wanted: &[&str],
) -> Result<(Vec<Value>, bool), Fail> {
    let sections = filter_section(ir, o)?;
    let limit = o.limit.unwrap_or(limits.max_units).min(limits.max_units);
    let mut budget = Budget::new(limits);
    // Reading up to `offset + limit` units keeps a page of a long document within bounds.
    let want = o.offset.saturating_add(limit);
    let mut seen = 0usize;
    let mut out = Vec::new();
    let mut more = false;
    'outer: for s in sections {
        let mut part = Vec::new();
        walk(&s.elements, 0, 0, false, &mut budget, &mut part);
        for mut e in part {
            let kind = e["type"].as_str().unwrap_or("").to_string();
            if !wanted.contains(&kind.as_str()) || (o.in_table && e["in_table"] != json!(true)) {
                continue;
            }
            if seen >= want {
                more = true;
                break 'outer;
            }
            if seen >= o.offset {
                e["index"] = json!(seen);
                out.push(e);
            }
            seen += 1;
        }
        if budget.cut {
            break;
        }
    }
    Ok((out, more || budget.cut))
}

fn list_result(
    opened: &super::doc::Opened,
    wanted: &[&str],
    noun: &str,
    count_key: &str,
    options: Value,
    limits: &Limits,
) -> Result<Output, Fail> {
    let o: FilterO = opts(options)?;
    let ir = opened.doc.to_ir();
    let (units, more) = select_units(&ir, &o, limits, wanted)?;
    let cut = o.section.is_none() && more;
    let mut warnings: Vec<String> = ir
        .metadata
        .warnings
        .iter()
        .take(200)
        .map(|w| w.chars().take(300).collect())
        .collect();
    if cut {
        warnings.push(format!(
            "the {noun} were cut at the registered unit or text ceiling; use offset and limit to page through them"
        ));
    }
    let mut v = json!({
        "format": opened.kind.name(),
        count_key: units.len(),
        noun: units,
        "offset": o.offset,
        "truncated": cut,
        "more": more,
        "text_truncated": ir.metadata.text_truncated || cut,
        "warnings": warnings,
        "damage": damage_json(&opened.doc, 200),
    });
    if let Some(index) = o.section {
        v["section"] = json!(index);
    }
    Ok(Output::json(v))
}

pub fn paragraphs(options: Value, data: Vec<u8>, limits: &Limits) -> Result<Output, Fail> {
    let filter: FilterO = opts(options.clone())?;
    let opened =
        super::doc::open_with(data, limits, filter.include_hidden, filter.include_deleted)?;
    list_result(
        &opened,
        &["heading", "paragraph"],
        "paragraphs",
        "paragraph_count",
        options,
        limits,
    )
}

pub fn tables(options: Value, data: Vec<u8>, limits: &Limits) -> Result<Output, Fail> {
    let filter: FilterO = opts(options.clone())?;
    let opened =
        super::doc::open_with(data, limits, filter.include_hidden, filter.include_deleted)?;
    list_result(
        &opened,
        &["table"],
        "tables",
        "table_count",
        options,
        limits,
    )
}
