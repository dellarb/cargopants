//! Operation dispatch and the shared document, page and geometry helpers.
//!
//! Geometry: every box this worker returns is `[left, top, right, bottom]` in points on the
//! upright page (page rotation applied) with the origin at the top-left, rounded to 0.01.
//! Page numbers are 1-based; every other index (images, attachments, signatures) is the
//! 0-based `index` a list operation returned.

mod doc;
mod marks;
mod render;
mod text;

use crate::api::*;
use crate::{Fail, Limits, Output};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::ffi::c_int;
use std::ptr::null_mut;

pub const OPERATIONS: &[&str] = &[
    "document.info",
    "pages.info",
    "text.extract",
    "text.search",
    "render.page",
    "render.thumbnail",
    "images.list",
    "images.extract",
    "outline.list",
    "links.list",
    "structure.get",
    "annotations.list",
    "forms.get",
    "attachments.list",
    "attachments.extract",
    "signatures.list",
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
    let ctx = Ctx::open(data, limits.clone())?;
    match op {
        "document.info" => doc::info(&ctx, options),
        "pages.info" => doc::pages(&ctx, options),
        "outline.list" => doc::outline(&ctx, options),
        "attachments.list" => doc::attachments_list(&ctx, options),
        "attachments.extract" => doc::attachments_extract(&ctx, options),
        "signatures.list" => doc::signatures(&ctx, options),
        "text.extract" => text::extract(&ctx, options),
        "text.search" => text::search(&ctx, options),
        "render.page" => render::page(&ctx, options),
        "render.thumbnail" => render::thumbnail(&ctx, options),
        "images.list" => render::images_list(&ctx, options),
        "images.extract" => render::images_extract(&ctx, options),
        "links.list" => marks::links(&ctx, options),
        "structure.get" => marks::structure(&ctx, options),
        "annotations.list" => marks::annotations(&ctx, options),
        "forms.get" => marks::forms(&ctx, options),
        _ => Err(Fail::new(
            "unsupported_operation",
            "the operation is not supported",
        )),
    }
}

pub fn opts<T: DeserializeOwned>(v: Value) -> Result<T, Fail> {
    serde_json::from_value(v).map_err(|e| {
        // serde's messages name fields and expected types, never the document.
        Fail::options(format!("invalid options: {e}"))
    })
}

pub fn r2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// An open document. Everything PDFium hands out is closed before the document is.
pub struct Ctx {
    pub api: Api,
    pub doc: H,
    form: std::cell::Cell<H>,
    _data: Vec<u8>,
    pub count: i32,
    pub limits: Limits,
}

impl Ctx {
    fn open(data: Vec<u8>, limits: Limits) -> Result<Ctx, Fail> {
        let exe = std::env::current_exe()
            .map_err(|_| Fail::new("internal", "cannot locate the PDF runtime"))?;
        let lib = exe
            .parent()
            .map(|d| d.join("libpdfium.so"))
            .ok_or_else(|| Fail::new("internal", "cannot locate the PDF runtime"))?;
        let api = unsafe { Api::load(&lib) }.map_err(|m| Fail::new("internal", m))?;
        let config = LibraryConfig {
            version: 2,
            user_font_paths: std::ptr::null(),
            isolate: null_mut(),
            v8_embedder_slot: 0,
            platform: null_mut(),
            renderer_type: 0,
        };
        unsafe { (api.FPDF_InitLibraryWithConfig)(&config) };
        let doc = unsafe {
            (api.FPDF_LoadMemDocument64)(data.as_ptr().cast(), data.len(), std::ptr::null())
        };
        if doc.is_null() {
            let code = unsafe { (api.FPDF_GetLastError)() };
            unsafe { (api.FPDF_DestroyLibrary)() };
            return Err(match code {
                4 | 5 => Fail::new(
                    "encrypted_document",
                    "the document is password protected or its security handler is unsupported",
                ),
                _ => Fail::new(
                    "malformed_document",
                    "the document could not be parsed as a PDF",
                ),
            });
        }
        let count = unsafe { (api.FPDF_GetPageCount)(doc) };
        let ctx = Ctx {
            api,
            doc,
            form: std::cell::Cell::new(null_mut()),
            _data: data,
            count: count.max(0),
            limits,
        };
        if ctx.count as usize > ctx.limits.max_document_pages {
            return Err(Fail::limit(format!(
                "the document has more than {} pages",
                ctx.limits.max_document_pages
            )));
        }
        Ok(ctx)
    }

