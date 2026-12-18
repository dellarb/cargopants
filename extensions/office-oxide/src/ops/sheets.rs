//! Spreadsheets: `sheets.list`, `spreadsheet.cells`.
//!
//! A workbook's worksheets are the document's sections: each section that came from a
//! worksheet, chart sheet, macro sheet or dialog sheet is described, in workbook order, with
//! its name, kind, visibility and size. `spreadsheet.cells` returns one section's grid as it
//! was read: each cell's displayed text, its semantic type, the raw number behind a formatted
//! number or date, its number format and the formula text when the cell carries one. Nothing
//! is calculated here: a formula's value is the cached value the document stores, or nothing
//! when it stores none. Formula-injection-safe: cell text is returned verbatim as data, never
//! evaluated, and callers that write it into a new file are responsible for escaping.

use super::structure::data_type_name;
use crate::{Fail, Limits, Output, opts};
use office_oxide::ir::{Element, InlineContent, Section, SheetKind};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListO {
    #[serde(default)]
    include_hidden: bool,
    #[serde(default)]
    include_deleted: bool,
}

fn kind_name(kind: Option<SheetKind>, fallback: &str) -> &'static str {
    match kind {
        Some(SheetKind::Macro) => "macro",
        Some(SheetKind::Chart) => "chart",
        Some(SheetKind::Dialog) => "dialog",
        Some(SheetKind::Worksheet) => "worksheet",
        _ => {
            if fallback == "worksheet" {
                "worksheet"
            } else {
                "other"
            }
        }
    }
}

fn sheet_entry(section: &Section, index: usize) -> Value {
    let rows = section
        .elements
        .iter()
        .find_map(|e| match e {
            Element::Table(t) => Some(t.rows.len()),
            _ => None,
        })
        .unwrap_or(0);
    json!({
        "index": index,
        "name": section.title,
        "kind": kind_name(section.sheet_kind, "worksheet"),
        "hidden": section.hidden,
        "row_count": rows,
    })
}

