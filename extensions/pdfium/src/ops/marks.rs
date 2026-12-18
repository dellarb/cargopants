//! Navigation and structure: links, tagged structure, annotations and form values.
//! Links are described, never followed; form values are read, never changed or submitted.

use super::doc::{action_json, dest_json};
use super::*;
use std::ffi::{c_float, c_uint};

const STRING_MAX: usize = 1 << 20;

pub fn links(ctx: &Ctx, options: Value) -> Result<Output, Fail> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct O {
        pages: Option<PageSel>,
    }
    let o: O = opts(options)?;
    let api = &ctx.api;
    let mut budget = ctx.limits.max_nodes;
    let mut out = Vec::new();
    for n in ctx.select(&o.pages)? {
        let page = ctx.load_page(n)?;
        let mut items = Vec::new();
        let mut start: i32 = 0;
        let mut link: H = null_mut();
        while unsafe { (api.FPDFLink_Enumerate)(page.h, &mut start, &mut link) } != 0 {
            if budget == 0 {
                return Err(Fail::limit("the document has too many links to list"));
            }
            budget -= 1;
            let mut r = RectF::default();
            let have = unsafe { (api.FPDFLink_GetAnnotRect)(link, &mut r) } != 0;
            let action = unsafe { (api.FPDFLink_GetAction)(link) };
            let mut dest = unsafe { (api.FPDFLink_GetDest)(ctx.doc, link) };
            if dest.is_null()
                && !action.is_null()
                && unsafe { (api.FPDFAction_GetType)(action) } == 1
            {
                dest = unsafe { (api.FPDFAction_GetDest)(ctx.doc, action) };
            }
            items.push(json!({
                "box": have.then(|| page.boxed(r.left as f64, r.bottom as f64, r.right as f64, r.top as f64)),
                "action": action_json(ctx, action),
                "destination": dest_json(ctx, dest),
            }));
        }
        // URLs that only appear as text on the page (not link annotations).
        let mut text_urls = Vec::new();
        let tp = TextPage::load(&page)?;
        let web = unsafe { (api.FPDFLink_LoadWebLinks)(tp.h) };
        if !web.is_null() {
            let count = unsafe { (api.FPDFLink_CountWebLinks)(web) }.max(0);
            for i in 0..count {
                if budget == 0 {
                    unsafe { (api.FPDFLink_CloseWebLinks)(web) };
                    return Err(Fail::limit("the document has too many links to list"));
                }
                budget -= 1;
                let need = unsafe { (api.FPDFLink_GetURL)(web, i, null_mut(), 0) };
                if need <= 1 || need > 8192 {
                    continue;
                }
                let mut buf = vec![0u16; need as usize];
                let got = unsafe { (api.FPDFLink_GetURL)(web, i, buf.as_mut_ptr(), need) };
                let url = String::from_utf16_lossy(&buf[..(got.max(1) - 1) as usize]);
                let rects = unsafe { (api.FPDFLink_CountRects)(web, i) }.clamp(0, 16);
                let mut boxes = Vec::new();
                for rr in 0..rects {
                    let (mut l, mut t, mut r, mut b) = (0.0, 0.0, 0.0, 0.0);
                    if unsafe { (api.FPDFLink_GetRect)(web, i, rr, &mut l, &mut t, &mut r, &mut b) }
                        != 0
                    {
                        boxes.push(page.boxed(l, b, r, t));
                    }
                }
                text_urls.push(json!({"url": url, "boxes": boxes}));
            }
            unsafe { (api.FPDFLink_CloseWebLinks)(web) };
        }
        out.push(json!({"page": n, "links": items, "text_urls": text_urls}));
    }
    Ok(Output::json(json!({"pages": out})))
}

