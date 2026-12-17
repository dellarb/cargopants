//! Document-level reads: info, page geometry, outline, attachments and signatures.

use super::*;
use sha2::{Digest, Sha256};
use std::ffi::{c_char, c_float, c_ulong, c_void};

const STRING_MAX: usize = 1 << 20;

pub fn meta_text(ctx: &Ctx, tag: &str) -> Option<String> {
    let tag = to_cstring(tag);
    wide_string(STRING_MAX, |b, l| unsafe {
        (ctx.api.FPDF_GetMetaText)(ctx.doc, tag.as_ptr(), b, l)
    })
}

pub fn info(ctx: &Ctx, options: Value) -> Result<Output, Fail> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct O {}
    let _: O = opts(options)?;
    let api = &ctx.api;
    let mut meta = serde_json::Map::new();
    for (tag, key) in [
        ("Title", "title"),
        ("Author", "author"),
        ("Subject", "subject"),
        ("Keywords", "keywords"),
        ("Creator", "creator"),
        ("Producer", "producer"),
        ("Trapped", "trapped"),
    ] {
        meta.insert(
            key.into(),
            meta_text(ctx, tag).map(Value::from).unwrap_or(Value::Null),
        );
    }
    for (tag, key) in [
        ("CreationDate", "creation_date"),
        ("ModDate", "modification_date"),
    ] {
        let raw = meta_text(ctx, tag);
        meta.insert(
            key.into(),
            raw.as_deref()
                .and_then(pdf_date)
                .map(Value::from)
                .unwrap_or(Value::Null),
        );
        meta.insert(
            format!("{key}_raw"),
            raw.map(Value::from).unwrap_or(Value::Null),
        );
    }
    let mut version = 0;
    let have_version = unsafe { (api.FPDF_GetFileVersion)(ctx.doc, &mut version) } != 0;
    let revision = unsafe { (api.FPDF_GetSecurityHandlerRevision)(ctx.doc) };
    let encrypted = revision != -1;
    let perm = unsafe { (api.FPDF_GetDocPermissions)(ctx.doc) } as u32;
    let allow = |bit: u32| !encrypted || perm & (1 << bit) != 0;
    let form_type = match unsafe { (api.FPDF_GetFormType)(ctx.doc) } {
        1 => "acroform",
        2 => "xfa_full",
        3 => "xfa_foreground",
        _ => "none",
    };
    let has_outline = !unsafe { (api.FPDFBookmark_GetFirstChild)(ctx.doc, null_mut()) }.is_null();
    Ok(Output::json(json!({
        "page_count": ctx.count,
        "pdf_version": have_version.then(|| format!("{}.{}", version / 10, version % 10)),
        "encrypted": encrypted,
        "tagged": unsafe { (api.FPDFCatalog_IsTagged)(ctx.doc) } != 0,
        "form_type": form_type,
        "has_outline": has_outline,
        "attachment_count": unsafe { (api.FPDFDoc_GetAttachmentCount)(ctx.doc) }.max(0),
        "signature_count": unsafe { (api.FPDF_GetSignatureCount)(ctx.doc) }.max(0),
        "permissions": {
            "print": allow(2),
            "modify": allow(3),
            "copy": allow(4),
            "annotate": allow(5),
            "fill_forms": allow(8),
            "extract_for_accessibility": allow(9),
            "assemble": allow(10),
            "print_high_quality": allow(11),
        },
        "metadata": meta,
    })))
}

fn bbox(
    f: unsafe extern "C" fn(H, *mut c_float, *mut c_float, *mut c_float, *mut c_float) -> i32,
    page: H,
) -> Value {
    let (mut l, mut b, mut r, mut t) = (0.0, 0.0, 0.0, 0.0);
    if unsafe { f(page, &mut l, &mut b, &mut r, &mut t) } == 0 {
        return Value::Null;
    }
    json!([r2(l as f64), r2(b as f64), r2(r as f64), r2(t as f64)])
}

