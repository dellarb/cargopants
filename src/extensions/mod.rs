//! Trusted extensions (D95): first-party engines bundled with the image, each run as a fresh
//! isolated worker per call.
//!
//! Every extension is one compiled registration in [`CATALOGUE`]: its ID (the engine's own name),
//! descriptive metadata, supported formats, named operations with their output types, and
//! limits. There is no upload, installer or manifest-driven command: an app can only name a
//! registered extension and operation, send document bytes and typed options, and receive typed
//! data or bounded binary output. The executable, its files, arguments, isolation and resource
//! ceilings come from the registration alone.
//!
//! Effective access needs all of: the extension is registered, its worker passes the isolation
//! preflight on this host, the host has not disabled it, the host granted it to the app, the
//! app's active release declares it, and the operation exists ([`channel`] checks these on every
//! call). Grants and host enablement live in the platform DB; declarations come from the
//! release manifest's `extensions` object ([`requirements`]).
//!
//! An app reaches the platform through the *private channel*: a `connect(2)` to a fixed,
//! otherwise unroutable address ([`crate::egress::EXTENSION_CHANNEL`], published to the app as
//! `PLATFORM_EXTENSION_URL`) which the app's own socket broker answers with a socketpair whose
//! other end is served here. The caller's identity is the broker that accepted the call, never
//! anything the app sends.

pub mod admin;
mod channel;
pub mod invoke;
pub mod requirements;
mod runner;
pub mod workspace;

pub use channel::{Peer, opener};
pub use requirements::Requirement;
pub use runner::Runner;

use crate::{db::Db, error::ApiError, platform::Paths};
use axum::http::StatusCode;
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc, time::Duration};

/// The private channel's address as the launcher publishes it (`EXTENSION_CHANNEL_URL` in
/// `launcher/launcher.c`); a unit test keeps the two in step.
pub const CHANNEL_URL: &str = "http://127.255.255.254";
/// The app-visible name of that URL.
pub const URL_ENV: &str = "PLATFORM_EXTENSION_URL";
/// The private API's version prefix.
pub const API_PREFIX: &str = "/v1";
/// Directory of the bundled extensions, relative to `libexec` (`/usr/local/libexec/extensions`).
pub const BUNDLE_DIR: &str = "extensions";
/// The gateway–worker protocol (stdin header + bytes, stdout header + bytes) every worker speaks.
pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Output {
    /// `application/json`.
    Json,
    /// `image/png`.
    Png,
    /// Bytes of the document's own data, always served inert (`application/octet-stream`, or the
    /// image's stored encoding for `images.extract` with `format: "original"`).
    Bytes,
    /// A produced document file (D101): `application/pdf` or one of the Office Open XML types,
    /// served inert with `Content-Disposition: attachment`. An inline call gets the document's
    /// bytes; a workspace call writes them to the named output, or over the selected inputs with
    /// `read_write` (in place).
    Document,
}
impl Output {
    pub fn describe(self) -> &'static str {
        match self {
            Output::Json => "application/json",
            Output::Png => "image/png",
            Output::Bytes => "application/octet-stream",
            Output::Document => "application/octet-stream",
        }
    }
    /// The content types a worker may answer with for this kind of result.
    pub fn allowed(self) -> &'static [&'static str] {
        match self {
            Output::Json => &["application/json"],
            Output::Png => &["image/png"],
            Output::Bytes => &[
                "application/octet-stream",
                "image/png",
                "image/jpeg",
                "image/jp2",
            ],
            Output::Document => &[
                "application/pdf",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            ],
        }
    }
    /// Whether a workspace call may answer with produced files (D101): a `Document` operation
    /// answers inline with the document's bytes and in the workspace with files; every other
    /// output kind answers the same way in both modes.
    pub fn files(self) -> bool {
        matches!(self, Output::Document)
    }
}

/// How much of the workspace an invocation may touch (D99).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Read the selected files or directories; the result comes back through the API.
    Read,
    /// Read the selected inputs and write results to separate, explicitly named outputs.
    ReadOutput,
    /// Read and modify the selected files or directories in place.
    ReadWrite,
}
impl Access {
    pub fn as_str(self) -> &'static str {
        match self {
            Access::Read => "read",
            Access::ReadOutput => "read_output",
            Access::ReadWrite => "read_write",
        }
    }
}

/// What an operation takes from the workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputKind {
    /// Nothing: the operation generates files.
    None,
    /// One file.
    File,
    /// Several files.
    Files,
    /// A directory (every regular file below it).
    Directory,
}
impl InputKind {
    pub fn as_str(self) -> &'static str {
        match self {
            InputKind::None => "none",
            InputKind::File => "file",
            InputKind::Files => "files",
            InputKind::Directory => "directory",
        }
    }
}

/// Where an operation's results can go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputKind {
    /// In the API response.
    Api,
    /// One workspace file.
    File,
    /// A workspace directory (one or more files).
    Directory,
}
impl OutputKind {
    pub fn as_str(self) -> &'static str {
        match self {
            OutputKind::Api => "api",
            OutputKind::File => "file",
            OutputKind::Directory => "directory",
        }
    }
}

/// How the inputs reach the worker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Process {
    /// One worker call per input file, each with that file alone (every bundled extension).
    Each,
    /// One worker call with every input file, which may answer with several files.
    Together,
}
impl Process {
    pub fn as_str(self) -> &'static str {
        match self {
            Process::Each => "each",
            Process::Together => "together",
        }
    }
}

/// The workspace invocation an operation supports (D99). An operation without one is inline only.
#[derive(Debug)]
pub struct WorkspaceCaps {
    pub access: &'static [Access],
    pub inputs: &'static [InputKind],
    pub outputs: &'static [OutputKind],
    pub process: Process,
}
impl WorkspaceCaps {
    pub fn describe(&self) -> Value {
        json!({
            "access": self.access.iter().map(|a| a.as_str()).collect::<Vec<_>>(),
            "inputs": self.inputs.iter().map(|a| a.as_str()).collect::<Vec<_>>(),
            "outputs": self.outputs.iter().map(|a| a.as_str()).collect::<Vec<_>>(),
            "process": self.process.as_str(),
        })
    }
}

/// Every bundled operation reads one document at a time and answers with one result, so any of
/// them can run over one file, several files or a directory. JSON results can also come back in
/// the API; binary results (an image, an attachment) always need a workspace output.
const READ_JSON: WorkspaceCaps = WorkspaceCaps {
    access: &[Access::Read, Access::ReadOutput],
    inputs: &[InputKind::File, InputKind::Files, InputKind::Directory],
    outputs: &[OutputKind::Api, OutputKind::File, OutputKind::Directory],
    process: Process::Each,
};
const READ_BINARY: WorkspaceCaps = WorkspaceCaps {
    access: &[Access::ReadOutput],
    inputs: &[InputKind::File, InputKind::Files, InputKind::Directory],
    outputs: &[OutputKind::File, OutputKind::Directory],
    process: Process::Each,
};

/// Operations that produce a document file (D101). Inline, the result is the document's bytes.
/// Over the workspace: `read_output` writes the produced file to the named output (one file per
/// input, path structure kept, extension replaced), and `read_write` swaps it over the selected
/// input in place. One worker call handles all the selected files together, because several
/// inputs may be combined into one document and an invocation may also supply asset files.
const DOCUMENT_WRITE: WorkspaceCaps = WorkspaceCaps {
    access: &[Access::ReadOutput, Access::ReadWrite],
    inputs: &[InputKind::File, InputKind::Files, InputKind::Directory],
    outputs: &[OutputKind::File, OutputKind::Directory],
    process: Process::Together,
};
/// A writing operation that can also start from nothing (`workbook.create`, `document.create`,
/// `presentation.create`, `pdf.generate`): it may be called with no input at all.
const DOCUMENT_CREATE: WorkspaceCaps = WorkspaceCaps {
    access: &[Access::ReadOutput, Access::ReadWrite],
    inputs: &[
        InputKind::None,
        InputKind::File,
        InputKind::Files,
        InputKind::Directory,
    ],
    outputs: &[OutputKind::File, OutputKind::Directory],
    process: Process::Together,
};
/// An inspection operation that takes no document (`reportlab capabilities`).
const NO_INPUT_JSON: WorkspaceCaps = WorkspaceCaps {
    access: &[Access::Read],
    inputs: &[InputKind::None],
    outputs: &[OutputKind::Api],
    process: Process::Each,
};
/// Operations that only inspect documents: JSON results, one file at a time, as for every reader.
const DOCUMENT_INSPECT: WorkspaceCaps = READ_JSON;