    /// The form-fill environment, created on first use. It carries no callbacks, no script
    /// engine and no platform: values are only read, never changed or submitted.
    pub fn form(&self) -> Result<H, Fail> {
        if self.form.get().is_null() {
            // PDFium keeps this pointer for the environment's whole life (and reads it again when
            // the environment is destroyed), so it is deliberately never freed: the process ends
            // right after this one call.
            let info: &'static mut [u64; 128] = Box::leak(Box::new([0u64; 128]));
            info[0] = 1; // FPDF_FORMFILLINFO.version = 1, every callback null
            let h = unsafe {
                (self.api.FPDFDOC_InitFormFillEnvironment)(self.doc, info.as_mut_ptr().cast())
            };
            if h.is_null() {
                return Err(Fail::new("internal", "the form reader could not start"));
            }
            self.form.set(h);
        }
        Ok(self.form.get())
    }

    pub fn load_page(&self, number: u32) -> Result<Page<'_>, Fail> {
        if number < 1 || number > self.count as u32 {
            return Err(Fail::new(
                "page_out_of_range",
                format!(
                    "page {number} does not exist; the document has {} pages",
                    self.count
                ),
            ));
        }
        let h = unsafe { (self.api.FPDF_LoadPage)(self.doc, number as c_int - 1) };
        if h.is_null() {
            return Err(Fail::new(
                "malformed_document",
                format!("page {number} could not be loaded"),
            ));
        }
        let w = unsafe { (self.api.FPDF_GetPageWidthF)(h) } as f64;
        let hgt = unsafe { (self.api.FPDF_GetPageHeightF)(h) } as f64;
        let page = Page {
            ctx: self,
            h,
            number,
            w,
            hgt,
        };
        if !(w.is_finite() && hgt.is_finite())
            || w <= 0.0
            || hgt <= 0.0
            || w > 200_000.0
            || hgt > 200_000.0
        {
            return Err(Fail::limit(format!(
                "page {number} has an unsupported size"
            )));
        }
        Ok(page)
    }

    /// Resolve a page selection to ascending 1-based page numbers.
    pub fn select(&self, sel: &Option<PageSel>) -> Result<Vec<u32>, Fail> {
        let max = self.limits.max_pages_per_call;
        let pages: BTreeSet<u32> = match sel {
            None => (1..=self.count as u32).collect(),
            Some(PageSel::One(n)) => [*n].into_iter().collect(),
            Some(PageSel::Spec(s)) => parse_spec(s, self.count as u32)?,
        };
        for &p in &pages {
            if p < 1 || p > self.count as u32 {
                return Err(Fail::new(
                    "page_out_of_range",
                    format!(
                        "page {p} does not exist; the document has {} pages",
                        self.count
                    ),
                ));
            }
        }
        if pages.len() > max {
            return Err(Fail::limit(format!(
                "{} pages selected; at most {max} pages can be processed per call",
                pages.len()
            )));
        }
        Ok(pages.into_iter().collect())
    }

    pub fn single(&self, page: u32) -> Result<Page<'_>, Fail> {
        self.load_page(page)
    }
}

impl Drop for Ctx {
    fn drop(&mut self) {
        unsafe {
            if !self.form.get().is_null() {
                (self.api.FPDFDOC_ExitFormFillEnvironment)(self.form.get());
            }
            (self.api.FPDF_CloseDocument)(self.doc);
            (self.api.FPDF_DestroyLibrary)();
        }
    }
}

