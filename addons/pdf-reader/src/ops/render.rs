//! Pixels: page and region PNGs, thumbnails and embedded images. All sizes are checked
//! against the pixel and dimension limits before any bitmap is allocated.

use super::*;
use std::ffi::{c_int, c_ulong, c_void};

pub struct Bitmap<'c> {
    ctx: &'c Ctx,
    pub h: H,
}
impl<'c> Bitmap<'c> {
    fn create(ctx: &'c Ctx, w: u32, h: u32, alpha: bool) -> Result<Bitmap<'c>, Fail> {
        let handle = unsafe { (ctx.api.FPDFBitmap_Create)(w as c_int, h as c_int, alpha as c_int) };
        if handle.is_null() {
            return Err(Fail::limit("the image is too large to render"));
        }
        Ok(Bitmap { ctx, h: handle })
    }
    fn png(&self) -> Result<(Vec<u8>, u32, u32), Fail> {
        let api = &self.ctx.api;
        let (w, h) = unsafe {
            (
                (api.FPDFBitmap_GetWidth)(self.h),
                (api.FPDFBitmap_GetHeight)(self.h),
            )
        };
        let stride = unsafe { (api.FPDFBitmap_GetStride)(self.h) };
        let format = unsafe { (api.FPDFBitmap_GetFormat)(self.h) };
        let buf = unsafe { (api.FPDFBitmap_GetBuffer)(self.h) } as *const u8;
        if w <= 0 || h <= 0 || stride <= 0 || buf.is_null() {
            return Err(Fail::new("malformed_document", "the image has no pixels"));
        }
        let (w, h, stride) = (w as usize, h as usize, stride as usize);
        let px = unsafe { std::slice::from_raw_parts(buf, stride * h) };
        let (color, bytes_per) = match format {
            1 => (png::ColorType::Grayscale, 1),
            2 => (png::ColorType::Rgb, 3),
            3 => (png::ColorType::Rgb, 4),
            4 | 5 => (png::ColorType::Rgba, 4),
            _ => {
                return Err(Fail::new(
                    "malformed_document",
                    "the image has an unsupported pixel format",
                ))
            }
        };
        if stride < w * bytes_per {
            return Err(Fail::new(
                "malformed_document",
                "the image has an invalid row size",
            ));
        }
        let mut raw = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            let row = &px[y * stride..y * stride + w * bytes_per];
            match format {
                1 => raw.extend_from_slice(row),
                2 => row
                    .chunks_exact(3)
                    .for_each(|p| raw.extend_from_slice(&[p[2], p[1], p[0]])),
                3 => row
                    .chunks_exact(4)
                    .for_each(|p| raw.extend_from_slice(&[p[2], p[1], p[0]])),
                4 => row
                    .chunks_exact(4)
                    .for_each(|p| raw.extend_from_slice(&[p[2], p[1], p[0], p[3]])),
                _ => row.chunks_exact(4).for_each(|p| {
                    let a = p[3] as u32;
                    let un = |c: u8| {
                        if a == 0 {
                            0
                        } else {
                            ((c as u32 * 255 + a / 2) / a).min(255) as u8
                        }
                    };
                    raw.extend_from_slice(&[un(p[2]), un(p[1]), un(p[0]), p[3]]);
                }),
            }
        }
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, w as u32, h as u32);
            enc.set_color(color);
            enc.set_depth(png::BitDepth::Eight);
            let mut writer = enc
                .write_header()
                .map_err(|_| Fail::new("internal", "PNG encoding failed"))?;
            writer
                .write_image_data(&raw)
                .map_err(|_| Fail::new("internal", "PNG encoding failed"))?;
        }
        Ok((out, w as u32, h as u32))
    }
}
impl Drop for Bitmap<'_> {
    fn drop(&mut self) {
        unsafe { (self.ctx.api.FPDFBitmap_Destroy)(self.h) };
    }
}