pub struct Operation {
    pub name: &'static str,
    pub summary: &'static str,
    /// The kind of result; a worker may answer a `Bytes` operation with a more specific inert type.
    pub output: Output,
    /// Wall-clock budget for the worker (an operator may only lower it, see [`Extensions::operation_timeout`]).
    pub timeout_secs: u64,
    /// The workspace invocation it supports; `None` means inline only (D99).
    pub workspace: Option<&'static WorkspaceCaps>,
}

/// A document format an extension reads.
pub struct Format {
    pub name: &'static str,
    pub mime: &'static str,
}

/// What one call may cost. The shared fields are enforced by the gateway (input, output, memory,
/// concurrency); `engine` holds the extension's own typed limits, sent to its worker with the
/// input and output bounds, and enforced there.
#[derive(Clone, Debug)]
pub struct Limits {
    pub max_input_bytes: usize,
    pub max_output_bytes: usize,
    /// Address-space bound for the worker process (`RLIMIT_AS`).
    pub memory_bytes: u64,
    /// Calls running at once, across every app.
    pub max_concurrency: usize,
    pub engine: &'static [(&'static str, u64)],
}
impl Limits {
    pub fn to_worker(&self) -> Value {
        let mut v = json!({
            "max_input_bytes": self.max_input_bytes,
            "max_output_bytes": self.max_output_bytes,
        });
        for (name, value) in self.engine {
            v[*name] = json!(value);
        }
        v
    }
    pub fn describe(&self) -> Value {
        let mut v = self.to_worker();
        v["memory_bytes"] = json!(self.memory_bytes);
        v["max_concurrency"] = json!(self.max_concurrency);
        v
    }
}

pub struct Extension {
    /// The engine's own name, as used in manifests, grants and the private API.
    pub id: &'static str,
    pub name: &'static str,
    /// One phrase a person can scan in a table (D102).
    pub summary: &'static str,
    /// The full sentence shown on the extension's own page.
    pub description: &'static str,
    /// This integration's version (the worker and its operation set).
    pub version: &'static str,
    /// The upstream engine and its pinned revision.
    pub engine: &'static str,
    pub engine_version: &'static str,
    pub upstream_url: &'static str,
    pub licence: &'static str,
    pub formats: &'static [Format],
    pub architectures: &'static [&'static str],
    pub experimental: bool,
    /// Subdirectory of the bundle, the worker executable inside it, and every other bundled
    /// file the worker loads (each integrity-checked before a call).
    pub dir: &'static str,
    pub worker: &'static str,
    pub files: &'static [&'static str],
    pub limits: Limits,
    pub operations: &'static [Operation],
}
impl Extension {
    pub fn operation(&self, name: &str) -> Option<&'static Operation> {
        self.operations.iter().find(|o| o.name == name)
    }
    /// The catalogue entry as callers see it: never a path, executable or isolation detail.
    pub fn describe(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "summary": self.summary,
            "description": self.description,
            "version": self.version,
            "protocol_version": PROTOCOL_VERSION,
            "engine": {"name": self.engine, "version": self.engine_version},
            "upstream_url": self.upstream_url,
            "licence": self.licence,
            "formats": self.formats.iter().map(|f| json!({"name": f.name, "mime": f.mime})).collect::<Vec<_>>(),
            "architectures": self.architectures,
            "experimental": self.experimental,
            "limits": self.limits.describe(),
            "operations": self.operations.iter().map(|o| json!({
                "name": o.name,
                "summary": o.summary,
                "output": o.output.describe(),
                "timeout_seconds": o.timeout_secs,
                "invocation": if o.workspace.is_some() { json!(["inline", "workspace"]) } else { json!(["inline"]) },
                "workspace": o.workspace.map(WorkspaceCaps::describe),
            })).collect::<Vec<_>>(),
        })
    }
}

/// A manifest extension ID: the syntax every catalogue ID follows, whether or not it is
/// registered here (an unknown ID is accepted at upload, see [`requirements`]).
pub fn valid_id(id: &str) -> bool {
    let b = id.as_bytes();
    (1..=64).contains(&b.len())
        && b[0].is_ascii_lowercase()
        && b[b.len() - 1] != b'-'
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
        && !id.contains("--")
}

const fn op(
    name: &'static str,
    summary: &'static str,
    output: Output,
    timeout_secs: u64,
) -> Operation {
    Operation {
        name,
        summary,
        output,
        timeout_secs,
        workspace: Some(match output {
            Output::Json => &READ_JSON,
            Output::Png | Output::Bytes => &READ_BINARY,
            Output::Document => &DOCUMENT_WRITE,
        }),
    }
}

const PDF_OPERATIONS: &[Operation] = &[
    op(
        "document.info",
        "Page count, version, metadata, permissions and feature flags",
        Output::Json,
        10,
    ),
    op(
        "pages.info",
        "Per-page size, rotation, label, boxes and counts",
        Output::Json,
        10,
    ),
    op(
        "text.extract",
        "Text by page, range or region, optionally with word or character boxes",
        Output::Json,
        20,
    ),
    op(
        "text.search",
        "Search text, with match positions",
        Output::Json,
        20,
    ),
    op("render.page", "A page or region as a PNG", Output::Png, 30),
    op("render.thumbnail", "A small page PNG", Output::Png, 20),
    op("images.list", "Embedded images per page", Output::Json, 20),
    op(
        "images.extract",
        "One embedded image as a PNG or its stored bytes",
        Output::Bytes,
        30,
    ),
    op(
        "outline.list",
        "Bookmarks and their destinations",
        Output::Json,
        10,
    ),
    op(
        "links.list",
        "Link annotations and URLs found in text (described, never followed)",
        Output::Json,
        20,
    ),
    op(
        "structure.get",
        "The tagged structure tree",
        Output::Json,
        20,
    ),
    op(
        "annotations.list",
        "Annotations and their text",
        Output::Json,
        20,
    ),
    op(
        "forms.get",
        "Form fields and their current values",
        Output::Json,
        20,
    ),
    op("attachments.list", "Embedded files", Output::Json, 20),
    op(
        "attachments.extract",
        "One embedded file as inert bytes",
        Output::Bytes,
        30,
    ),
    op(
        "signatures.list",
        "Signature details (never verified)",
        Output::Json,
        10,
    ),
];

const OFFICE_OPERATIONS: &[Operation] = &[
    op(
        "document.info",
        "Format, metadata, sections (pages, sheets, slides), flags, warnings and damage",
        Output::Json,
        10,
    ),
    op(
        "text.extract",
        "Plain text of the whole document, form-feed separated at section boundaries",
        Output::Json,
        30,
    ),
    op(
        "text.markdown",
        "Markdown: headings, tables, lists, notes and other structure preserved",
        Output::Json,
        30,
    ),
    op(
        "structure.get",
        "Structured content: headings, paragraphs, tables, lists, notes as bounded elements",
        Output::Json,
        30,
    ),
    op(
        "paragraphs.list",
        "Headings and paragraphs, filterable by section and paged",
        Output::Json,
        30,
    ),
    op(
        "tables.list",
        "Tables with rows, cells, spans and spreadsheet cell types, filterable and paged",
        Output::Json,
        30,
    ),
    op(
        "sheets.list",
        "Worksheet, chart, macro and dialog sheets of a workbook",
        Output::Json,
        30,
    ),
    op(
        "spreadsheet.cells",
        "One worksheet's cells: text, type, raw number, format, formula text (never calculated)",
        Output::Json,
        30,
    ),
    op(
        "slides.list",
        "Slides of a presentation with title, text and speaker notes",
        Output::Json,
        30,
    ),
    op(
        "images.list",
        "Embedded and linked images with alt text, type, size and position in the document",
        Output::Json,
        30,
    ),
    op(
        "images.extract",
        "One embedded image's stored bytes as inert data (PNG or JPEG typed, else octet-stream)",
        Output::Bytes,
        30,
    ),
];

/// The email operations both email extensions offer: `inspect`, `extract`,
/// `attachments.list` and `attachments.extract` (D97). Same names, same output types, same
/// channel; each engine's own results are described in `docs/extensions.md`.
const EMAIL_OPERATIONS: &[Operation] = &[
    op(
        "inspect",
        "Email metadata: identifiers, addresses, dates, content type, body formats, attachment and embedded-message counts, warnings",
        Output::Json,
        10,
    ),
    op(
        "extract",
        "Metadata, plain-text and HTML bodies (as untrusted text), attachments, embedded messages, relevant headers, warnings and truncation indicators",
        Output::Json,
        20,
    ),
    op(
        "attachments.list",
        "Descriptors of attachments and inline content: id, filename, type, decoded size, disposition, content id, embedded message indicator (never bytes)",
        Output::Json,
        10,
    ),
    op(
        "attachments.extract",
        "One attachment's decoded bytes as inert data by its stable id; metadata in Extension-Meta",
        Output::Bytes,
        20,
    ),
];