pub fn list(options: Value, data: Vec<u8>, limits: &Limits) -> Result<Output, Fail> {
    let o: ListO = opts(options)?;
    let opened = super::doc::open_with(data, limits, o.include_hidden, o.include_deleted)?;
    if !opened.kind.is_workbook() {
        return Err(Fail::options(format!(
            "`sheets.list` reads a spreadsheet (XLS or XLSX); this document is {}",
            opened.kind.name().to_uppercase()
        )));
    }
    let ir = opened.doc.to_ir();
    let sheets: Vec<Value> = ir
        .sections
        .iter()
        .take(limits.max_sections)
        .enumerate()
        .map(|(i, s)| sheet_entry(s, i))
        .collect();
    let mut warnings: Vec<String> = ir
        .metadata
        .warnings
        .iter()
        .take(200)
        .map(|w| w.chars().take(300).collect())
        .collect();
    let mut truncated = ir.metadata.text_truncated;
    if ir.sections.len() > limits.max_sections {
        truncated = true;
        warnings.push(format!(
            "the workbook has more than {} sheets; the rest are not listed",
            limits.max_sections
        ));
    }
    Ok(Output::json(json!({
        "format": opened.kind.name(),
        "sheet_count": ir.sections.len(),
        "sheets": sheets,
        "defined_names": ir.metadata.defined_names.iter().take(500).map(|n| json!({"name": n.name, "value": n.value, "local_sheet_id": n.local_sheet_id, "hidden": n.hidden})).collect::<Vec<_>>(),
        "text_truncated": truncated,
        "warnings": warnings,
        "damage": super::doc::damage_json(&opened.doc, 200),
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CellsO {
    /// Worksheet index from `sheets.list` (default 0: the first worksheet).
    #[serde(default)]
    sheet: usize,
    /// First row to return, 1-based, as Excel numbers them; default 1.
    #[serde(default = "one")]
    first_row: u32,
    /// Last row to return (inclusive); default: as far as the limits allow.
    last_row: Option<u32>,
    /// First column to return, 1-based; default 1.
    #[serde(default = "one")]
    first_column: u32,
    /// Last column to return (inclusive).
    last_column: Option<u32>,
    /// First cell to return, 0-based, in row-major order over the sheet (paging).
    #[serde(default)]
    offset: usize,
    /// Most cells to return (default and ceiling: the registered unit limit).
    limit: Option<usize>,
    #[serde(default)]
    include_hidden: bool,
    #[serde(default)]
    include_deleted: bool,
}
fn one() -> u32 {
    1
}

fn column_name(mut col: u32) -> String {
    let mut name = String::new();
    while col > 0 {
        let rem = (col - 1) % 26;
        name.insert(0, (b'A' + rem as u8) as char);
        col = (col - 1) / 26;
    }
    name
}

fn text_of(content: &[Element]) -> String {
    let mut out = String::new();
    for e in content {
        if let Element::Paragraph(p) = e {
            for i in &p.content {
                match i {
                    InlineContent::Text(t) => out.push_str(&t.text),
                    InlineContent::LineBreak => out.push('\n'),
                    _ => {}
                }
            }
        }
    }
    out
}

pub fn cells(options: Value, data: Vec<u8>, limits: &Limits) -> Result<Output, Fail> {
    let o: CellsO = opts(options)?;
    let opened = super::doc::open_with(data, limits, o.include_hidden, o.include_deleted)?;
    if !opened.kind.is_workbook() {
        return Err(Fail::options(format!(
            "`spreadsheet.cells` reads a spreadsheet (XLS or XLSX); this document is {}",
            opened.kind.name().to_uppercase()
        )));
    }
    let ir = opened.doc.to_ir();
    let Some(section) = ir.sections.get(o.sheet) else {
        return Err(Fail::new(
            "section_out_of_range",
            format!(
                "sheet {} does not exist; the workbook has {} sheets",
                o.sheet,
                ir.sections.len()
            ),
        ));
    };
    let last_row = o.last_row.unwrap_or(u32::MAX);
    let last_column = o.last_column.unwrap_or(u32::MAX);
    if o.first_row == 0
        || o.first_column == 0
        || last_row < o.first_row
        || last_column < o.first_column
    {
        return Err(Fail::options(
            "rows and columns are numbered from 1: first_row/first_column must be at least 1 and not after last_row/last_column",
        ));
    }
    let limit = o.limit.unwrap_or(limits.max_units).min(limits.max_units);
    let mut out: Vec<Value> = Vec::new();
    // Cells are numbered row-major (paging with `offset`/`limit`). A row the converter's table
    // stores is emitted as numbered from `first_row`; the text ceiling cuts cells, never
    // silently.
    let mut ordinal = 0usize;
    let mut chars_left = limits.max_text_output_chars;
    let mut more = false;
    if let Some(Element::Table(t)) = section
        .elements
        .iter()
        .find(|e| matches!(e, Element::Table(_)))
    {
        'rows: for (ri, row) in t.rows.iter().enumerate() {
            let row_number = o.first_row.saturating_add(ri as u32);
            if row_number > last_row {
                break;
            }
            for (ci, cell) in row.cells.iter().enumerate() {
                let col_number = o.first_column.saturating_add(ci as u32);
                if col_number > last_column {
                    continue;
                }
                if ordinal >= o.offset.saturating_add(limit) {
                    more = true;
                    break 'rows;
                }
                if ordinal < o.offset {
                    ordinal += 1;
                    continue;
                }
                ordinal += 1;
                let raw = text_of(&cell.content);
                let text: String = raw.chars().take(chars_left).collect();
                if text.chars().count() < raw.chars().count() {
                    chars_left = 0;
                    more = true;
                } else {
                    chars_left -= text.chars().count();
                }
                let mut c = json!({
                    "row": row_number,
                    "column": col_number,
                    "reference": format!("{}{}", column_name(col_number), row_number),
                    "text": text,
                });
                if let Some(kind) = cell.data_type {
                    c["data_type"] = json!(data_type_name(kind));
                }
                if cell.col_span > 1 {
                    c["col_span"] = json!(cell.col_span);
                }
                if cell.row_span > 1 {
                    c["row_span"] = json!(cell.row_span);
                }
                if let Some(n) = cell.raw_number {
                    c["raw_number"] = json!(n);
                }
                if let Some(fmt) = &cell.number_format {
                    c["number_format"] = json!(fmt.chars().take(200).collect::<String>());
                }
                if let Some(formula) = &cell.formula {
                    c["formula"] = json!(formula.chars().take(2000).collect::<String>());
                }
                if cell.wrap_text {
                    c["wrap_text"] = json!(true);
                }
                out.push(c);
            }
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
            "the cells were cut at the registered unit or text ceiling; use offset and limit to page through the sheet".to_string(),
        );
    }
    Ok(Output::json(json!({
        "format": opened.kind.name(),
        "sheet": sheet_entry(section, o.sheet),
        "offset": o.offset,
        "cell_count": out.len(),
        "cells": out,
        "more": more,
        "truncated": cut,
        "text_truncated": ir.metadata.text_truncated || cut,
        "warnings": warnings,
        "damage": super::doc::damage_json(&opened.doc, 200),
    })))
}
