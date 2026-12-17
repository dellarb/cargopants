//! Text: extraction by page, range or region (optionally with word or character boxes), search.

use super::*;

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Coordinates {
    None,
    Words,
    Chars,
}

pub fn extract(ctx: &Ctx, options: Value) -> Result<Output, Fail> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct O {
        pages: Option<PageSel>,
        region: Option<Region>,
        coordinates: Option<Coordinates>,
    }
    let o: O = opts(options)?;
    let coordinates = o.coordinates.unwrap_or(Coordinates::None);
    let selected = ctx.select(&o.pages)?;
    if o.region.is_some() && selected.len() != 1 {
        return Err(Fail::options(
            "a region needs exactly one page: set `pages` to a single page number",
        ));
    }
    let api = &ctx.api;
    let mut pages = Vec::new();
    let mut total = 0usize;
    let mut coord_chars = 0usize;
    for n in selected {
        let page = ctx.load_page(n)?;
        let tp = TextPage::load(&page)?;
        let count = tp.count();
        limit_text(ctx, count, "page text")?;
        let region = o.region.map(|r| r.on(&page)).transpose()?;
        let text = match region {
            None => tp.range(0, count),
            Some(r) => {
                // The region is in upright space; PDFium wants page space: take the bounding box.
                let a = page.down(r.left, r.top);
                let b = page.down(r.right, r.bottom);
                let (l, rr) = (a.0.min(b.0), a.0.max(b.0));
                let (bo, t) = (a.1.min(b.1), a.1.max(b.1));
                let need =
                    unsafe { (api.FPDFText_GetBoundedText)(tp.h, l, t, rr, bo, null_mut(), 0) };
                if need <= 0 {
                    String::new()
                } else {
                    limit_text(ctx, need, "region text")?;
                    let mut buf = vec![0u16; need as usize + 1];
                    let got = unsafe {
                        (api.FPDFText_GetBoundedText)(
                            tp.h,
                            l,
                            t,
                            rr,
                            bo,
                            buf.as_mut_ptr(),
                            need + 1,
                        )
                    };
                    String::from_utf16_lossy(&buf[..(got.max(0) as usize).min(buf.len())])
                        .trim_end_matches('\0')
                        .to_string()
                }
            }
        };
        total += text.len();
        if total > ctx.limits.max_output_bytes {
            return Err(Fail::limit(
                "the extracted text is larger than the output limit",
            ));
        }
        let mut entry = json!({"page": n, "width": r2(page.w), "height": r2(page.hgt), "char_count": count, "text": text});
        if coordinates != Coordinates::None {
            let (items, used) = boxes(
                ctx,
                &tp,
                count,
                region,
                coordinates,
                ctx.limits.max_coordinate_chars - coord_chars,
            )?;
            coord_chars += used;
            entry[if coordinates == Coordinates::Words {
                "words"
            } else {
                "chars"
            }] = Value::Array(items);
        }
        pages.push(entry);
    }
    Ok(Output::json(json!({"pages": pages})))
}