/// rxing's single operation: QR code and barcode recognition from one image. JSON results
/// can come back inline or in the API, and over a workspace file, several files or a directory.
const RXING_OPERATIONS: &[Operation] = &[op(
    "decode",
    "QR codes and barcodes in one image: format, decoded text and raw payload bytes, result points, orientation and barcode metadata",
    Output::Json,
    10,
)];

/// The document extensions (D101) share one worker protocol and one operation set family: the
/// inspection operations are the same for the three Office formats, and every extension adds its
/// own creation and editing operations. `op_write` is a writing operation (its workspace
/// capabilities are [`DOCUMENT_WRITE`]); `op_read` is an inspection operation (JSON, [`READ_JSON`]).
const fn op_write(name: &'static str, summary: &'static str, timeout_secs: u64) -> Operation {
    Operation {
        name,
        summary,
        output: Output::Document,
        timeout_secs,
        workspace: Some(&DOCUMENT_WRITE),
    }
}
/// A writing operation that may also be called with no input (it creates the document).
const fn op_create(name: &'static str, summary: &'static str, timeout_secs: u64) -> Operation {
    Operation {
        name,
        summary,
        output: Output::Document,
        timeout_secs,
        workspace: Some(&DOCUMENT_CREATE),
    }
}
/// An inspection operation that takes no document.
const fn op_meta(name: &'static str, summary: &'static str, timeout_secs: u64) -> Operation {
    Operation {
        name,
        summary,
        output: Output::Json,
        timeout_secs,
        workspace: Some(&NO_INPUT_JSON),
    }
}
const fn op_read(name: &'static str, summary: &'static str, timeout_secs: u64) -> Operation {
    Operation {
        name,
        summary,
        output: Output::Json,
        timeout_secs,
        workspace: Some(&DOCUMENT_INSPECT),
    }
}

/// `openpyxl` (D101): XLSX workbook inspection, creation and editing.
const OPENPYXL_OPERATIONS: &[Operation] = &[
    op_read(
        "workbook.inspect",
        "Workbook and worksheet structure, settings, defined names, tables, merged cells, charts and images",
        20,
    ),
    op_read(
        "cells.read",
        "Cell values, formulas and formatting of a range, with optional styles, comments and hyperlinks",
        20,
    ),
    op_create(
        "workbook.create",
        "Create a workbook from a description of sheets, cells, styles, tables, charts and settings",
        30,
    ),
    op_write(
        "workbook.edit",
        "Apply a list of edits to an existing workbook: sheets, cells, ranges, rows and columns, styles, merges, panes, filters, tables, validation, conditional formatting, charts, images, page setup, metadata",
        45,
    ),
    op_write(
        "template.fill",
        "Fill placeholders in an existing workbook template with supplied values and assets",
        45,
    ),
];

/// `python-docx` (D101): DOCX document inspection, creation and editing.
const PYTHON_DOCX_OPERATIONS: &[Operation] = &[
    op_read(
        "document.inspect",
        "Document metadata, sections, page setup, styles, paragraphs, tables, headers and footers, images",
        20,
    ),
    op_read(
        "paragraphs.list",
        "Paragraphs with style, text, run formatting, alignment and spacing, filterable and paged",
        20,
    ),
    op_read(
        "tables.list",
        "Tables with rows, cells, spans, widths and cell content, filterable and paged",
        20,
    ),
    op_create(
        "document.create",
        "Create a document from a description of blocks: headings, paragraphs, tables, lists, images, page breaks, sections, headers and footers, styles, metadata",
        30,
    ),
    op_write(
        "document.edit",
        "Apply a list of edits to an existing document: paragraphs, text replacement, styles, formatting, tables, images, page breaks, sections, headers and footers, metadata",
        45,
    ),
    op_write(
        "template.fill",
        "Fill placeholders in an existing document template with supplied values and assets, across formatted runs",
        45,
    ),
];

/// `python-pptx` (D101): PPTX presentation inspection, creation and editing.
const PYTHON_PPTX_OPERATIONS: &[Operation] = &[
    op_read(
        "presentation.inspect",
        "Presentation metadata, slide size, slide order, layouts, masters, shapes, placeholders, tables, charts, images and notes",
        30,
    ),
    op_read(
        "slides.list",
        "Slides with layout, title, shape summaries, text and notes, filterable and paged",
        20,
    ),
    op_create(
        "presentation.create",
        "Create a presentation from a description of slides: layouts, placeholders, text boxes, shapes, tables, charts, images, notes, background, metadata",
        30,
    ),
    op_write(
        "presentation.edit",
        "Apply a list of edits to an existing presentation: slides, placeholders, text, shapes, formatting, tables, charts, images, notes, background, metadata",
        45,
    ),
    op_write(
        "template.fill",
        "Fill placeholders in an existing presentation template with supplied values and assets",
        45,
    ),
];

/// `pypdf` (D101): PDF inspection and manipulation.
const PYPDF_OPERATIONS: &[Operation] = &[
    op_read(
        "document.inspect",
        "Metadata, page count, page sizes and rotation, encryption status, form fields, bookmarks and attachments",
        20,
    ),
    op_read(
        "forms.list",
        "Form fields with their types, current values, options and flags",
        20,
    ),
    op_read(
        "attachments.list",
        "Embedded attachments with their names, sizes and indices",
        20,
    ),
    op_write(
        "pdf.merge",
        "Merge several PDFs into one document in the order given",
        45,
    ),
    op_write(
        "pdf.split",
        "Split a PDF into several documents by page ranges or every page",
        45,
    ),
    op_write(
        "pdf.edit",
        "Apply a list of page edits to a PDF: extract, remove, reorder, rotate, crop, overlay, underlay, watermark, fill forms, metadata, bookmarks, attach and detach files, encrypt, decrypt",
        45,
    ),
];

/// `reportlab` (D101): PDF generation from structured content.
const REPORTLAB_OPERATIONS: &[Operation] = &[
    op_meta(
        "capabilities",
        "The page sizes, fonts, fonts that cover a character, and the content model the generator supports (takes no document)",
        10,
    ),
    op_create(
        "pdf.generate",
        "Generate a PDF from structured content: flowing paragraphs, headings, lists, tables, images, page headers and footers, page numbers, page breaks, explicit positioning, shapes and charts",
        30,
    ),
];

const MIB: usize = 1024 * 1024;