fn check_size(ctx: &Ctx, w: f64, h: f64) -> Result<(u32, u32), Fail> {
    let (w, h) = ((w.ceil()).max(1.0), (h.ceil()).max(1.0));
    let max_dim = ctx.limits.max_dimension as f64;
    if w > max_dim || h > max_dim {
        return Err(Fail::limit(format!(
            "the image would be {w} x {h} pixels; each side may be at most {} pixels",
            ctx.limits.max_dimension
        )));
    }
    if w * h > ctx.limits.max_pixels as f64 {
        return Err(Fail::limit(format!(
            "the image would be {} pixels; at most {} are allowed",
            w * h,
            ctx.limits.max_pixels
        )));
    }
    Ok((w as u32, h as u32))
}

#[allow(clippy::too_many_arguments)]
fn draw(
    ctx: &Ctx,
    page: &Page<'_>,
    region: Region,
    scale: f64,
    annotations: bool,
    grayscale: bool,
    transparent: bool,
) -> Result<(Vec<u8>, u32, u32), Fail> {
    let (w, h) = check_size(
        ctx,
        (region.right - region.left) * scale,
        (region.bottom - region.top) * scale,
    )?;
    let bmp = Bitmap::create(ctx, w, h, transparent)?;
    let fill = if transparent {
        0x00FF_FFFFu64
    } else {
        0xFFFF_FFFFu64
    };
    unsafe { (ctx.api.FPDFBitmap_FillRect)(bmp.h, 0, 0, w as c_int, h as c_int, fill as c_ulong) };
    let mut flags = 0;
    if annotations {
        flags |= 0x01;
    }
    if grayscale {
        flags |= 0x08;
    }
    // The page is drawn at `scale` with the region's top-left at the bitmap origin.
    let full_w = (page.w * scale).round();
    let full_h = (page.hgt * scale).round();
    if full_w > i32::MAX as f64 / 2.0 || full_h > i32::MAX as f64 / 2.0 {
        return Err(Fail::limit(
            "the page would be too large to render at this scale",
        ));
    }
    unsafe {
        (ctx.api.FPDF_RenderPageBitmap)(
            bmp.h,
            page.h,
            (-region.left * scale).round() as c_int,
            (-region.top * scale).round() as c_int,
            full_w as c_int,
            full_h as c_int,
            0,
            flags,
        )
    };
    bmp.png()
}

pub fn page(ctx: &Ctx, options: Value) -> Result<Output, Fail> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct O {
        page: u32,
        region: Option<Region>,
        dpi: Option<f64>,
        scale: Option<f64>,
        width: Option<u32>,
        height: Option<u32>,
        max_dimension: Option<u32>,
        background: Option<String>,
        annotations: Option<bool>,
        grayscale: Option<bool>,
    }
    let o: O = opts(options)?;
    let sizing = [
        o.dpi.is_some(),
        o.scale.is_some(),
        o.width.is_some(),
        o.height.is_some(),
        o.max_dimension.is_some(),
    ];
    if sizing.iter().filter(|s| **s).count() > 1 {
        return Err(Fail::options(
            "set at most one of dpi, scale, width, height and max_dimension",
        ));
    }
    let transparent = match o.background.as_deref() {
        None | Some("white") => false,
        Some("transparent") => true,
        Some(_) => {
            return Err(Fail::options(
                "background must be \"white\" or \"transparent\"",
            ))
        }
    };
    let page = ctx.single(o.page)?;
    let region = match o.region {
        Some(r) => r.on(&page)?,
        None => Region {
            left: 0.0,
            top: 0.0,
            right: page.w,
            bottom: page.hgt,
        },
    };
    let (rw, rh) = (region.right - region.left, region.bottom - region.top);
    let scale = if let Some(d) = o.dpi {
        if !(1.0..=1200.0).contains(&d) {
            return Err(Fail::options("dpi must be between 1 and 1200"));
        }
        d / 72.0
    } else if let Some(s) = o.scale {
        if !(0.01..=32.0).contains(&s) {
            return Err(Fail::options("scale must be between 0.01 and 32"));
        }
        s
    } else if let Some(w) = o.width {
        if w == 0 {
            return Err(Fail::options("width must be at least 1"));
        }
        w as f64 / rw
    } else if let Some(h) = o.height {
        if h == 0 {
            return Err(Fail::options("height must be at least 1"));
        }
        h as f64 / rh
    } else if let Some(m) = o.max_dimension {
        if m == 0 {
            return Err(Fail::options("max_dimension must be at least 1"));
        }
        m as f64 / rw.max(rh)
    } else {
        2.0
    };
    let (png, w, h) = draw(
        ctx,
        &page,
        region,
        scale,
        o.annotations.unwrap_or(true),
        o.grayscale.unwrap_or(false),
        transparent,
    )?;
    Ok(Output {
        content_type: "image/png",
        meta: json!({
            "page": o.page, "width": w, "height": h, "scale": r2(scale), "dpi": r2(scale * 72.0),
            "region": [r2(region.left), r2(region.top), r2(region.right), r2(region.bottom)],
        }),
        body: png,
    })
}