pub fn pages(ctx: &Ctx, options: Value) -> Result<Output, Fail> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct O {
        pages: Option<PageSel>,
    }
    let o: O = opts(options)?;
    let api = &ctx.api;
    let mut out = Vec::new();
    for n in ctx.select(&o.pages)? {
        let p = ctx.load_page(n)?;
        let label = wide_string(STRING_MAX, |b, l| unsafe {
            (api.FPDF_GetPageLabel)(ctx.doc, n as i32 - 1, b, l)
        });
        out.push(json!({
            "page": n,
            "label": label,
            "width": r2(p.w),
            "height": r2(p.hgt),
            "orientation": if p.w > p.hgt { "landscape" } else if p.w < p.hgt { "portrait" } else { "square" },
            "rotation": (unsafe { (api.FPDFPage_GetRotation)(p.h) }.rem_euclid(4)) * 90,
            "boxes": {
                "media": bbox(api.FPDFPage_GetMediaBox, p.h),
                "crop": bbox(api.FPDFPage_GetCropBox, p.h),
                "bleed": bbox(api.FPDFPage_GetBleedBox, p.h),
                "trim": bbox(api.FPDFPage_GetTrimBox, p.h),
                "art": bbox(api.FPDFPage_GetArtBox, p.h),
            },
            "has_transparency": unsafe { (api.FPDFPage_HasTransparency)(p.h) } != 0,
            "annotation_count": unsafe { (api.FPDFPage_GetAnnotCount)(p.h) }.max(0),
            "object_count": unsafe { (api.FPDFPage_CountObjects)(p.h) }.max(0),
        }));
    }
    Ok(Output::json(json!({
        "box_note": "boxes are [x0, y0, x1, y1] in default PDF user space before rotation; width and height are the upright page in points",
        "pages": out
    })))
}

/// The action a link or bookmark carries, described and never followed.
pub fn action_json(ctx: &Ctx, action: H) -> Value {
    let api = &ctx.api;
    if action.is_null() {
        return Value::Null;
    }
    let kind = unsafe { (api.FPDFAction_GetType)(action) };
    let mut v = serde_json::Map::new();
    v.insert(
        "type".into(),
        match kind {
            1 => "goto",
            2 => "remote_goto",
            3 => "uri",
            4 => "launch",
            5 => "embedded_goto",
            _ => "unsupported",
        }
        .into(),
    );
    if kind == 3 {
        v.insert(
            "uri".into(),
            narrow_string(8192, |b, l| unsafe {
                (api.FPDFAction_GetURIPath)(ctx.doc, action, b, l)
            })
            .map(Value::from)
            .unwrap_or(Value::Null),
        );
    }
    if matches!(kind, 2 | 4 | 5) {
        v.insert(
            "file".into(),
            narrow_string(8192, |b, l| unsafe {
                (api.FPDFAction_GetFilePath)(action, b, l)
            })
            .map(Value::from)
            .unwrap_or(Value::Null),
        );
    }
    Value::Object(v)
}

/// The destination of a (possibly absent) dest, as a 1-based page and raw PDF-space view.
pub fn dest_json(ctx: &Ctx, dest: H) -> Value {
    let api = &ctx.api;
    if dest.is_null() {
        return Value::Null;
    }
    let idx = unsafe { (api.FPDFDest_GetDestPageIndex)(ctx.doc, dest) };
    let (mut hx, mut hy, mut hz) = (0, 0, 0);
    let (mut x, mut y, mut z) = (0.0f32, 0.0f32, 0.0f32);
    let have = unsafe {
        (api.FPDFDest_GetLocationInPage)(dest, &mut hx, &mut hy, &mut hz, &mut x, &mut y, &mut z)
    } != 0;
    json!({
        "page": (idx >= 0).then_some(idx + 1),
        "pdf_x": (have && hx != 0).then(|| r2(x as f64)),
        "pdf_y": (have && hy != 0).then(|| r2(y as f64)),
        "zoom": (have && hz != 0).then(|| r2(z as f64)),
    })
}

pub fn outline(ctx: &Ctx, options: Value) -> Result<Output, Fail> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct O {
        max_depth: Option<usize>,
    }
    let o: O = opts(options)?;
    let max_depth = o.max_depth.unwrap_or(16).clamp(1, 32);
    let mut budget = ctx.limits.max_nodes;
    let mut truncated = false;
    let items = walk(ctx, null_mut(), 1, max_depth, &mut budget, &mut truncated);
    Ok(Output::json(
        json!({"items": items, "truncated": truncated}),
    ))
}