/// The production catalogue. Only extensions whose worker the image really bundles belong here.
pub static CATALOGUE: &[Extension] = &[
    Extension {
        id: "pdfium",
        name: "PDFium",
        summary: "Reads and renders PDFs",
        description: "PDF document inspection, extraction and rendering.",
        version: "1.0.0",
        engine: "PDFium",
        // Kept equal to `pdfium.lock` by a unit test.
        engine_version: "chromium/8206",
        upstream_url: "https://pdfium.googlesource.com/pdfium/",
        licence: "BSD-3-Clause",
        formats: &[Format {
            name: "PDF",
            mime: "application/pdf",
        }],
        architectures: &["amd64", "arm64"],
        experimental: false,
        dir: "pdfium",
        worker: "pdfium-worker",
        files: &["libpdfium.so"],
        limits: Limits {
            max_input_bytes: 32 * MIB,
            max_output_bytes: 16 * MIB,
            memory_bytes: 1536 * MIB as u64,
            max_concurrency: 2,
            engine: &[
                ("max_document_pages", 5000),
                ("max_pages_per_call", 100),
                ("max_pixels", 16 * 1024 * 1024),
                ("max_dimension", 8192),
                ("max_nodes", 20_000),
                ("max_coordinate_chars", 50_000),
            ],
        },
        operations: PDF_OPERATIONS,
    },
    Extension {
        id: "office-oxide",
        name: "Office Oxide",
        summary: "Reads Office documents",
        description: "Microsoft Office document inspection and extraction (DOC, DOCX, XLS, XLSX, PPT, PPTX).",
        version: "1.0.0",
        engine: "Office Oxide",
        // Kept equal to `office-oxide.lock` by a unit test.
        engine_version: "5f4ce46a4e66ea5159b0728d06936de287d507c6",
        upstream_url: "https://github.com/yfedoseev/office_oxide",
        licence: "MIT OR Apache-2.0",
        formats: &[
            Format {
                name: "DOC",
                mime: "application/msword",
            },
            Format {
                name: "DOCX",
                mime: "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            },
            Format {
                name: "XLS",
                mime: "application/vnd.ms-excel",
            },
            Format {
                name: "XLSX",
                mime: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            },
            Format {
                name: "PPT",
                mime: "application/vnd.ms-powerpoint",
            },
            Format {
                name: "PPTX",
                mime: "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            },
        ],
        architectures: &["amd64", "arm64"],
        experimental: true,
        dir: "office-oxide",
        worker: "office-oxide-worker",
        // A self-contained native executable: nothing beside it is loaded at run time.
        files: &[],
        limits: Limits {
            max_input_bytes: 50 * MIB,
            max_output_bytes: 50 * MIB,
            // Measured: a 0.9-1.8 MB dense workbook (10,000-20,000 rows x 20 cells) peaks
            // near 390 MiB resident and needs over 256 MiB of address space to finish; 256
            // MiB aborted it. 768 MiB keeps such workbooks inside the ceiling with headroom,
            // and two at once stay within the container's memory budget beside PDFium's two.
            memory_bytes: 768 * MIB as u64,
            max_concurrency: 2,
            engine: &[
                ("max_package_bytes", 256 * MIB as u64),
                ("max_part_bytes", 64 * MIB as u64),
                ("max_package_entries", 20_000),
                ("max_inflate_ratio", 100),
                ("max_embedded_depth", 1),
                ("max_embedded_packages", 8),
                ("max_text_chars", 8 * MIB as u64),
                ("max_memory_bytes", 96 * MIB as u64),
                ("max_sections", 500),
                ("max_units", 20_000),
                ("max_nodes", 50_000),
                ("max_text_output_chars", 4 * MIB as u64),
                ("max_image_bytes", 8 * MIB as u64),
            ],
        },
        operations: OFFICE_OPERATIONS,
    },
    Extension {
        id: "mail-parser",
        name: "Mail Parser",
        summary: "Reads .eml email files",
        description: "RFC 5322 and MIME email message inspection and extraction (EML and raw MIME).",
        version: "1.0.0",
        engine: "mail-parser",
        // Kept equal to `mail-parser.lock` by a unit test.
        engine_version: "0.11.9",
        upstream_url: "https://github.com/stalwartlabs/mail-parser",
        licence: "Apache-2.0 OR MIT",
        formats: &[Format {
            name: "EML",
            mime: "message/rfc822",
        }],
        architectures: &["amd64", "arm64"],
        experimental: false,
        dir: "mail-parser",
        worker: "mail-parser-worker",
        // A self-contained native executable: nothing beside it is loaded at run time.
        files: &[],
        limits: Limits {
            max_input_bytes: 50 * MIB,
            max_output_bytes: 50 * MIB,
            // The worker parses a 50 MiB message from memory; measured peak for the largest
            // fixture is well under 256 MiB, and 256 MiB is the proposed email ceiling.
            memory_bytes: 256 * MIB as u64,
            max_concurrency: 2,
            engine: &[
                ("max_mime_depth", 20),
                ("max_mime_parts", 2_000),
                ("max_headers_per_part", 1_000),
                ("max_header_bytes", 256 * 1024),
                ("max_attachments", 200),
                ("max_attachment_bytes", 32 * MIB as u64),
                ("max_attachments_total_bytes", 64 * MIB as u64),
                ("max_message_depth", 4),
                ("max_text_chars", 4 * MIB as u64),
                ("max_header_value_chars", 64 * 1024),
                ("max_metadata_chars", 256 * 1024),
                ("max_listed", 1_000),
                ("max_attachment_output_bytes", 32 * MIB as u64),
            ],
        },
        operations: EMAIL_OPERATIONS,
    },
    Extension {
        id: "msg-parser",
        name: "MSG Parser",
        summary: "Reads Outlook .msg files",
        description: "Microsoft Outlook MSG message inspection and extraction (MSG).",
        version: "1.0.0",
        engine: "msg_parser",
        // Kept equal to `msg-parser.lock` by a unit test.
        engine_version: "0.3.6",
        upstream_url: "https://github.com/marirs/msg-parser-rs",
        licence: "MIT",
        formats: &[Format {
            name: "MSG",
            mime: "application/vnd.ms-outlook",
        }],
        architectures: &["amd64", "arm64"],
        experimental: true,
        dir: "msg-parser",
        worker: "msg-parser-worker",
        files: &[],
        limits: Limits {
            max_input_bytes: 50 * MIB,
            max_output_bytes: 50 * MIB,
            memory_bytes: 256 * MIB as u64,
            max_concurrency: 2,
            engine: &[
                ("max_attachments", 200),
                ("max_attachment_bytes", 32 * MIB as u64),
                ("max_attachment_output_bytes", 32 * MIB as u64),
                ("max_message_depth", 4),
                ("max_text_chars", 4 * MIB as u64),
                ("max_header_value_chars", 64 * 1024),
                ("max_metadata_chars", 256 * 1024),
                ("max_listed", 1_000),
                ("max_rtf_bytes", 32 * MIB as u64),
                ("max_rtf_text_chars", 4 * MIB as u64),
                ("max_header_bytes", 256 * 1024),
                ("max_headers_per_part", 1_000),
                ("max_transport_header_value_chars", 16 * 1024),
                ("max_ole_entries", 20_000),
                ("max_stream_share", 4),
            ],
        },
        operations: EMAIL_OPERATIONS,
    },
    Extension {
        id: "rxing",
        name: "rxing",
        summary: "Extracts links from QR codes",
        description: "QR code and barcode recognition from images.",
        version: "1.0.0",
        engine: "rxing",
        // Kept equal to `rxing.lock` by a unit test.
        engine_version: "0.9.4",
        upstream_url: "https://github.com/rxing-core/rxing",
        licence: "Apache-2.0",
        formats: &[
            Format {
                name: "PNG",
                mime: "image/png",
            },
            Format {
                name: "JPEG",
                mime: "image/jpeg",
            },
            Format {
                name: "WEBP",
                mime: "image/webp",
            },
            Format {
                name: "BMP",
                mime: "image/bmp",
            },
            Format {
                name: "TIFF",
                mime: "image/tiff",
            },
        ],
        architectures: &["amd64", "arm64"],
        experimental: true,
        dir: "rxing",
        worker: "rxing-worker",
        // A self-contained native executable: nothing beside it is loaded at run time.
        files: &[],
        limits: Limits {
            // The decoded image is the large allocation: a 20-megapixel RGBA buffer is 80 MiB
            // and the luma copy rxing reads is 20 MiB, so 256 MiB holds the worst allowed
            // image with room for rxing's binarizer and detector working sets.
            max_input_bytes: 20 * MIB,
            max_output_bytes: MIB,
            memory_bytes: 256 * MIB as u64,
            max_concurrency: 2,
            engine: &[
                ("max_dimension", 10_000),
                ("max_pixels", 20_000_000),
                ("max_decoded_bytes", 80 * MIB as u64),
                ("max_payload_bytes", 64 * 1024),
                ("max_text_chars", 16 * 1024),
                ("max_raw_bytes", 32 * 1024),
                ("max_metadata_value_bytes", 4_096),
                ("max_barcodes", 100),
                ("max_results", 400),
                ("max_working_dimension", 4_096),
            ],
        },
        operations: RXING_OPERATIONS,
    },
    Extension {
        id: "openpyxl",
        name: "openpyxl",
        summary: "Writes .xlsx workbooks",
        description: "Excel workbook (XLSX) inspection, creation and editing.",
        version: "1.0.0",
        engine: "openpyxl",
        // Kept equal to `extensions/python/deps.lock` by a unit test.
        engine_version: "3.1.5",
        upstream_url: "https://foss.heptapod.net/openpyxl/openpyxl",
        licence: "MIT",
        formats: &[Format {
            name: "XLSX",
            mime: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        }],
        architectures: &["amd64", "arm64"],
        experimental: true,
        dir: "python",
        worker: "document-worker",
        files: &[],
        limits: Limits {
            max_input_bytes: 20 * MIB,
            max_output_bytes: 20 * MIB,
            memory_bytes: 512 * MIB as u64,
            max_concurrency: 2,
            engine: &[
                ("max_package_bytes", 128 * MIB as u64),
                ("max_package_entries", 20_000),
                ("max_compression_ratio", 100),
                ("max_operations", 2_000),
                ("max_cells", 200_000),
                ("max_image_bytes", 8 * MIB as u64),
                ("max_images", 200),
                ("max_text_chars", 4 * MIB as u64),
                ("max_series_points", 50_000),
                ("max_assets", 64),
            ],
        },
        operations: OPENPYXL_OPERATIONS,
    },
    Extension {
        id: "python-docx",
        name: "python-docx",
        summary: "Writes .docx documents",
        description: "Word document (DOCX) inspection, creation and editing.",
        version: "1.0.0",
        engine: "python-docx",
        // Kept equal to `extensions/python/deps.lock` by a unit test.
        engine_version: "1.2.0",
        upstream_url: "https://github.com/python-openxml/python-docx",
        licence: "MIT",
        formats: &[Format {
            name: "DOCX",
            mime: "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        }],
        architectures: &["amd64", "arm64"],
        experimental: true,
        dir: "python",
        worker: "document-worker",
        files: &[],
        limits: Limits {
            max_input_bytes: 20 * MIB,
            max_output_bytes: 20 * MIB,
            memory_bytes: 512 * MIB as u64,
            max_concurrency: 2,
            engine: &[
                ("max_package_bytes", 128 * MIB as u64),
                ("max_package_entries", 20_000),
                ("max_compression_ratio", 100),
                ("max_operations", 2_000),
                ("max_blocks", 10_000),
                ("max_tables", 500),
                ("max_table_rows", 5_000),
                ("max_image_bytes", 8 * MIB as u64),
                ("max_images", 200),
                ("max_text_chars", 4 * MIB as u64),
                ("max_assets", 64),
            ],
        },
        operations: PYTHON_DOCX_OPERATIONS,
    },
    Extension {
        id: "python-pptx",
        name: "python-pptx",
        summary: "Writes .pptx presentations",
        description: "PowerPoint presentation (PPTX) inspection, creation and editing.",
        version: "1.0.0",
        engine: "python-pptx",
        // Kept equal to `extensions/python/deps.lock` by a unit test.
        engine_version: "1.0.2",
        upstream_url: "https://github.com/scanny/python-pptx",
        licence: "MIT",
        formats: &[Format {
            name: "PPTX",
            mime: "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        }],
        architectures: &["amd64", "arm64"],
        experimental: true,
        dir: "python",
        worker: "document-worker",
        files: &[],
        limits: Limits {
            max_input_bytes: 20 * MIB,
            max_output_bytes: 20 * MIB,
            memory_bytes: 512 * MIB as u64,
            max_concurrency: 2,
            engine: &[
                ("max_package_bytes", 128 * MIB as u64),
                ("max_package_entries", 20_000),
                ("max_compression_ratio", 100),
                ("max_operations", 2_000),
                ("max_slides", 500),
                ("max_shapes", 50_000),
                ("max_tables", 200),
                ("max_table_rows", 1_000),
                ("max_image_bytes", 8 * MIB as u64),
                ("max_images", 200),
                ("max_text_chars", 4 * MIB as u64),
                ("max_series_points", 50_000),
                ("max_assets", 64),
            ],
        },
        operations: PYTHON_PPTX_OPERATIONS,
    },
    Extension {
        id: "pypdf",
        name: "pypdf",
        summary: "Merges, splits and edits PDFs",
        description: "PDF inspection and manipulation: merge, split, pages, watermarks, forms, bookmarks, attachments, encryption.",
        version: "1.0.0",
        engine: "pypdf",
        // Kept equal to `extensions/python/deps.lock` by a unit test.
        engine_version: "7.4.1",
        upstream_url: "https://github.com/py-pdf/pypdf",
        licence: "BSD-3-Clause",
        formats: &[Format {
            name: "PDF",
            mime: "application/pdf",
        }],
        architectures: &["amd64", "arm64"],
        experimental: true,
        dir: "python",
        worker: "document-worker",
        files: &[],
        limits: Limits {
            max_input_bytes: 32 * MIB,
            max_output_bytes: 32 * MIB,
            memory_bytes: 512 * MIB as u64,
            max_concurrency: 2,
            engine: &[
                ("max_pages", 5_000),
                ("max_operations", 2_000),
                ("max_forms", 500),
                ("max_attachments", 500),
                ("max_attachment_bytes", 16 * MIB as u64),
                ("max_outputs", 64),
                ("max_text_chars", 4 * MIB as u64),
            ],
        },
        operations: PYPDF_OPERATIONS,
    },
    Extension {
        id: "reportlab",
        name: "reportlab",
        summary: "Generates PDFs from content",
        description: "PDF generation from structured content: reports, invoices, certificates, letters, labels.",
        version: "1.0.0",
        engine: "reportlab",
        // Kept equal to `extensions/python/deps.lock` by a unit test.
        engine_version: "5.1.3",
        upstream_url: "https://hg.reportlab.com/hg-public/reportlab",
        licence: "BSD-3-Clause",
        formats: &[Format {
            name: "PDF",
            mime: "application/pdf",
        }],
        architectures: &["amd64", "arm64"],
        experimental: true,
        dir: "python",
        worker: "document-worker",
        files: &[],
        limits: Limits {
            max_input_bytes: 20 * MIB,
            max_output_bytes: 32 * MIB,
            memory_bytes: 512 * MIB as u64,
            max_concurrency: 2,
            engine: &[
                ("max_pages", 1_000),
                ("max_blocks", 10_000),
                ("max_table_rows", 5_000),
                ("max_image_bytes", 8 * MIB as u64),
                ("max_images", 200),
                ("max_text_chars", 4 * MIB as u64),
                ("max_series_points", 50_000),
                ("max_assets", 64),
            ],
        },
        operations: REPORTLAB_OPERATIONS,
    },
];

pub fn find(id: &str) -> Option<&'static Extension> {
    CATALOGUE.iter().find(|a| a.id == id)
}

/// Everything a call can come back with other than its result.
#[derive(Debug)]
pub enum CallError {
    UnknownExtension,
    /// The host switched the extension off.
    Disabled,
    /// The host has not granted it to this app.
    NotGranted,
    /// The app's active release does not declare it.
    NotDeclared,
    UnsupportedOperation,
    /// The request is malformed (multipart shape, options).
    Malformed(String),
    TooLarge(&'static str),
    /// A refusal from the worker, with its stable code.
    Worker {
        code: String,
        message: String,
    },
    Timeout,
    Busy,
    /// The worker could not be started in isolation: fails closed, nothing ran.
    Unavailable(String),
    /// The worker died or produced an invalid answer.
    Failed(String),
    UploadTimeout,
    /// A workspace refusal (D99): path, object type, conflict or limit.
    Workspace(workspace::WsError),
    /// A failure of one workspace input; names the input.
    Input {
        path: String,
        error: Box<CallError>,
    },
}

impl CallError {
    pub fn into_api(self) -> ApiError {
        use CallError::*;
        let e = |s: StatusCode, c: &'static str, m: String| ApiError::new(s, c, m);
        match self {
            UnknownExtension => e(
                StatusCode::NOT_FOUND,
                "unknown_extension",
                "no such extension".into(),
            ),
            Disabled => e(
                StatusCode::FORBIDDEN,
                "extension_disabled",
                "the host operator has disabled this extension".into(),
            ),
            NotGranted => e(
                StatusCode::FORBIDDEN,
                "extension_not_granted",
                "this extension is not granted to this app; the host operator grants it".into(),
            ),
            NotDeclared => e(
                StatusCode::FORBIDDEN,
                "extension_not_declared",
                "the active release does not declare this extension in its manifest".into(),
            ),
            UnsupportedOperation => e(
                StatusCode::NOT_FOUND,
                "unsupported_operation",
                "this extension has no such operation".into(),
            ),
            Malformed(m) => e(StatusCode::BAD_REQUEST, "malformed_input", m),
            TooLarge(what) => e(
                StatusCode::PAYLOAD_TOO_LARGE,
                "input_too_large",
                format!("the {what} exceeds its limit"),
            ),
            Worker { code, message } => {
                let (status, code) = match code.as_str() {
                    "invalid_options" => (StatusCode::BAD_REQUEST, "invalid_options"),
                    "unsupported_operation" => (StatusCode::NOT_FOUND, "unsupported_operation"),
                    "malformed_document" => {
                        (StatusCode::UNPROCESSABLE_ENTITY, "malformed_document")
                    }
                    "encrypted_document" => {
                        (StatusCode::UNPROCESSABLE_ENTITY, "encrypted_document")
                    }
                    // D101: an edit that would silently drop content on a round trip.
                    "unsupported_content" => {
                        (StatusCode::UNPROCESSABLE_ENTITY, "unsupported_content")
                    }
                    "page_out_of_range" => (StatusCode::UNPROCESSABLE_ENTITY, "page_out_of_range"),
                    "section_out_of_range" => {
                        (StatusCode::UNPROCESSABLE_ENTITY, "section_out_of_range")
                    }
                    "not_found" => (StatusCode::NOT_FOUND, "not_found"),
                    "limit_exceeded" => (StatusCode::UNPROCESSABLE_ENTITY, "limit_exceeded"),
                    "malformed_request" => (StatusCode::BAD_REQUEST, "malformed_input"),
                    _ => (StatusCode::BAD_GATEWAY, "worker_failed"),
                };
                e(status, code, message)
            }
            Timeout => e(
                StatusCode::GATEWAY_TIMEOUT,
                "timeout",
                "the operation did not finish within its time limit and was stopped".into(),
            ),
            Busy => e(
                StatusCode::TOO_MANY_REQUESTS,
                "busy",
                "extension calls are at their concurrency limit; retry shortly".into(),
            )
            .header("retry-after", "1"),
            Unavailable(m) => e(StatusCode::SERVICE_UNAVAILABLE, "extension_unavailable", m),
            Failed(m) => e(StatusCode::BAD_GATEWAY, "worker_failed", m),
            UploadTimeout => e(
                StatusCode::REQUEST_TIMEOUT,
                "request_timeout",
                "the request body was not received in time".into(),
            ),
            Workspace(w) => w.into_api(),
            Input { path, error } => {
                let inner = error.into_api();
                let message = format!("{path}: {}", inner.message);
                let mut out = ApiError::new(inner.status, inner.code, message)
                    .details(json!({"input": path}));
                out.headers = inner.headers;
                out
            }
        }
    }
}

/// The extension service: authorization, concurrency and the runner. One per gateway.
pub struct Extensions {
    pub db: Db,
    pub runner: Runner,
    /// Operator-lowered wall-clock cap for every operation.
    pub timeout_cap: Option<Duration>,
    /// Each call is recorded as a lifecycle entry in the calling app's log (D95).
    pub logs: Arc<crate::logs::LogStore>,
    channel: channel::Channel,
    /// `<data>/apps`: where each app's directory (and so its workspace) lives (D99).
    apps: PathBuf,
    /// Workspace scopes of invocations in flight (D99).
    pub scopes: Arc<workspace::Scopes>,
}

impl Extensions {
    /// The service and the receiving end of its private channel; [`Extensions::serve`] starts it.
    pub fn new(
        db: Db,
        data: PathBuf,
        bundle: PathBuf,
        launcher: PathBuf,
        isolation: crate::isolation::Isolation,
        timeout_cap: Option<Duration>,
        logs: Arc<crate::logs::LogStore>,
    ) -> (Arc<Extensions>, channel::Receiver) {
        let (channel, rx) = channel::Channel::new();
        (
            Arc::new(Extensions {
                db,
                apps: data.join("apps"),
                runner: Runner::new(data, bundle, launcher, isolation),
                timeout_cap,
                logs,
                channel,
                scopes: Arc::default(),
            }),
            rx,
        )
    }

    /// Serve the private channel on the running runtime.
    pub fn serve(self: &Arc<Self>, rx: channel::Receiver) {
        channel::serve(self.clone(), rx);
    }

    /// Whether this host can run the extension isolated right now (the worker preflight).
    pub fn available(&self, ext: &Extension) -> bool {
        self.runner.check(ext).is_ok()
    }

    /// The authorization checks in their documented order, read fresh from the DB on every
    /// call so a revocation, a host disablement or an activation applies to the next call.
    /// A DB error denies.
    pub fn authorize(&self, app: &str, ext: &Extension) -> Result<(), CallError> {
        let state = self
            .db
            .with(|c| crate::db::extension_call_state(c, app, ext.id))
            .map_err(|_| CallError::Unavailable("the platform could not check access".into()))?;
        if !state.enabled {
            return Err(CallError::Disabled);
        }
        if !state.granted {
            return Err(CallError::NotGranted);
        }
        if state.declared.is_none() {
            return Err(CallError::NotDeclared);
        }
        Ok(())
    }

    /// The app's directory, and its identity when the host assigns them (D99).
    pub fn app_location(&self, app: &str) -> Result<(PathBuf, Option<u32>), CallError> {
        let row = self
            .db
            .with(|c| crate::db::get_app(c, app))
            .map_err(|_| CallError::Unavailable("the platform could not look up the app".into()))?
            .ok_or_else(|| CallError::Unavailable("the app no longer exists".into()))?;
        let owner = row.uid.filter(|u| crate::isolation::is_app_id(*u));
        Ok((self.apps.join(app), owner))
    }

    pub fn operation_timeout(&self, op: &Operation) -> Duration {
        let own = Duration::from_secs(op.timeout_secs);
        self.timeout_cap.map_or(own, |cap| cap.min(own))
    }
}

/// The paths the service needs from the platform's own layout.
pub fn bundle_dir(paths: &Paths) -> PathBuf {
    paths.extensions.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_production_catalogue_holds_only_bundled_extensions() {
        let ids: Vec<&str> = CATALOGUE.iter().map(|e| e.id).collect();
        assert_eq!(
            ids,
            [
                "pdfium",
                "office-oxide",
                "mail-parser",
                "msg-parser",
                "rxing",
                "openpyxl",
                "python-docx",
                "python-pptx",
                "pypdf",
                "reportlab"
            ],
            "only bundled workers are registered"
        );
    }

    #[test]
    fn the_python_extensions_are_experimental_and_declare_their_formats_and_operations() {
        let expected = [
            (
                "openpyxl",
                "XLSX",
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                "MIT",
                vec![
                    "workbook.inspect",
                    "cells.read",
                    "workbook.create",
                    "workbook.edit",
                    "template.fill",
                ],
            ),
            (
                "python-docx",
                "DOCX",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                "MIT",
                vec![
                    "document.inspect",
                    "paragraphs.list",
                    "tables.list",
                    "document.create",
                    "document.edit",
                    "template.fill",
                ],
            ),
            (
                "python-pptx",
                "PPTX",
                "application/vnd.openxmlformats-officedocument.presentationml.presentation",
                "MIT",
                vec![
                    "presentation.inspect",
                    "slides.list",
                    "presentation.create",
                    "presentation.edit",
                    "template.fill",
                ],
            ),
            (
                "pypdf",
                "PDF",
                "application/pdf",
                "BSD-3-Clause",
                vec![
                    "document.inspect",
                    "forms.list",
                    "attachments.list",
                    "pdf.merge",
                    "pdf.split",
                    "pdf.edit",
                ],
            ),
            (
                "reportlab",
                "PDF",
                "application/pdf",
                "BSD-3-Clause",
                vec!["capabilities", "pdf.generate"],
            ),
        ];
        for (id, format, mime, licence, ops) in expected {
            let e = find(id).unwrap_or_else(|| panic!("{id} is registered"));
            assert!(e.experimental, "{id}");
            assert_eq!(e.formats.len(), 1, "{id}");
            assert_eq!(
                (e.formats[0].name, e.formats[0].mime),
                (format, mime),
                "{id}"
            );
            assert_eq!(e.licence, licence, "{id}");
            assert_eq!(e.dir, "python", "{id}");
            assert_eq!(e.worker, "document-worker", "{id}");
            assert_eq!(e.architectures, ["amd64", "arm64"], "{id}");
            assert_eq!(
                e.operations.iter().map(|o| o.name).collect::<Vec<_>>(),
                ops,
                "{id}"
            );
            for o in e.operations {
                let caps = o.workspace.unwrap();
                if o.output == Output::Document {
                    assert!(caps.access.contains(&Access::ReadWrite), "{id} {}", o.name);
                    assert_eq!(caps.process, Process::Together, "{id} {}", o.name);
                } else {
                    assert_eq!(o.output, Output::Json, "{id} {}", o.name);
                    assert_eq!(caps.process, Process::Each, "{id} {}", o.name);
                }
            }
            // No path or executable is exposed.
            let text = e.describe().to_string();
            assert!(
                !text.contains("libexec") && !text.contains("document-worker"),
                "{id}"
            );
        }
        assert_eq!(find("openpyxl").unwrap().engine_version, "3.1.5");
        assert_eq!(find("python-docx").unwrap().engine_version, "1.2.0");
        assert_eq!(find("python-pptx").unwrap().engine_version, "1.0.2");
        assert_eq!(find("pypdf").unwrap().engine_version, "7.4.1");
        assert_eq!(find("reportlab").unwrap().engine_version, "5.1.3");
    }

    #[test]
    fn the_python_engines_match_the_pinned_dependency_lock() {
        let lock: Value =
            serde_json::from_str(include_str!("../../extensions/python/deps.lock")).unwrap();
        for id in [
            "openpyxl",
            "python-docx",
            "python-pptx",
            "pypdf",
            "reportlab",
        ] {
            let e = find(id).unwrap();
            assert_eq!(
                e.engine_version,
                lock["engines"][id].as_str().unwrap(),
                "{id}"
            );
        }
        // Every package in the lock is pinned, with hashes, in the requirements file, and the
        // Dockerfile installs exactly that file (hashes verified, wheels only).
        let requirements = include_str!("../../extensions/python/requirements.txt");
        for (name, version) in lock["packages"].as_object().unwrap() {
            let pin = format!("{name}=={}", version.as_str().unwrap());
            let line = requirements
                .lines()
                .position(|l| l.trim_end_matches(" \\").trim() == pin)
                .unwrap_or_else(|| {
                    panic!("{pin} is not pinned in extensions/python/requirements.txt")
                });
            let hashed = requirements
                .lines()
                .skip(line + 1)
                .any(|l| l.contains("--hash=sha256:"));
            assert!(hashed, "{pin} has no hash");
        }
        let dockerfile = include_str!("../../Dockerfile");
        assert!(dockerfile.contains("--require-hashes --only-binary=:all:"));
        assert!(dockerfile.contains("extensions/python/requirements.txt"));
        // The lock's own record of the requirements file is current.
        use sha2::Digest;
        let digest = sha2::Sha256::digest(requirements.as_bytes());
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(lock["requirements_sha256"].as_str().unwrap(), hex);
    }

    #[test]
    fn the_office_oxide_revision_matches_the_lock() {
        let lock: Value = serde_json::from_str(include_str!("../../office-oxide.lock")).unwrap();
        assert_eq!(
            find("office-oxide").unwrap().engine_version,
            lock["revision"]
        );
        assert_eq!(
            find("office-oxide").unwrap().engine_version,
            lock["revision"]
        );
    }

    #[test]
    fn office_oxide_is_experimental_and_declares_its_formats_and_operations() {
        let o = find("office-oxide").unwrap();
        assert!(o.experimental);
        let names: Vec<&str> = o.formats.iter().map(|f| f.name).collect();
        assert_eq!(names, ["DOC", "DOCX", "XLS", "XLSX", "PPT", "PPTX"]);
        assert_eq!(o.licence, "MIT OR Apache-2.0");
        let ops: Vec<&str> = o.operations.iter().map(|op| op.name).collect();
        assert_eq!(
            ops,
            [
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
            ]
        );
        assert_eq!(o.limits.max_input_bytes, 50 * MIB);
        assert_eq!(o.limits.max_output_bytes, 50 * MIB);
        assert_eq!(o.limits.memory_bytes, 768 * MIB as u64);
    }

    #[test]
    fn the_mail_parser_release_matches_the_lock() {
        let lock: Value = serde_json::from_str(include_str!("../../mail-parser.lock")).unwrap();
        assert_eq!(find("mail-parser").unwrap().engine_version, lock["version"]);
    }

    #[test]
    fn the_rxing_release_matches_the_lock() {
        let lock: Value = serde_json::from_str(include_str!("../../rxing.lock")).unwrap();
        assert_eq!(find("rxing").unwrap().engine_version, lock["version"]);
    }

    #[test]
    fn rxing_is_experimental_and_declares_its_formats_and_operation() {
        let r = find("rxing").unwrap();
        assert_eq!(r.name, "rxing");
        assert_eq!(
            r.description,
            "QR code and barcode recognition from images."
        );
        assert!(r.experimental);
        assert_eq!(r.licence, "Apache-2.0");
        assert_eq!(r.upstream_url, "https://github.com/rxing-core/rxing");
        assert_eq!(
            r.formats
                .iter()
                .map(|f| (f.name, f.mime))
                .collect::<Vec<_>>(),
            [
                ("PNG", "image/png"),
                ("JPEG", "image/jpeg"),
                ("WEBP", "image/webp"),
                ("BMP", "image/bmp"),
                ("TIFF", "image/tiff"),
            ]
        );
        assert_eq!(
            r.operations.iter().map(|o| o.name).collect::<Vec<_>>(),
            ["decode"]
        );
        assert_eq!(r.limits.max_input_bytes, 20 * MIB);
        assert_eq!(r.limits.max_output_bytes, MIB);
        assert_eq!(r.limits.memory_bytes, 256 * MIB as u64);
        assert_eq!(r.limits.max_concurrency, 2);
        assert_eq!(r.architectures, ["amd64", "arm64"]);
    }

    #[test]
    fn rxing_worker_receives_the_limits_it_was_built_for() {
        let v = find("rxing").unwrap().limits.to_worker();
        let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        let src = include_str!("../../extensions/rxing/src/lib.rs");
        for key in &keys {
            assert!(
                src.contains(&format!("pub {key}:")),
                "the worker's Limits has no field {key}"
            );
        }
        // Every typed limit the worker declares is registered (no field left out).
        let mut declared: Vec<&str> = src
            .lines()
            .filter_map(|l| l.trim().strip_prefix("pub "))
            .filter_map(|l| l.strip_suffix(':'))
            .filter(|name| name.starts_with("max_") && !name.contains(' '))
            .collect();
        declared.sort_unstable();
        for name in &declared {
            assert!(keys.contains(name), "worker limit {name} is not registered");
        }
        assert_eq!(
            keys,
            [
                "max_barcodes",
                "max_decoded_bytes",
                "max_dimension",
                "max_input_bytes",
                "max_metadata_value_bytes",
                "max_output_bytes",
                "max_payload_bytes",
                "max_pixels",
                "max_raw_bytes",
                "max_results",
                "max_text_chars",
                "max_working_dimension",
            ]
        );
    }

    #[test]
    fn the_rxing_lock_matches_the_worker_cargo_lock() {
        let lock: Value = serde_json::from_str(include_str!("../../rxing.lock")).unwrap();
        let cargo_lock = include_str!("../../extensions/rxing/Cargo.lock");
        let name = lock["crate"].as_str().unwrap();
        let version = lock["version"].as_str().unwrap();
        let digest = lock["sha256"].as_str().unwrap();
        let block = cargo_lock
            .split("[[package]]")
            .find(|b| b.contains(&format!("name = \"{name}\"")))
            .unwrap_or_else(|| panic!("{name} is not pinned in the worker's Cargo.lock"));
        assert!(block.contains(&format!("version = \"{version}\"")));
        assert!(block.contains(&format!("checksum = \"{digest}\"")));
    }

    #[test]
    fn the_msg_parser_release_matches_the_lock() {
        let lock: Value = serde_json::from_str(include_str!("../../msg-parser.lock")).unwrap();
        assert_eq!(find("msg-parser").unwrap().engine_version, lock["version"]);
    }

    #[test]
    fn mail_parser_and_msg_parser_declare_their_formats_and_operations() {
        let m = find("mail-parser").unwrap();
        assert!(!m.experimental);
        assert_eq!(m.formats.len(), 1);
        assert_eq!(m.formats[0].name, "EML");
        assert_eq!(m.licence, "Apache-2.0 OR MIT");
        assert_eq!(
            m.operations.iter().map(|o| o.name).collect::<Vec<_>>(),
            [
                "inspect",
                "extract",
                "attachments.list",
                "attachments.extract"
            ]
        );
        assert_eq!(m.limits.max_input_bytes, 50 * MIB);
        assert_eq!(m.limits.max_output_bytes, 50 * MIB);
        assert_eq!(m.limits.memory_bytes, 256 * MIB as u64);
        let s = find("msg-parser").unwrap();
        assert!(s.experimental);
        assert_eq!(s.formats.len(), 1);
        assert_eq!(s.formats[0].name, "MSG");
        assert_eq!(s.licence, "MIT");
        assert_eq!(
            s.operations.iter().map(|o| o.name).collect::<Vec<_>>(),
            [
                "inspect",
                "extract",
                "attachments.list",
                "attachments.extract"
            ]
        );
        assert_eq!(s.limits.max_input_bytes, 50 * MIB);
        assert_eq!(s.limits.max_output_bytes, 50 * MIB);
        assert_eq!(s.limits.memory_bytes, 256 * MIB as u64);
    }

    #[test]
    fn email_workers_receive_the_limits_they_were_built_for() {
        for (id, src) in [
            (
                "mail-parser",
                include_str!("../../extensions/mail-parser/src/lib.rs"),
            ),
            (
                "msg-parser",
                include_str!("../../extensions/msg-parser/src/lib.rs"),
            ),
        ] {
            let v = find(id).unwrap().limits.to_worker();
            let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
            keys.sort_unstable();
            for key in &keys {
                assert!(
                    src.contains(&format!("pub {key}:")),
                    "{id}: the worker's Limits has no field {key}"
                );
            }
            // Every typed limit the worker declares is registered (no field left out).
            let mut declared: Vec<&str> = src
                .lines()
                .filter_map(|l| l.trim().strip_prefix("pub "))
                .filter_map(|l| l.strip_suffix(':'))
                .filter(|name| name.starts_with("max_") && !name.contains(' '))
                .collect();
            declared.sort_unstable();
            for name in &declared {
                assert!(
                    keys.contains(name),
                    "{id}: worker limit {name} is not registered"
                );
            }
        }
    }

    #[test]
    fn email_locks_match_the_workers_cargo_locks() {
        for (lock, cargo_lock) in [
            (
                include_str!("../../mail-parser.lock"),
                include_str!("../../extensions/mail-parser/Cargo.lock"),
            ),
            (
                include_str!("../../msg-parser.lock"),
                include_str!("../../extensions/msg-parser/Cargo.lock"),
            ),
        ] {
            let lock: Value = serde_json::from_str(lock).unwrap();
            let name = lock["crate"].as_str().unwrap();
            let version = lock["version"].as_str().unwrap();
            let digest = lock["sha256"].as_str().unwrap();
            let block = cargo_lock
                .split("[[package]]")
                .find(|b| b.contains(&format!("name = \"{name}\"")))
                .unwrap_or_else(|| panic!("{name} is not pinned in the worker's Cargo.lock"));
            assert!(
                block.contains(&format!("version = \"{version}\"")),
                "{name}"
            );
            assert!(
                block.contains(&format!("checksum = \"{digest}\"")),
                "{name}"
            );
        }
    }

    #[test]
    fn the_engine_revision_matches_the_lock() {
        let lock: Value = serde_json::from_str(include_str!("../../pdfium.lock")).unwrap();
        assert_eq!(find("pdfium").unwrap().engine_version, lock["version"]);
    }

    #[test]
    fn registrations_are_consistent() {
        let mut ids = std::collections::HashSet::new();
        for a in CATALOGUE {
            assert!(ids.insert(a.id), "duplicate extension id");
            assert!(valid_id(a.id));
            assert!(!a.formats.is_empty() && !a.architectures.is_empty());
            let mut names = std::collections::HashSet::new();
            for o in a.operations {
                assert!(names.insert(o.name), "duplicate operation");
                assert!(o.timeout_secs >= 1);
            }
            assert!(a.limits.max_concurrency >= 1);
            assert!(a.limits.max_concurrency <= runner::MAX_SLOTS);
            for (name, _) in a.limits.engine {
                assert!(!["max_input_bytes", "max_output_bytes"].contains(name));
            }
        }
    }

    #[test]
    fn office_oxide_worker_receives_the_limits_it_was_built_for() {
        let v = find("office-oxide").unwrap().limits.to_worker();
        let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "max_embedded_depth",
                "max_embedded_packages",
                "max_image_bytes",
                "max_inflate_ratio",
                "max_input_bytes",
                "max_memory_bytes",
                "max_nodes",
                "max_output_bytes",
                "max_package_bytes",
                "max_package_entries",
                "max_part_bytes",
                "max_sections",
                "max_text_chars",
                "max_text_output_chars",
                "max_units",
            ]
        );
        // The worker's own Limits struct accepts exactly these names.
        let src = include_str!("../../extensions/office-oxide/src/lib.rs");
        for key in keys {
            assert!(
                src.contains(&format!("pub {key}:")),
                "the worker's Limits has no field {key}"
            );
        }
    }

    #[test]
    fn the_worker_receives_the_limits_it_was_built_for() {
        let v = find("pdfium").unwrap().limits.to_worker();
        let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "max_coordinate_chars",
                "max_dimension",
                "max_document_pages",
                "max_input_bytes",
                "max_nodes",
                "max_output_bytes",
                "max_pages_per_call",
                "max_pixels"
            ]
        );
    }

    #[test]
    fn ids_follow_the_engine_name_syntax() {
        for ok in ["pdfium", "office-oxide", "tesseract", "a", "x2"] {
            assert!(valid_id(ok), "{ok}");
        }
        for bad in [
            "", "PDFium", "-x", "x-", "a--b", "1x", "a_b", "a.b", "a/b", "é",
        ] {
            assert!(!valid_id(bad), "{bad}");
        }
        assert!(!valid_id(&"a".repeat(65)));
    }

    #[test]
    fn descriptions_expose_no_paths() {
        let v = find("pdfium").unwrap().describe();
        let text = v.to_string();
        assert!(!text.contains("libexec") && !text.contains("pdfium-worker"));
        assert!(!text.contains("libpdfium"));
        let text = find("office-oxide").unwrap().describe().to_string();
        assert!(!text.contains("libexec") && !text.contains("office-oxide-worker"));
        for id in ["mail-parser", "msg-parser", "rxing"] {
            let text = find(id).unwrap().describe().to_string();
            assert!(!text.contains("libexec"), "{id}");
            assert!(!text.contains(&format!("{id}-worker")), "{id}");
        }
    }

    #[test]
    fn every_extension_has_a_short_summary() {
        for ext in CATALOGUE {
            // D102: one phrase a person can scan in a list, not a sentence.
            assert!(!ext.summary.is_empty(), "{}", ext.id);
            assert!(ext.summary.len() <= 48, "{}: {}", ext.id, ext.summary);
            assert!(!ext.summary.ends_with('.'), "{}: {}", ext.id, ext.summary);
            assert_eq!(ext.describe()["summary"], json!(ext.summary), "{}", ext.id);
        }
    }

    #[test]
    fn the_launcher_publishes_the_same_channel_url() {
        let src = include_str!("../../launcher/launcher.c");
        assert!(src.contains(&format!("#define EXTENSION_CHANNEL_URL \"{CHANNEL_URL}\"")));
        assert!(src.contains(&format!("\"{URL_ENV}\"")));
        let addr = crate::egress::EXTENSION_CHANNEL;
        assert_eq!(CHANNEL_URL, format!("http://{}", addr.ip()));
        assert_eq!(addr.port(), 80);
    }

    #[test]
    fn the_launcher_publishes_the_workspace_variable_inside_the_data_directory() {
        let src = include_str!("../../launcher/launcher.c");
        assert!(src.contains(&format!("\"{}\"", workspace::WORKSPACE_ENV)));
        assert!(src.contains(&format!("\"%s/{}\"", workspace::WORKSPACE_DIR)));
        assert!(crate::validate::is_reserved_prefix(
            workspace::WORKSPACE_ENV
        ));
    }

    #[test]
    fn descriptions_say_which_invocation_modes_each_operation_supports() {
        for ext in CATALOGUE {
            for (i, o) in ext.describe()["operations"]
                .as_array()
                .unwrap()
                .iter()
                .enumerate()
            {
                assert_eq!(o["invocation"], json!(["inline", "workspace"]));
                let op = &ext.operations[i];
                let caps = op.workspace.unwrap();
                if caps.inputs.contains(&InputKind::None) && caps.process == Process::Each {
                    // An inspection that takes no document (`reportlab capabilities`): the result
                    // comes back in the response and nothing is written.
                    assert_eq!(
                        o["workspace"]["access"],
                        json!(["read"]),
                        "{} {}",
                        ext.id,
                        op.name
                    );
                    assert_eq!(
                        o["workspace"]["inputs"],
                        json!(["none"]),
                        "{} {}",
                        ext.id,
                        op.name
                    );
                    assert_eq!(
                        o["workspace"]["outputs"],
                        json!(["api"]),
                        "{} {}",
                        ext.id,
                        op.name
                    );
                    continue;
                }
                assert!(
                    o["workspace"]["access"]
                        .as_array()
                        .unwrap()
                        .contains(&json!("read_output"))
                );
                if op.output == Output::Document {
                    // D101: a document-writing operation takes its inputs together (several may be
                    // combined into one document) and may also change them in place.
                    assert_eq!(
                        o["workspace"]["process"], "together",
                        "{} {}",
                        ext.id, op.name
                    );
                    let access = o["workspace"]["access"].as_array().unwrap();
                    assert!(
                        access.contains(&json!("read_write")),
                        "{} {}",
                        ext.id,
                        op.name
                    );
                } else {
                    assert_eq!(o["workspace"]["process"], "each", "{} {}", ext.id, op.name);
                    assert!(
                        !o["workspace"]["access"]
                            .as_array()
                            .unwrap()
                            .contains(&json!("read_write")),
                        "{} {}",
                        ext.id,
                        op.name
                    );
                }
            }
        }
    }

    #[test]
    fn refusals_map_to_stable_statuses() {
        let status = |code: &str| {
            CallError::Worker {
                code: code.into(),
                message: "m".into(),
            }
            .into_api()
            .status
        };
        assert_eq!(
            status("malformed_document"),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(status("limit_exceeded"), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            status("unsupported_content"),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(
            status("encrypted_document"),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(status("invalid_options"), StatusCode::BAD_REQUEST);
        assert_eq!(status("internal"), StatusCode::BAD_GATEWAY);
        assert_eq!(
            CallError::Timeout.into_api().status,
            StatusCode::GATEWAY_TIMEOUT
        );
        for (e, code) in [
            (CallError::Disabled, "extension_disabled"),
            (CallError::NotGranted, "extension_not_granted"),
            (CallError::NotDeclared, "extension_not_declared"),
        ] {
            let api = e.into_api();
            assert_eq!(api.status, StatusCode::FORBIDDEN);
            assert_eq!(api.code, code);
        }
    }
}