pub fn structure(ctx: &Ctx, options: Value) -> Result<Output, Fail> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct O {
        pages: Option<PageSel>,
        max_depth: Option<usize>,
    }
    let o: O = opts(options)?;
    let api = &ctx.api;
    let max_depth = o.max_depth.unwrap_or(32).clamp(1, 64);
    let mut budget = ctx.limits.max_nodes;
    let mut truncated = false;
    let mut pages = Vec::new();
    for n in ctx.select(&o.pages)? {
        let page = ctx.load_page(n)?;
        let tree = unsafe { (api.FPDF_StructTree_GetForPage)(page.h) };
        let mut elements = Vec::new();
        if !tree.is_null() {
            let count = unsafe { (api.FPDF_StructTree_CountChildren)(tree) }.max(0);
            for i in 0..count {
                let el = unsafe { (api.FPDF_StructTree_GetChildAtIndex)(tree, i) };
                if let Some(node) = element(ctx, el, 1, max_depth, &mut budget, &mut truncated) {
                    elements.push(node);
                }
            }
            unsafe { (api.FPDF_StructTree_Close)(tree) };
        }
        pages.push(json!({"page": n, "elements": elements}));
    }
    Ok(Output::json(json!({
        "tagged": unsafe { (api.FPDFCatalog_IsTagged)(ctx.doc) } != 0,
        "pages": pages,
        "truncated": truncated,
    })))
}

fn element(
    ctx: &Ctx,
    el: H,
    depth: usize,
    max_depth: usize,
    budget: &mut usize,
    truncated: &mut bool,
) -> Option<Value> {
    if el.is_null() {
        return None;
    }
    if *budget == 0 {
        *truncated = true;
        return None;
    }
    *budget -= 1;
    let api = &ctx.api;
    let s = |f: unsafe extern "C" fn(
        H,
        *mut std::ffi::c_void,
        std::ffi::c_ulong,
    ) -> std::ffi::c_ulong| wide_string(STRING_MAX, |b, l| unsafe { f(el, b, l) });
    let mcid = unsafe { (api.FPDF_StructElement_GetMarkedContentID)(el) };
    let mut children = Vec::new();
    let count = unsafe { (api.FPDF_StructElement_CountChildren)(el) }.max(0);
    if depth >= max_depth {
        if count > 0 {
            *truncated = true;
        }
    } else {
        for i in 0..count {
            let child = unsafe { (api.FPDF_StructElement_GetChildAtIndex)(el, i) };
            if let Some(node) = element(ctx, child, depth + 1, max_depth, budget, truncated) {
                children.push(node);
            }
            if *budget == 0 {
                *truncated = true;
                break;
            }
        }
    }
    Some(json!({
        "type": s(api.FPDF_StructElement_GetType),
        "title": s(api.FPDF_StructElement_GetTitle),
        "alt_text": s(api.FPDF_StructElement_GetAltText),
        "actual_text": s(api.FPDF_StructElement_GetActualText),
        "id": s(api.FPDF_StructElement_GetID),
        "lang": s(api.FPDF_StructElement_GetLang),
        "marked_content_id": (mcid >= 0).then_some(mcid),
        "children": children,
    }))
}

const SUBTYPES: [&str; 29] = [
    "unknown",
    "text",
    "link",
    "free_text",
    "line",
    "square",
    "circle",
    "polygon",
    "polyline",
    "highlight",
    "underline",
    "squiggly",
    "strikeout",
    "stamp",
    "caret",
    "ink",
    "popup",
    "file_attachment",
    "sound",
    "movie",
    "widget",
    "screen",
    "printer_mark",
    "trap_net",
    "watermark",
    "three_d",
    "rich_media",
    "xfa_widget",
    "redact",
];

struct Annot<'p, 'c> {
    page: &'p Page<'c>,
    h: H,
}
impl<'p, 'c> Annot<'p, 'c> {
    fn open(page: &'p Page<'c>, index: i32) -> Option<Annot<'p, 'c>> {
        let h = unsafe { (page.ctx.api.FPDFPage_GetAnnot)(page.h, index) };
        (!h.is_null()).then_some(Annot { page, h })
    }
    fn subtype(&self) -> i32 {
        unsafe { (self.page.ctx.api.FPDFAnnot_GetSubtype)(self.h) }
    }
    fn rect(&self) -> Option<[f64; 4]> {
        let mut r = RectF::default();
        (unsafe { (self.page.ctx.api.FPDFAnnot_GetRect)(self.h, &mut r) } != 0).then(|| {
            self.page
                .boxed(r.left as f64, r.bottom as f64, r.right as f64, r.top as f64)
        })
    }
    fn string(&self, key: &str) -> Option<String> {
        let k = to_cstring(key);
        wide_string(STRING_MAX, |b, l| unsafe {
            (self.page.ctx.api.FPDFAnnot_GetStringValue)(self.h, k.as_ptr(), b, l)
        })
    }
    fn color(&self, key: &str, kind: i32) -> Value {
        let k = to_cstring(key);
        if unsafe { (self.page.ctx.api.FPDFAnnot_HasKey)(self.h, k.as_ptr()) } == 0 {
            return Value::Null;
        }
        let (mut r, mut g, mut b, mut a): (c_uint, c_uint, c_uint, c_uint) = (0, 0, 0, 0);
        if unsafe {
            (self.page.ctx.api.FPDFAnnot_GetColor)(self.h, kind, &mut r, &mut g, &mut b, &mut a)
        } != 0
        {
            json!([r, g, b, a])
        } else {
            Value::Null
        }
    }
}
impl Drop for Annot<'_, '_> {
    fn drop(&mut self) {
        unsafe { (self.page.ctx.api.FPDFPage_CloseAnnot)(self.h) };
    }
}