fn walk(
    ctx: &Ctx,
    parent: H,
    depth: usize,
    max_depth: usize,
    budget: &mut usize,
    truncated: &mut bool,
) -> Vec<Value> {
    let api = &ctx.api;
    let mut out = Vec::new();
    let mut cur = unsafe { (api.FPDFBookmark_GetFirstChild)(ctx.doc, parent) };
    while !cur.is_null() {
        if *budget == 0 {
            *truncated = true;
            break;
        }
        *budget -= 1;
        let title = wide_string(STRING_MAX, |b, l| unsafe {
            (api.FPDFBookmark_GetTitle)(cur, b, l)
        })
        .unwrap_or_default();
        let action = unsafe { (api.FPDFBookmark_GetAction)(cur) };
        let mut dest = unsafe { (api.FPDFBookmark_GetDest)(ctx.doc, cur) };
        if dest.is_null() && !action.is_null() && unsafe { (api.FPDFAction_GetType)(action) } == 1 {
            dest = unsafe { (api.FPDFAction_GetDest)(ctx.doc, action) };
        }
        let children = if depth < max_depth {
            walk(ctx, cur, depth + 1, max_depth, budget, truncated)
        } else {
            if !unsafe { (api.FPDFBookmark_GetFirstChild)(ctx.doc, cur) }.is_null() {
                *truncated = true;
            }
            Vec::new()
        };
        out.push(json!({"title": title, "destination": dest_json(ctx, dest), "action": action_json(ctx, action), "children": children}));
        cur = unsafe { (api.FPDFBookmark_GetNextSibling)(ctx.doc, cur) };
    }
    out
}

struct Attachment<'c> {
    ctx: &'c Ctx,
    h: H,
}
impl<'c> Attachment<'c> {
    fn get(ctx: &'c Ctx, index: u32) -> Result<Attachment<'c>, Fail> {
        let count = unsafe { (ctx.api.FPDFDoc_GetAttachmentCount)(ctx.doc) }.max(0);
        if index >= count as u32 {
            return Err(Fail::new(
                "not_found",
                format!("the document has {count} attachments; there is no attachment {index}"),
            ));
        }
        let h = unsafe { (ctx.api.FPDFDoc_GetAttachment)(ctx.doc, index as i32) };
        if h.is_null() {
            return Err(Fail::new(
                "not_found",
                format!("attachment {index} could not be read"),
            ));
        }
        Ok(Attachment { ctx, h })
    }
    fn name(&self) -> String {
        wide_string(STRING_MAX, |b, l| unsafe {
            (self.ctx.api.FPDFAttachment_GetName)(self.h, b, l)
        })
        .unwrap_or_default()
    }
    fn string(&self, key: &str) -> Option<String> {
        let k = to_cstring(key);
        if unsafe { (self.ctx.api.FPDFAttachment_HasKey)(self.h, k.as_ptr()) } == 0 {
            return None;
        }
        wide_string(STRING_MAX, |b, l| unsafe {
            (self.ctx.api.FPDFAttachment_GetStringValue)(self.h, k.as_ptr(), b, l)
        })
    }
    /// Decoded size. PDFium decodes the whole stream to answer, so a stream that expands
    /// without bound is stopped by the process memory limit (the call then fails closed).
    fn size(&self) -> Option<u64> {
        let mut len: c_ulong = 0;
        (unsafe { (self.ctx.api.FPDFAttachment_GetFile)(self.h, null_mut(), 0, &mut len) } != 0)
            .then_some(len as u64)
    }
    fn bytes(&self, max: usize) -> Result<Vec<u8>, Fail> {
        let mut len: c_ulong = 0;
        let ok = unsafe { (self.ctx.api.FPDFAttachment_GetFile)(self.h, null_mut(), 0, &mut len) };
        if ok == 0 {
            return Err(Fail::new(
                "malformed_document",
                "the attachment could not be decoded",
            ));
        }
        if len as usize > max {
            return Err(Fail::limit(
                "the attachment is larger than the output limit",
            ));
        }
        let mut buf = vec![0u8; len as usize];
        let mut got: c_ulong = 0;
        let ok = unsafe {
            (self.ctx.api.FPDFAttachment_GetFile)(
                self.h,
                buf.as_mut_ptr().cast::<c_void>(),
                len,
                &mut got,
            )
        };
        if ok == 0 || got as usize > buf.len() {
            return Err(Fail::new(
                "malformed_document",
                "the attachment could not be decoded",
            ));
        }
        buf.truncate(got as usize);
        Ok(buf)
    }
}

pub fn attachments_list(ctx: &Ctx, options: Value) -> Result<Output, Fail> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct O {}
    let _: O = opts(options)?;
    let count = unsafe { (ctx.api.FPDFDoc_GetAttachmentCount)(ctx.doc) }.max(0) as u32;
    if count as usize > ctx.limits.max_nodes {
        return Err(Fail::limit("the document has too many attachments to list"));
    }
    let mut out = Vec::new();
    for i in 0..count {
        let a = Attachment::get(ctx, i)?;
        let size = a.size();
        let created = a.string("CreationDate");
        let modified = a.string("ModDate");
        out.push(json!({
            "index": i,
            "name": a.name(),
            "size": size,
            "checksum": a.string("CheckSum"),
            "created": created.as_deref().and_then(pdf_date),
            "modified": modified.as_deref().and_then(pdf_date),
            "extractable": size.is_some_and(|s| s as usize <= ctx.limits.max_output_bytes),
        }));
    }
    Ok(Output::json(json!({"attachments": out})))
}