pub fn thumbnail(ctx: &Ctx, options: Value) -> Result<Output, Fail> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct O {
        page: u32,
        max_size: Option<u32>,
    }
    let o: O = opts(options)?;
    let max = o.max_size.unwrap_or(256);
    if !(16..=1024).contains(&max) {
        return Err(Fail::options("max_size must be between 16 and 1024"));
    }
    let page = ctx.single(o.page)?;
    let scale = max as f64 / page.w.max(page.hgt);
    let region = Region {
        left: 0.0,
        top: 0.0,
        right: page.w,
        bottom: page.hgt,
    };
    let (png, w, h) = draw(ctx, &page, region, scale, false, false, false)?;
    Ok(Output {
        content_type: "image/png",
        meta: json!({"page": o.page, "width": w, "height": h}),
        body: png,
    })
}

struct Found {
    obj: H,
    nested: bool,
}

/// Image objects of a page in drawing order, descending into form XObjects a few levels.
fn collect(ctx: &Ctx, page: &Page<'_>, budget: &mut usize) -> Result<Vec<Found>, Fail> {
    fn visit(
        ctx: &Ctx,
        obj: H,
        nested: bool,
        depth: usize,
        budget: &mut usize,
        out: &mut Vec<Found>,
    ) -> Result<(), Fail> {
        if *budget == 0 {
            return Err(Fail::limit("the page has too many objects to list images"));
        }
        *budget -= 1;
        match unsafe { (ctx.api.FPDFPageObj_GetType)(obj) } {
            3 => out.push(Found { obj, nested }),
            5 if depth < 4 => {
                let n = unsafe { (ctx.api.FPDFFormObj_CountObjects)(obj) }.max(0);
                for i in 0..n {
                    let child = unsafe { (ctx.api.FPDFFormObj_GetObject)(obj, i as c_ulong) };
                    if !child.is_null() {
                        visit(ctx, child, true, depth + 1, budget, out)?;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
    let mut out = Vec::new();
    let n = unsafe { (ctx.api.FPDFPage_CountObjects)(page.h) }.max(0);
    for i in 0..n {
        let obj = unsafe { (ctx.api.FPDFPage_GetObject)(page.h, i) };
        if !obj.is_null() {
            visit(ctx, obj, false, 0, budget, &mut out)?;
        }
    }
    Ok(out)
}

fn filters(ctx: &Ctx, obj: H) -> Vec<String> {
    let n = unsafe { (ctx.api.FPDFImageObj_GetImageFilterCount)(obj) }.clamp(0, 16);
    (0..n)
        .filter_map(|i| {
            narrow_string(64, |b, l| unsafe {
                (ctx.api.FPDFImageObj_GetImageFilter)(obj, i, b, l)
            })
        })
        .collect()
}

pub fn images_list(ctx: &Ctx, options: Value) -> Result<Output, Fail> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct O {
        pages: Option<PageSel>,
    }
    let o: O = opts(options)?;
    const SPACES: [&str; 12] = [
        "unknown",
        "device_gray",
        "device_rgb",
        "device_cmyk",
        "cal_gray",
        "cal_rgb",
        "lab",
        "icc_based",
        "separation",
        "device_n",
        "indexed",
        "pattern",
    ];
    let mut budget = ctx.limits.max_nodes;
    let mut images = Vec::new();
    for n in ctx.select(&o.pages)? {
        let page = ctx.load_page(n)?;
        for (index, f) in collect(ctx, &page, &mut budget)?.iter().enumerate() {
            let mut meta = ImageMeta::default();
            let have =
                unsafe { (ctx.api.FPDFImageObj_GetImageMetadata)(f.obj, page.h, &mut meta) } != 0;
            let (mut l, mut b, mut r, mut t) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
            let bounded = !f.nested
                && unsafe {
                    (ctx.api.FPDFPageObj_GetBounds)(f.obj, &mut l, &mut b, &mut r, &mut t)
                } != 0;
            images.push(json!({
                "page": n,
                "index": index,
                "width": have.then_some(meta.width),
                "height": have.then_some(meta.height),
                "bits_per_pixel": have.then_some(meta.bits_per_pixel),
                "color_space": have.then(|| SPACES.get(meta.colorspace.max(0) as usize).copied().unwrap_or("unknown")),
                "filters": filters(ctx, f.obj),
                "nested": f.nested,
                "box": bounded.then(|| page.boxed(l as f64, b as f64, r as f64, t as f64)),
            }));
        }
    }
    Ok(Output::json(json!({"images": images})))
}

pub fn images_extract(ctx: &Ctx, options: Value) -> Result<Output, Fail> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct O {
        page: u32,
        index: usize,
        format: Option<String>,
    }
    let o: O = opts(options)?;
    let original = match o.format.as_deref() {
        None | Some("png") => false,
        Some("original") => true,
        Some(_) => return Err(Fail::options("format must be \"png\" or \"original\"")),
    };
    let page = ctx.single(o.page)?;
    let mut budget = ctx.limits.max_nodes;
    let found = collect(ctx, &page, &mut budget)?;
    let Some(f) = found.get(o.index) else {
        return Err(Fail::new(
            "not_found",
            format!(
                "page {} has {} images; there is no image {}",
                o.page,
                found.len(),
                o.index
            ),
        ));
    };
    let mut meta = ImageMeta::default();
    if unsafe { (ctx.api.FPDFImageObj_GetImageMetadata)(f.obj, page.h, &mut meta) } == 0 {
        return Err(Fail::new(
            "malformed_document",
            "the image could not be read",
        ));
    }
    let pixels = meta.width as u64 * meta.height as u64;
    if meta.width > ctx.limits.max_dimension * 4
        || meta.height > ctx.limits.max_dimension * 4
        || pixels > ctx.limits.max_pixels
    {
        return Err(Fail::limit(format!(
            "the image is {} x {} pixels; at most {} pixels are allowed",
            meta.width, meta.height, ctx.limits.max_pixels
        )));
    }
    if original {
        let need = unsafe { (ctx.api.FPDFImageObj_GetImageDataRaw)(f.obj, null_mut(), 0) } as usize;
        if need == 0 {
            return Err(Fail::new(
                "malformed_document",
                "the image has no stored data",
            ));
        }
        if need > ctx.limits.max_output_bytes {
            return Err(Fail::limit(
                "the stored image is larger than the output limit",
            ));
        }
        let mut buf = vec![0u8; need];
        let got = unsafe {
            (ctx.api.FPDFImageObj_GetImageDataRaw)(
                f.obj,
                buf.as_mut_ptr().cast::<c_void>(),
                need as c_ulong,
            )
        } as usize;
        buf.truncate(got.min(need));
        let filters = filters(ctx, f.obj);
        let content_type = match filters.last().map(String::as_str) {
            Some("DCTDecode") => "image/jpeg",
            Some("JPXDecode") => "image/jp2",
            _ => "application/octet-stream",
        };
        return Ok(Output {
            content_type,
            meta: json!({"page": o.page, "index": o.index, "width": meta.width, "height": meta.height, "filters": filters, "encoding": "original"}),
            body: buf,
        });
    }
    let handle = unsafe { (ctx.api.FPDFImageObj_GetBitmap)(f.obj) };
    if handle.is_null() {
        return Err(Fail::new(
            "malformed_document",
            "the image could not be decoded",
        ));
    }
    let bmp = Bitmap { ctx, h: handle };
    let (png, w, h) = bmp.png()?;
    Ok(Output {
        content_type: "image/png",
        meta: json!({"page": o.page, "index": o.index, "width": w, "height": h, "encoding": "png"}),
        body: png,
    })
}