pub fn annotations(ctx: &Ctx, options: Value) -> Result<Output, Fail> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct O {
        pages: Option<PageSel>,
    }
    let o: O = opts(options)?;
    let api = &ctx.api;
    let mut budget = ctx.limits.max_nodes;
    let mut pages = Vec::new();
    for n in ctx.select(&o.pages)? {
        let page = ctx.load_page(n)?;
        let count = unsafe { (api.FPDFPage_GetAnnotCount)(page.h) }.max(0);
        let mut items = Vec::new();
        for i in 0..count {
            if budget == 0 {
                return Err(Fail::limit("the document has too many annotations to list"));
            }
            budget -= 1;
            let Some(a) = Annot::open(&page, i) else {
                continue;
            };
            let kind = a.subtype();
            let created = a.string("CreationDate");
            let modified = a.string("M");
            let mut entry = json!({
                "index": i,
                "subtype": SUBTYPES.get(kind.max(0) as usize).copied().unwrap_or("unknown"),
                "box": a.rect(),
                "flags": unsafe { (api.FPDFAnnot_GetFlags)(a.h) },
                "name": a.string("NM"),
                "contents": a.string("Contents"),
                "author": a.string("T"),
                "subject": a.string("Subj"),
                "created": created.as_deref().and_then(pdf_date).or(created),
                "modified": modified.as_deref().and_then(pdf_date).or(modified),
                "color": a.color("C", 0),
                "interior_color": a.color("IC", 1),
            });
            if matches!(kind, 9..=12) {
                let q = unsafe { (api.FPDFAnnot_CountAttachmentPoints)(a.h) }.min(256);
                let mut quads = Vec::new();
                for qi in 0..q {
                    let mut quad = QuadF::default();
                    if unsafe { (api.FPDFAnnot_GetAttachmentPoints)(a.h, qi, &mut quad) } != 0 {
                        let xs = [quad.x1, quad.x2, quad.x3, quad.x4].map(|v| v as f64);
                        let ys = [quad.y1, quad.y2, quad.y3, quad.y4].map(|v| v as f64);
                        let fold = |v: &[f64; 4], f: fn(f64, f64) -> f64, init: f64| {
                            v.iter().copied().fold(init, f)
                        };
                        quads.push(page.boxed(
                            fold(&xs, f64::min, f64::MAX),
                            fold(&ys, f64::min, f64::MAX),
                            fold(&xs, f64::max, f64::MIN),
                            fold(&ys, f64::max, f64::MIN),
                        ));
                    }
                }
                entry["quad_boxes"] = Value::Array(quads.into_iter().map(|b| json!(b)).collect());
            }
            if kind == 2 {
                let link = unsafe { (api.FPDFAnnot_GetLink)(a.h) };
                if !link.is_null() {
                    let action = unsafe { (api.FPDFLink_GetAction)(link) };
                    let mut dest = unsafe { (api.FPDFLink_GetDest)(ctx.doc, link) };
                    if dest.is_null()
                        && !action.is_null()
                        && unsafe { (api.FPDFAction_GetType)(action) } == 1
                    {
                        dest = unsafe { (api.FPDFAction_GetDest)(ctx.doc, action) };
                    }
                    entry["action"] = action_json(ctx, action);
                    entry["destination"] = dest_json(ctx, dest);
                }
            }
            items.push(entry);
        }
        pages.push(json!({"page": n, "annotations": items}));
    }
    Ok(Output::json(json!({"pages": pages})))
}

