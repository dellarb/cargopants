//! Operation dispatch: which operation exists and what arguments it takes.

mod doc;
mod images;
mod sheets;
mod slides;
mod structure;
mod text;

use crate::{Fail, Limits, Output};
use serde_json::{Value, json};

pub const OPERATIONS: &[&str] = &[
    "document.info",
    "text.extract",
    "text.markdown",
    "structure.get",
    "paragraphs.list",
    "tables.list",
    "sheets.list",
    "spreadsheet.cells",
    "slides.list",
    "images.list",
    "images.extract",
];

pub fn run(op: &str, options: Value, data: Vec<u8>, limits: &Limits) -> Result<Output, Fail> {
    if !OPERATIONS.contains(&op) {
        return Err(Fail::new(
            "unsupported_operation",
            "the operation is not supported",
        ));
    }
    let options = if options.is_null() {
        json!({})
    } else {
        options
    };
    if !options.is_object() {
        return Err(Fail::options("options must be a JSON object"));
    }
    match op {
        "document.info" => doc::info(options, data, limits),
        "text.extract" => text::extract(options, data, limits),
        "text.markdown" => text::markdown(options, data, limits),
        "structure.get" => structure::get(options, data, limits),
        "paragraphs.list" => structure::paragraphs(options, data, limits),
        "tables.list" => structure::tables(options, data, limits),
        "sheets.list" => sheets::list(options, data, limits),
        "spreadsheet.cells" => sheets::cells(options, data, limits),
        "slides.list" => slides::list(options, data, limits),
        "images.list" => images::list(options, data, limits),
        "images.extract" => images::extract(options, data, limits),
        _ => Err(Fail::new(
            "unsupported_operation",
            "the operation is not supported",
        )),
    }
}