pub fn attachments_extract(ctx: &Ctx, options: Value) -> Result<Output, Fail> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct O {
        index: u32,
    }
    let o: O = opts(options)?;
    let a = Attachment::get(ctx, o.index)?;
    let body = a.bytes(ctx.limits.max_output_bytes)?;
    Ok(Output {
        content_type: "application/octet-stream",
        meta: json!({"index": o.index, "name": a.name(), "size": body.len(), "inert": true}),
        body,
    })
}

pub fn signatures(ctx: &Ctx, options: Value) -> Result<Output, Fail> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct O {}
    let _: O = opts(options)?;
    let api = &ctx.api;
    let count = unsafe { (api.FPDF_GetSignatureCount)(ctx.doc) }.max(0);
    if count as usize > ctx.limits.max_nodes {
        return Err(Fail::limit("the document has too many signatures to list"));
    }
    let mut out = Vec::new();
    for i in 0..count {
        let s = unsafe { (api.FPDF_GetSignatureObject)(ctx.doc, i) };
        if s.is_null() {
            continue;
        }
        let sub = narrow_string(256, |b, l| unsafe {
            (api.FPDFSignatureObj_GetSubFilter)(s, b.cast::<c_char>(), l)
        });
        let reason = wide_string(STRING_MAX, |b, l| unsafe {
            (api.FPDFSignatureObj_GetReason)(s, b, l)
        });
        let time = narrow_string(256, |b, l| unsafe {
            (api.FPDFSignatureObj_GetTime)(s, b.cast::<c_char>(), l)
        });
        let n = unsafe { (api.FPDFSignatureObj_GetByteRange)(s, null_mut(), 0) } as usize;
        let mut range = vec![0i32; n.min(64)];
        if !range.is_empty() {
            unsafe {
                (api.FPDFSignatureObj_GetByteRange)(s, range.as_mut_ptr(), range.len() as c_ulong)
            };
        }
        let clen = unsafe { (api.FPDFSignatureObj_GetContents)(s, null_mut(), 0) } as usize;
        let digest = (clen > 0 && clen <= (1 << 20)).then(|| {
            let mut buf = vec![0u8; clen];
            let got = unsafe {
                (api.FPDFSignatureObj_GetContents)(s, buf.as_mut_ptr().cast(), clen as c_ulong)
            } as usize;
            Sha256::digest(&buf[..got.min(clen)])
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        });
        let mdp = unsafe { (api.FPDFSignatureObj_GetDocMDPPermission)(s) };
        out.push(json!({
            "index": i,
            "sub_filter": sub,
            "reason": reason,
            "signing_time": time.as_deref().and_then(pdf_date).or(time),
            "byte_range": range,
            "contents_length": clen,
            "contents_sha256": digest,
            "docmdp_permission": (mdp != 0).then_some(mdp),
        }));
    }
    Ok(Output::json(
        json!({"verification": "not_performed", "signatures": out}),
    ))
}