struct FormPage<'c> {
    ctx: &'c Ctx,
    page: H,
    form: H,
}
impl Drop for FormPage<'_> {
    fn drop(&mut self) {
        unsafe { (self.ctx.api.FORM_OnBeforeClosePage)(self.page, self.form) };
    }
}

pub fn forms(ctx: &Ctx, options: Value) -> Result<Output, Fail> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct O {
        pages: Option<PageSel>,
    }
    let o: O = opts(options)?;
    let api = &ctx.api;
    let form_type = unsafe { (api.FPDF_GetFormType)(ctx.doc) };
    let name = match form_type {
        1 => "acroform",
        2 => "xfa_full",
        3 => "xfa_foreground",
        _ => "none",
    };
    let selected = ctx.select(&o.pages)?;
    if form_type == 0 {
        return Ok(Output::json(json!({"form_type": name, "fields": []})));
    }
    let form = ctx.form()?;
    let mut budget = ctx.limits.max_nodes;
    let mut fields = Vec::new();
    for n in selected {
        let page = ctx.load_page(n)?;
        // The environment tracks every page it has seen; it must be told when one closes.
        unsafe { (api.FORM_OnAfterLoadPage)(page.h, form) };
        let _closing = FormPage {
            ctx,
            page: page.h,
            form,
        };
        let count = unsafe { (api.FPDFPage_GetAnnotCount)(page.h) }.max(0);
        for i in 0..count {
            let Some(a) = Annot::open(&page, i) else {
                continue;
            };
            if a.subtype() != 20 {
                continue;
            }
            if budget == 0 {
                return Err(Fail::limit("the document has too many form fields to list"));
            }
            budget -= 1;
            let kind = unsafe { (api.FPDFAnnot_GetFormFieldType)(form, a.h) };
            let kind_name = match kind {
                1 => "push_button",
                2 => "checkbox",
                3 => "radio_button",
                4 => "combo_box",
                5 => "list_box",
                6 => "text",
                7 => "signature",
                _ => "unknown",
            };
            let flags = unsafe { (api.FPDFAnnot_GetFormFieldFlags)(form, a.h) } as u32;
            let get = |f: unsafe extern "C" fn(
                H,
                H,
                *mut std::ffi::c_void,
                std::ffi::c_ulong,
            ) -> std::ffi::c_ulong| {
                wide_string(STRING_MAX, |b, l| unsafe { f(form, a.h, b, l) })
            };
            let mut field = json!({
                "page": n,
                "name": get(api.FPDFAnnot_GetFormFieldName),
                "label": get(api.FPDFAnnot_GetFormFieldAlternateName),
                "type": kind_name,
                "value": if kind == 7 || kind == 1 { None } else { get(api.FPDFAnnot_GetFormFieldValue) },
                "read_only": flags & 1 != 0,
                "required": flags & 2 != 0,
                "no_export": flags & 4 != 0,
                "box": a.rect(),
            });
            if kind == 2 || kind == 3 {
                field["checked"] = json!(unsafe { (api.FPDFAnnot_IsChecked)(form, a.h) } != 0);
                field["export_value"] = json!(get(api.FPDFAnnot_GetFormFieldExportValue));
            }
            if kind == 6 {
                field["multiline"] = json!(flags & (1 << 12) != 0);
                field["password"] = json!(flags & (1 << 13) != 0);
            }
            if kind == 4 || kind == 5 {
                let oc = unsafe { (api.FPDFAnnot_GetOptionCount)(form, a.h) }.clamp(0, 1024);
                let mut options = Vec::new();
                for oi in 0..oc {
                    let label = wide_string(STRING_MAX, |b, l| unsafe {
                        (api.FPDFAnnot_GetOptionLabel)(form, a.h, oi, b, l)
                    });
                    options.push(json!({"label": label, "selected": unsafe { (api.FPDFAnnot_IsOptionSelected)(form, a.h, oi) } != 0}));
                }
                field["options"] = Value::Array(options);
                field["multi_select"] = json!(flags & (1 << 21) != 0);
            }
            fields.push(field);
        }
    }
    let _ = c_float::default();
    Ok(Output::json(json!({
        "form_type": name,
        "note": if form_type > 1 { "XFA forms are not evaluated; fields come from the AcroForm representation" } else { "" },
        "fields": fields,
    })))
}