/// `"3"`, `"1-3,7"`, `"5-"` (to the last page) or `"all"`.
fn parse_spec(spec: &str, last: u32) -> Result<BTreeSet<u32>, Fail> {
    let bad = || Fail::options("pages must look like \"3\", \"1-3,7\", \"5-\" or \"all\"");
    let spec = spec.trim();
    if spec.eq_ignore_ascii_case("all") {
        return Ok((1..=last).collect());
    }
    if spec.is_empty() || spec.len() > 256 {
        return Err(bad());
    }
    let mut out = BTreeSet::new();
    for item in spec.split(',') {
        let item = item.trim();
        let (a, b) = match item.split_once('-') {
            None => {
                let n: u32 = item.parse().map_err(|_| bad())?;
                (n, n)
            }
            Some((a, "")) => (a.trim().parse().map_err(|_| bad())?, last),
            Some((a, b)) => (
                a.trim().parse().map_err(|_| bad())?,
                b.trim().parse().map_err(|_| bad())?,
            ),
        };
        if a < 1 || b < a {
            return Err(bad());
        }
        if b > last {
            return Err(Fail::new(
                "page_out_of_range",
                format!("page {b} does not exist; the document has {last} pages"),
            ));
        }
        out.extend(a..=b);
        if out.len() > 1_000_000 {
            return Err(Fail::limit("too many pages selected"));
        }
    }
    Ok(out)
}

#[derive(Deserialize, Clone, Debug)]
#[serde(untagged)]
pub enum PageSel {
    One(u32),
    Spec(String),
}

/// A region of the upright page in points, `[left, top, right, bottom]` as an object.
#[derive(Deserialize, Clone, Copy, Debug)]
#[serde(deny_unknown_fields)]
pub struct Region {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}
impl Region {
    /// Validate against the page, clamping to its bounds.
    pub fn on(&self, page: &Page<'_>) -> Result<Region, Fail> {
        let all = [self.left, self.top, self.right, self.bottom];
        if all.iter().any(|v| !v.is_finite()) {
            return Err(Fail::options("region values must be finite numbers"));
        }
        let r = Region {
            left: self.left.max(0.0),
            top: self.top.max(0.0),
            right: self.right.min(page.w),
            bottom: self.bottom.min(page.hgt),
        };
        if r.right - r.left < 0.01 || r.bottom - r.top < 0.01 {
            return Err(Fail::options("the region is empty or outside the page"));
        }
        Ok(r)
    }
    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.left && x <= self.right && y >= self.top && y <= self.bottom
    }
}

pub struct Page<'c> {
    pub ctx: &'c Ctx,
    pub h: H,
    pub number: u32,
    /// Upright width and height in points.
    pub w: f64,
    pub hgt: f64,
}
const GEOM_SCALE: f64 = 1000.0;
impl Page<'_> {
    fn dims(&self) -> (c_int, c_int) {
        (
            (self.w * GEOM_SCALE).round() as c_int,
            (self.hgt * GEOM_SCALE).round() as c_int,
        )
    }
    /// PDF page space -> upright top-left space.
    pub fn up(&self, x: f64, y: f64) -> (f64, f64) {
        let (sw, sh) = self.dims();
        let (mut dx, mut dy) = (0, 0);
        let ok = unsafe {
            (self.ctx.api.FPDF_PageToDevice)(self.h, 0, 0, sw, sh, 0, x, y, &mut dx, &mut dy)
        };
        if ok == 0 {
            return (0.0, 0.0);
        }
        (dx as f64 / GEOM_SCALE, dy as f64 / GEOM_SCALE)
    }
    /// Upright top-left space -> PDF page space.
    pub fn down(&self, x: f64, y: f64) -> (f64, f64) {
        let (sw, sh) = self.dims();
        let (mut px, mut py) = (0.0, 0.0);
        let ok = unsafe {
            (self.ctx.api.FPDF_DeviceToPage)(
                self.h,
                0,
                0,
                sw,
                sh,
                0,
                (x * GEOM_SCALE).round() as c_int,
                (y * GEOM_SCALE).round() as c_int,
                &mut px,
                &mut py,
            )
        };
        if ok == 0 {
            (0.0, 0.0)
        } else {
            (px, py)
        }
    }
    /// The upright bounding box of a rectangle given in PDF page space.
    pub fn boxed(&self, left: f64, bottom: f64, right: f64, top: f64) -> [f64; 4] {
        let pts = [
            self.up(left, bottom),
            self.up(right, bottom),
            self.up(left, top),
            self.up(right, top),
        ];
        let xs = pts.iter().map(|p| p.0);
        let ys = pts.iter().map(|p| p.1);
        [
            r2(xs.clone().fold(f64::MAX, f64::min)),
            r2(ys.clone().fold(f64::MAX, f64::min)),
            r2(xs.fold(f64::MIN, f64::max)),
            r2(ys.fold(f64::MIN, f64::max)),
        ]
    }
}
impl Drop for Page<'_> {
    fn drop(&mut self) {
        unsafe { (self.ctx.api.FPDF_ClosePage)(self.h) };
    }
}