fn boxes(
    ctx: &Ctx,
    tp: &TextPage<'_, '_>,
    count: i32,
    region: Option<Region>,
    mode: Coordinates,
    budget: usize,
) -> Result<(Vec<Value>, usize), Fail> {
    let api = &ctx.api;
    let mut out = Vec::new();
    let mut used = 0usize;
    // The word being built: text, union box, first and last character index.
    let mut word: Option<(String, [f64; 4], i32, i32)> = None;
    let flush = |word: &mut Option<(String, [f64; 4], i32, i32)>, out: &mut Vec<Value>| {
        if let Some((text, b, first, last)) = word.take() {
            out.push(json!({"text": text, "box": [r2(b[0]), r2(b[1]), r2(b[2]), r2(b[3])], "first": first, "last": last}));
        }
    };
    for i in 0..count {
        let (mut l, mut r, mut b, mut t) = (0.0, 0.0, 0.0, 0.0);
        let u = unsafe { (api.FPDFText_GetUnicode)(tp.h, i) };
        let ch = char::from_u32(u).unwrap_or('\u{fffd}');
        let have =
            unsafe { (api.FPDFText_GetCharBox)(tp.h, i, &mut l, &mut r, &mut b, &mut t) } != 0;
        let upright = have.then(|| tp.page.boxed(l, b, r, t));
        if let (Some(reg), Some(bx)) = (region, upright) {
            if !reg.contains((bx[0] + bx[2]) / 2.0, (bx[1] + bx[3]) / 2.0) {
                flush(&mut word, &mut out);
                continue;
            }
        }
        let blank = ch.is_whitespace() || u == 0 || ch.is_control();
        match mode {
            Coordinates::Chars => {
                if ch.is_control() && !ch.is_whitespace() {
                    continue;
                }
                used += 1;
                if used > budget {
                    return Err(Fail::limit("too many characters for coordinates in one call; select fewer pages or a region"));
                }
                out.push(json!({"index": i, "char": ch.to_string(), "box": upright, "font_size": r2(unsafe { (api.FPDFText_GetFontSize)(tp.h, i) })}));
            }
            Coordinates::Words => {
                if blank {
                    flush(&mut word, &mut out);
                    continue;
                }
                used += 1;
                if used > budget {
                    return Err(Fail::limit("too many characters for coordinates in one call; select fewer pages or a region"));
                }
                match (&mut word, upright) {
                    (Some((text, bx, _, last)), Some(c)) => {
                        text.push(ch);
                        bx[0] = bx[0].min(c[0]);
                        bx[1] = bx[1].min(c[1]);
                        bx[2] = bx[2].max(c[2]);
                        bx[3] = bx[3].max(c[3]);
                        *last = i;
                    }
                    (None, Some(c)) => word = Some((ch.to_string(), c, i, i)),
                    (_, None) => {}
                }
            }
            Coordinates::None => {}
        }
        if out.len() * 64 > ctx.limits.max_output_bytes {
            return Err(Fail::limit(
                "the coordinates are larger than the output limit",
            ));
        }
    }
    flush(&mut word, &mut out);
    Ok((out, used))
}

pub fn search(ctx: &Ctx, options: Value) -> Result<Output, Fail> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct O {
        query: String,
        pages: Option<PageSel>,
        case_sensitive: Option<bool>,
        whole_word: Option<bool>,
        max_results: Option<usize>,
    }
    let o: O = opts(options)?;
    let chars = o.query.chars().count();
    if chars == 0 || chars > 256 {
        return Err(Fail::options("query must be 1 to 256 characters"));
    }
    let max_results = o.max_results.unwrap_or(100).clamp(1, 1000);
    let mut flags: std::ffi::c_ulong = 0;
    if o.case_sensitive.unwrap_or(false) {
        flags |= 1;
    }
    if o.whole_word.unwrap_or(false) {
        flags |= 2;
    }
    let mut wide: Vec<u16> = o.query.encode_utf16().collect();
    wide.push(0);
    let api = &ctx.api;
    let mut matches = Vec::new();
    let mut truncated = false;
    'pages: for n in ctx.select(&o.pages)? {
        let page = ctx.load_page(n)?;
        let tp = TextPage::load(&page)?;
        let search = unsafe { (api.FPDFText_FindStart)(tp.h, wide.as_ptr(), flags, 0) };
        if search.is_null() {
            continue;
        }
        while unsafe { (api.FPDFText_FindNext)(search) } != 0 {
            if matches.len() >= max_results {
                truncated = true;
                break;
            }
            let start = unsafe { (api.FPDFText_GetSchResultIndex)(search) };
            let len = unsafe { (api.FPDFText_GetSchCount)(search) };
            let rects = unsafe { (api.FPDFText_CountRects)(tp.h, start, len) }.clamp(0, 64);
            let mut boxes = Vec::new();
            for r in 0..rects {
                let (mut l, mut t, mut rr, mut b) = (0.0, 0.0, 0.0, 0.0);
                if unsafe { (api.FPDFText_GetRect)(tp.h, r, &mut l, &mut t, &mut rr, &mut b) } != 0
                {
                    boxes.push(page.boxed(l, b, rr, t));
                }
            }
            matches.push(json!({"page": n, "index": start, "length": len, "text": tp.range(start, len.min(1024)), "boxes": boxes}));
        }
        unsafe { (api.FPDFText_FindClose)(search) };
        if truncated {
            break 'pages;
        }
    }
    Ok(Output::json(
        json!({"matches": matches, "truncated": truncated}),
    ))
}