/// Loaded text of a page.
pub struct TextPage<'p, 'c> {
    pub page: &'p Page<'c>,
    pub h: H,
}
impl<'p, 'c> TextPage<'p, 'c> {
    pub fn load(page: &'p Page<'c>) -> Result<Self, Fail> {
        let h = unsafe { (page.ctx.api.FPDFText_LoadPage)(page.h) };
        if h.is_null() {
            return Err(Fail::new(
                "malformed_document",
                format!("the text of page {} could not be read", page.number),
            ));
        }
        Ok(TextPage { page, h })
    }
    pub fn count(&self) -> i32 {
        unsafe { (self.page.ctx.api.FPDFText_CountChars)(self.h) }.max(0)
    }
    pub fn range(&self, start: i32, n: i32) -> String {
        if n <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; n as usize + 1];
        let got =
            unsafe { (self.page.ctx.api.FPDFText_GetText)(self.h, start, n, buf.as_mut_ptr()) };
        let len = (got.max(1) - 1) as usize;
        String::from_utf16_lossy(&buf[..len.min(buf.len())])
    }
}
impl Drop for TextPage<'_, '_> {
    fn drop(&mut self) {
        unsafe { (self.page.ctx.api.FPDFText_ClosePage)(self.h) };
    }
}

pub fn limit_text(ctx: &Ctx, n: i32, what: &str) -> Result<(), Fail> {
    // A page's text is held as UTF-16 and then UTF-8: bound it well inside the output limit.
    if n as usize > ctx.limits.max_output_bytes {
        return Err(Fail::limit(format!(
            "the {what} is larger than the output limit"
        )));
    }
    Ok(())
}

/// A PDF date (`D:YYYYMMDDHHmmSS+HH'mm'`) as ISO 8601, when it is well formed.
pub fn pdf_date(raw: &str) -> Option<String> {
    let s = raw.strip_prefix("D:").unwrap_or(raw);
    let digits = |from: usize, len: usize| -> Option<u32> { s.get(from..from + len)?.parse().ok() };
    let (y, mo, d) = (
        digits(0, 4)?,
        digits(4, 2).unwrap_or(1),
        digits(6, 2).unwrap_or(1),
    );
    let (h, mi, sec) = (
        digits(8, 2).unwrap_or(0),
        digits(10, 2).unwrap_or(0),
        digits(12, 2).unwrap_or(0),
    );
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    let tz = match s.get(14..) {
        None | Some("") | Some("Z") | Some("z") => "Z".to_string(),
        Some(t) if t.starts_with('+') || t.starts_with('-') => {
            let rest: String = t[1..].chars().filter(|c| c.is_ascii_digit()).collect();
            let (th, tm) = (
                rest.get(0..2)?.parse::<u32>().ok()?,
                rest.get(2..4)
                    .and_then(|m| m.parse::<u32>().ok())
                    .unwrap_or(0),
            );
            format!("{}{:02}:{:02}", &t[..1], th, tm)
        }
        _ => return None,
    };
    Some(format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{sec:02}{tz}"))
}

pub fn to_cstring(s: &str) -> std::ffi::CString {
    std::ffi::CString::new(s).unwrap_or_default()
}
