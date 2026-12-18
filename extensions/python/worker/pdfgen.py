"""reportlab operations (D101): `capabilities` and `pdf.generate`.

`pdf.generate` turns one JSON object (`options.content`) into a PDF: flowing content (headings,
paragraphs, lists, tables, images, page breaks, spacers, horizontal rules), page templates with
headers/footers and page numbers, and explicitly positioned shapes, text boxes, images, lines
and simple charts on named pages. Nothing is read from disk or the network; images come from
`options.assets` or extra inputs; fonts are reportlab's built-in Type 1 faces and their
registered CID fonts for CJK (D101: no font files are bundled)."""

import io

from . import common
from .common import check_options, check_str, invalid, limit, opt_bool, opt_int, opt_list, opt_obj, warn

PDF = "application/pdf"
PT_PER = {"pt": 1.0, "in": 72.0, "mm": 72.0 / 25.4, "cm": 72.0 / 2.54}
PAGE_SIZES = {
    "A0": (841.0, 1189.0), "A1": (594.0, 841.0), "A2": (420.0, 594.0), "A3": (297.0, 420.0), "A4": (210.0, 297.0),
    "A5": (148.0, 210.0), "A6": (105.0, 148.0), "LETTER": (215.9, 279.4), "LEGAL": (215.9, 355.6),
    "TABLOID": (279.4, 431.8), "EXECUTIVE": (184.15, 266.7),
}
BASE14 = ("Helvetica", "Helvetica-Bold", "Helvetica-Oblique", "Helvetica-BoldOblique", "Times-Roman", "Times-Bold",
          "Times-Italic", "Times-BoldItalic", "Courier", "Courier-Bold", "Courier-Oblique", "Courier-BoldOblique",
          "Symbol", "ZapfDingbats")
CID_FONTS = {
    "STSong-Light": {"name": "STSong-Light", "covers": "Chinese (simplified); reportlab's built-in Adobe CID face"},
    "HeiseiMin-W3": {"name": "HeiseiMin-W3", "covers": "Japanese (mincho)"},
    "HeiseiKakuGo-W5": {"name": "HeiseiKakuGo-W5", "covers": "Japanese (gothic)"},
    "HYSMyeongJo-Medium": {"name": "HYSMyeongJo-Medium", "covers": "Korean"},
    "HYGothic-Medium": {"name": "HYGothic-Medium", "covers": "Korean"},
}
FONT_ALIASES = {"helvetica": "Helvetica", "helvetica-bold": "Helvetica-Bold", "helvetica-oblique": "Helvetica-Oblique",
                "helvetica-italic": "Helvetica-Oblique", "helvetica-bold-oblique": "Helvetica-BoldOblique",
                "helvetica-bold-italic": "Helvetica-BoldOblique", "times": "Times-Roman", "times-roman": "Times-Roman",
                "times-bold": "Times-Bold", "times-italic": "Times-Italic", "times-bold-italic": "Times-BoldItalic",
                "courier": "Courier", "courier-bold": "Courier-Bold", "courier-italic": "Courier-Oblique",
                "courier-bold-italic": "Courier-BoldOblique", "symbol": "Symbol", "zapfdingbats": "ZapfDingbats"}
ALIGN = {"left": 0, "center": 1, "right": 2, "justify": 4}
VALIGN = {"top": "TOP", "middle": "MIDDLE", "bottom": "BOTTOM"}
SHAPES = ("rect", "round_rect", "circle", "ellipse", "line", "polygon", "path")


class _Wrapped(Exception):
    """A refusal raised inside reportlab's own call stack. reportlab rebuilds exceptions from a
    single string argument when it annotates them (annotateException), which would lose the
    `Fail` (code, message) pair, so the original `Fail` is parked on the class while the refusal
    travels through reportlab as this plain exception, and unwrapped in `build_once`."""

    original = None

    def __init__(self, message=""):
        super().__init__(message)


class Ctx:
    def __init__(self, req):
        self.req = req
        self.warnings = []
        self.summary = {}
        lim = req.limits
        self.max_pages = int(lim.get("max_pages", 1000))
        self.max_blocks = int(lim.get("max_blocks", 10_000))
        self.max_rows = int(lim.get("max_table_rows", 5000))
        self.max_image_bytes = int(lim.get("max_image_bytes", 8 * common.MIB))
        self.max_images = int(lim.get("max_images", 200))
        self.max_text = int(lim.get("max_text_chars", 4 * common.MIB))
        self.max_points = int(lim.get("max_series_points", 50_000))
        self.max_assets = int(lim.get("max_assets", 64))
        self.assets = common.Assets(req)
        self.text_chars = 0
        self.images = 0
        self.blocks = 0
        self.points = 0

    def count(self, key, n=1):
        self.summary[key] = self.summary.get(key, 0) + n

    def text(self, s):
        self.text_chars += len(s)
        if self.text_chars > self.max_text:
            raise limit("the call supplies more text than the registered limit")

    def block(self):
        self.blocks += 1
        if self.blocks > self.max_blocks:
            raise limit(f"at most {self.max_blocks} content blocks per call")

    def image(self):
        self.images += 1
        if self.images > self.max_images:
            raise limit(f"at most {self.max_images} images per call")


def meta_of(ctx):
    m = {}
    if ctx.warnings:
        m["warnings"] = ctx.warnings[:50]
    if ctx.summary:
        m["summary"] = ctx.summary
    return m or None


# ------------------------------------------------------------------------------ values

def length(value, what, default=None):
    """Points from a number or {value, unit} with unit pt, in, mm, cm."""
    if value is None:
        if default is None:
            raise invalid(f"`{what}` is required")
        return default
    if isinstance(value, dict):
        check_options(value, {"value", "unit"}, ("value",))
        v = value["value"]
        unit = common.check_choice(value.get("unit", "pt"), f"{what}.unit", tuple(PT_PER))
    else:
        v, unit = value, "pt"
    if not common.is_number(v):
        raise invalid(f"`{what}` must be a number of points or {{value, unit}}")
    pt = float(v) * PT_PER[unit]
    if not (-100_000 <= pt <= 100_000):
        raise invalid(f"`{what}` is outside the supported range")
    return pt


def colour(value, what, default=None):
    """A reportlab colour from '#RRGGBB' (or '#RGB'), or a name from reportlab.lib.colors."""
    from reportlab.lib import colors

    if value is None:
        return default
    if not isinstance(value, str):
        raise invalid(f"`{what}` must be a colour such as \"#3366cc\"")
    text = value.strip()
    if text.startswith("#"):
        h = text[1:]
        if len(h) == 3 and all(c in "0123456789abcdefABCDEF" for c in h):
            h = "".join(c * 2 for c in h)
        if len(h) not in (6, 8) or any(c not in "0123456789abcdefABCDEF" for c in h):
            raise invalid(f"`{what}` is not a colour: {common.clip(text, 30)}")
        return colors.HexColor("#" + h[:6])
    named = getattr(colors, text, None)
    if named is None or not hasattr(named, "red"):
        raise invalid(f"`{what}` is not a known colour: {common.clip(text, 30)}")
    return named


def font_name(value, what="font"):
    name = check_str(value, what, max_len=60)
    if name in BASE14:
        return name
    if name.lower() in FONT_ALIASES:
        return FONT_ALIASES[name.lower()]
    for cid in CID_FONTS:
        if name.lower() == cid.lower():
            return cid
    raise invalid(f"`{what}` is not a known font: {common.clip(name, 60)}; use one of: {', '.join(BASE14 + tuple(CID_FONTS))}")


def page_size(spec, what="page_size"):
    if spec is None:
        return PAGE_SIZES["A4"][0] * PT_PER["mm"], PAGE_SIZES["A4"][1] * PT_PER["mm"]
    if isinstance(spec, str):
        spec = {"size": spec}
    if not isinstance(spec, dict):
        raise invalid(f"`{what}` must be a page size name or an object")
    if "size" in spec:
        check_options(spec, {"size", "orientation"}, ("size",))
        name = check_str(spec["size"], f"{what}.size", max_len=20).upper()
        if name not in PAGE_SIZES:
            raise invalid(f"`{what}.size` must be one of: {', '.join(sorted(PAGE_SIZES))}")
        w, h = (v * PT_PER["mm"] for v in PAGE_SIZES[name])
    else:
        check_options(spec, {"width", "height", "orientation"}, ("width", "height"))
        w, h = length(spec["width"], f"{what}.width"), length(spec["height"], f"{what}.height")
        if not (72 <= w <= 14400 and 72 <= h <= 14400):
            raise invalid(f"`{what}` width and height must be between 1 and 200 inches")
    orient = common.check_choice(spec.get("orientation", "portrait"), f"{what}.orientation", ("portrait", "landscape"))
    if orient == "landscape" and w < h:
        w, h = h, w
    elif orient == "portrait" and w > h:
        w, h = h, w
    return round(w, 2), round(h, 2)


def image_flowable(ctx, ref, spec, what):
    """A reportlab Image flowable from a supplied asset, bounded by the image limits."""
    from PIL import Image
    from reportlab.platypus import Image as RLImage

    ctx.image()
    data = ctx.assets.resolve(ref, what)
    try:
        iw, ih = Image.open(io.BytesIO(data)).size
    except Exception:  # noqa: BLE001
        raise invalid(f"`{what}` is not a PNG, JPEG or GIF image")
    if iw <= 0 or ih <= 0:
        raise invalid(f"`{what}` has no pixels")
    w = spec.get("width")
    h = spec.get("height")
    if w is not None and h is None:
        w = length(w, f"{what}.width")
        h = w * ih / iw
    elif h is not None and w is None:
        h = length(h, f"{what}.height")
        w = h * iw / ih
    elif w is not None and h is not None:
        w, h = length(w, f"{what}.width"), length(h, f"{what}.height")
    else:
        w, h = min(float(iw), 480), min(float(iw), 480) * ih / iw
    if w <= 0 or h <= 0:
        raise invalid(f"`{what}` width and height must be positive")
    img = RLImage(io.BytesIO(data), width=w, height=h)
    return img


def hex_to_rgb(value):
    from reportlab.lib import colors

    c = colour(value, "color")
    return c


# ------------------------------------------------------------------------------ capabilities

def capabilities(req):
    o = req.options
    check_options(o, {"character", "font"})
    ctx = Ctx(req)
    fonts = []
    for name in BASE14:
        from reportlab.pdfbase import pdfmetrics

        width = None
        try:
            width = pdfmetrics.stringWidth("Hello", name, 12)
        except Exception:  # noqa: BLE001
            pass
        fonts.append({"name": name, "family": "base14", "covers": "Latin-1 (WinAnsi) for the standard faces; Symbol and ZapfDingbats are symbol fonts",
                      "encoding": "WinAnsiEncoding", "sample_width_pt": round(width, 2) if width else None})
    for name, info in CID_FONTS.items():
        fonts.append({"name": name, "family": "cid", "covers": info["covers"], "encoding": "reportlab CMap (UniGB-UCS2-H / UniJIS-UCS2-H / UniKS-UCS2-H)"})
    result = {
        "format": "pdf",
        "engine": "reportlab",
        "engine_version": __import__("reportlab").Version,
        "page_sizes": {k: [round(v[0] * PT_PER["mm"], 2), round(v[1] * PT_PER["mm"], 2)] for k, v in PAGE_SIZES.items()},
        "length_units": list(PT_PER),
        "fonts": fonts,
        "content_model": {
            "flow": ["heading", "paragraph", "list", "table", "image", "page_break", "spacer", "divider", "space"],
            "positioned": ["text", "image", "shape", "line", "chart"],
            "charts": ["bar", "line", "pie"],
            "inline_markup": ["<b>", "<i>", "<u>", "<font color=…>", "<super>", "<sub>", "<br/>"],
            "templates": ["page size", "margins", "header", "footer", "page numbers", "first_page"],
        },
        "limits": {
            "max_pages": ctx.max_pages, "max_blocks": ctx.max_blocks, "max_table_rows": ctx.max_rows,
            "max_text_chars": ctx.max_text, "max_images": ctx.max_images, "max_series_points": ctx.max_points,
        },
    }
    ch = o.get("character")
    if ch is not None:
        ch = check_str(ch, "character", max_len=4)
        if len(ch) != 1:
            raise invalid("`character` must be a single character")
        cp = ord(ch)
        coverage = {}
        from reportlab.pdfbase import pdfmetrics
        from reportlab.pdfbase.ttfonts import TTFont  # noqa: F401

        for f in fonts:
            name = f["name"]
            try:
                if f["family"] == "cid":
                    from reportlab.pdfbase.cidfonts import UnicodeCIDFont

                    pdfmetrics.registerFont(UnicodeCIDFont(name))
                    covered = True
                else:
                    from reportlab.pdfbase.pdfmetrics import stringWidth

                    covered = 0x20 <= cp <= 0x7E or (0xA0 <= cp <= 0xFF and name not in ("Symbol", "ZapfDingbats"))
            except Exception:  # noqa: BLE001
                covered = False
            coverage[name] = covered
        result["character"] = {"character": ch, "codepoint": f"U+{cp:04X}", "covered_by": sorted(k for k, v in coverage.items() if v)}
        ctx.count("characters_queried")
    return common.json_result(result, ctx.warnings)


# ------------------------------------------------------------------------------ generation

def inline(text, what):
    """Allow reportlab's tiny inline markup but no tags that could fetch or script."""
    import re

    if not isinstance(text, str):
        raise invalid(f"`{what}` must be a string")
    for m in re.finditer(r"<\s*/?\s*([a-zA-Z]+)", text):
        tag = m.group(1).lower()
        if tag not in ("b", "i", "u", "br", "font", "super", "sub"):
            raise invalid(f"`{what}` uses unsupported markup <{common.clip(tag, 20)}>; only b, i, u, br, font, super, sub are allowed")
    from xml.sax.saxutils import escape

    # Literal text is escaped so `a < b` and `&` are safe; the allowed tags and their attributes survive.
    out = escape(text)
    out = re.sub(r"&lt;(\s*/?\s*(?:b|i|u|br|super|sub)\s*/?)&gt;", r"<\1>", out)
    out = out.replace("&lt;br/&gt;", "<br/>").replace("&lt;br&gt;", "<br/>")
    out = re.sub(r"&lt;(\s*/?\s*(?:b|i|u|super|sub|br)\s*/?)&gt;", r"<\1>", out)
    def font_tag(m):
        body = m.group(1)
        mm = re.search(r"color\s*=\s*(?:&quot;|\")([#0-9A-Za-z]+)(?:&quot;|\")", body)
        if not mm:
            return m.group(0)
        return '<font color="%s">' % mm.group(1)
    out = re.sub(r"&lt;font\b([^&]*(?:&quot;[^&]*)*)&gt;", lambda m: font_tag(m), out)
    out = re.sub(r"&lt;(\s*/\s*font\s*)&gt;", r"<\1>", out)
    return out.replace("\n", "<br/>")


def para_style(ctx, spec, what, defaults=None):
    from reportlab.lib.styles import ParagraphStyle

    d = dict(defaults or {})
    if spec.get("font") is not None:
        d["fontName"] = font_name(spec["font"], f"{what}.font")
    if spec.get("bold") or spec.get("italic"):
        base = d.get("fontName", "Helvetica")
        bold, italic = bool(spec.get("bold")), bool(spec.get("italic"))
        if base.startswith("Helvetica"):
            d["fontName"] = {(True, True): "Helvetica-BoldOblique", (True, False): "Helvetica-Bold", (False, True): "Helvetica-Oblique", (False, False): "Helvetica"}[(bold, italic)]
        elif base.startswith("Times"):
            d["fontName"] = {(True, True): "Times-BoldItalic", (True, False): "Times-Bold", (False, True): "Times-Italic", (False, False): "Times-Roman"}[(bold, italic)]
        elif base.startswith("Courier"):
            d["fontName"] = {(True, True): "Courier-BoldOblique", (True, False): "Courier-Bold", (False, True): "Courier-Oblique", (False, False): "Courier"}[(bold, italic)]
    if spec.get("size") is not None:
        d["fontSize"] = common.opt_num(spec, "size", minimum=1, maximum=500)
    if spec.get("color") is not None:
        d["textColor"] = colour(spec["color"], f"{what}.color")
    for k in ("space_before", "space_after", "leading", "left_indent", "right_indent", "first_line_indent"):
        if spec.get(k) is not None:
            d[{"space_before": "spaceBefore", "space_after": "spaceAfter"}.get(k, k)] = length(spec[k], f"{what}.{k}")
    if spec.get("alignment") is not None:
        d["alignment"] = ALIGN[common.check_choice(spec["alignment"], f"{what}.alignment", tuple(ALIGN))]
    if spec.get("background") is not None:
        d["backColor"] = colour(spec["background"], f"{what}.background")
    return ParagraphStyle(what, **d)


FLOW_KEYS = {"type", "text", "level", "items", "ordered", "rows", "header", "col_widths", "style", "width", "height",
             "image", "align", "font", "size", "color", "bold", "italic", "space_before", "space_after", "leading",
             "left_indent", "right_indent", "bullet", "background", "border", "title", "h_align", "v_align",
             "padding", "repeat_rows", "grid", "header_background", "font_size", "cell_style", "keep_with_next"}
POS_KEYS = {"page", "type", "text", "x", "y", "width", "height", "font", "size", "color", "align", "valign", "bold", "italic",
            "leading", "shape", "fill", "stroke", "stroke_width", "radius", "points", "opacity", "rotate", "image",
            "chart_type", "categories", "series", "legend", "title", "labels", "data_labels", "layer", "border"}


def heading(styles, ctx, b, i, w):
    what = f"content[{i}]"
    check_options(b, {"type", "text", "level", "size", "color", "font", "alignment", "align", "space_before", "space_after", "background"}, ("text",))
    text = inline(check_str(b.get("text"), f"{what}.text", allow_empty=True), f"{what}.text")
    ctx.text(text)
    if not text:
        return None
    level = opt_int(b, "level", 1, minimum=1, maximum=6)
    from reportlab.lib.styles import ParagraphStyle

    base = styles["h" + str(level)]
    st = ParagraphStyle(f"{what}", parent=base)
    if b.get("size") is not None:
        st.fontSize = common.opt_num(b, "size", minimum=1, maximum=500, required=True)
    if b.get("color") is not None:
        st.textColor = colour(b["color"], f"{what}.color")
    if b.get("font") is not None:
        st.fontName = font_name(b["font"], f"{what}.font")
    if b.get("alignment") is not None or b.get("align") is not None:
        st.alignment = ALIGN[common.check_choice(b.get("alignment", b.get("align")), f"{what}.alignment", tuple(ALIGN))]
    if b.get("background") is not None:
        st.backColor = colour(b["background"], f"{what}.background")
    if b.get("space_before") is not None:
        st.spaceBefore = length(b["space_before"], f"{what}.space_before")
    if b.get("space_after") is not None:
        st.spaceAfter = length(b["space_after"], f"{what}.space_after")
    from reportlab.platypus import Paragraph

    register_cid(st.fontName)
    ctx.count("headings")
    return Paragraph(text, st)


def paragraph(ctx, b, i, styles, what):
    check_options(b, {"type", "text", "style", "font", "size", "color", "bold", "italic", "alignment", "align", "space_before",
                      "space_after", "leading", "left_indent", "right_indent", "first_line_indent", "background"})
    from reportlab.platypus import Paragraph

    text = inline(check_str(b.get("text"), f"{what}.text", allow_empty=True), f"{what}.text")
    ctx.text(text)
    spec = dict(b)
    if spec.get("align") is not None and spec.get("alignment") is None:
        spec["alignment"] = spec["align"]
    style = para_style(ctx, spec, what, {"fontName": "Helvetica", "fontSize": 10, "leading": 13, "textColor": colours().black})
    if b.get("leading") is not None:
        style.leading = length(b["leading"], f"{what}.leading")
    if b.get("style") is not None:
        name = common.check_choice(b["style"], f"{what}.style", ("normal", "body", "small", "large", "quote", "code"))
        preset = {"normal": ("Helvetica", 10, 13), "body": ("Helvetica", 10, 13), "small": ("Helvetica", 8, 10), "large": ("Helvetica", 14, 18),
                  "quote": ("Helvetica-Oblique", 10, 13), "code": ("Courier", 9, 11)}[name]
        if b.get("font") is None:
            style.fontName = preset[0]
        if b.get("size") is None:
            style.fontSize, style.leading = preset[1], preset[2]
        if name == "code":
            style.backColor = colours().HexColor("#f4f4f4")
    register_cid(style.fontName)
    p = Paragraph(text or " ", style)
    ctx.count("paragraphs")
    return p


def register_cid(name):
    if name in CID_FONTS:
        from reportlab.pdfbase import pdfmetrics
        from reportlab.pdfbase.cidfonts import UnicodeCIDFont

        if name not in pdfmetrics.getRegisteredFontNames():
            pdfmetrics.registerFont(UnicodeCIDFont(name))


def colours():
    from reportlab.lib import colors

    return colors


def list_flow(ctx, b, i, styles, what, defaults):
    check_options(b, {"type", "items", "ordered", "bullet", "font", "size", "color", "bold", "italic", "space_before",
                      "space_after", "left_indent", "style", "leading"}, ("items",))
    from reportlab.platypus import ListFlowable, ListItem, Paragraph

    items = opt_list(b, "items", [], max_items=ctx.max_blocks, item_type=(str, dict))
    if not items:
        raise invalid(f"`{what}.items` needs at least one entry")
    ordered = opt_bool(b, "ordered", False)
    style = para_style(ctx, b, what, {"fontName": "Helvetica", "fontSize": 10, "leading": 13, "textColor": colours().black})
    flow = []
    for k, it in enumerate(items):
        if isinstance(it, dict):
            check_options(it, {"text", "items"}, ("text",))
            text = inline(check_str(it["text"], f"{what}.items[{k}].text", allow_empty=True), f"{what}.items[{k}].text")
        else:
            text = inline(it, f"{what}.items[{k}]")
        ctx.text(text)
        sub = None
        if isinstance(it, dict) and it.get("items") is not None:
            sub = [ListItem(Paragraph(inline(check_str(s, f"{what}.items[{k}].items[{j}]", allow_empty=True), f"{what}.items[{k}].items[{j}]"), style)) for j, s in enumerate(opt_list(it, "items", [], max_items=ctx.max_blocks, item_type=str))]
            ctx.text("".join(opt_list(it, "items", [], item_type=str)))
        flow.append(ListItem(Paragraph(text, style), subItems=sub) if sub else ListItem(Paragraph(text, style)))
    lf = ListFlowable(flow, bulletType="1" if ordered else "bullet",
                      start="1" if ordered else None, bulletFontName="Helvetica",
                      leftIndent=length(b.get("left_indent", 18), f"{what}.left_indent"))
    if b.get("bullet") is not None and not ordered:
        lf.bulletType = check_str(b["bullet"], f"{what}.bullet", max_len=4)
    ctx.count("lists")
    return lf


def table_flow(ctx, b, i, styles, what, w):
    from reportlab.lib.styles import ParagraphStyle
    from reportlab.platypus import Paragraph, Spacer, Table, TableStyle

    check_options(b, {"type", "rows", "header", "col_widths", "style", "font", "size", "font_size", "color", "bold", "italic",
                      "align", "h_align", "v_align", "padding", "grid", "border", "header_background", "background", "cell_style"})
    rows = opt_list(b, "rows", None, max_items=ctx.max_rows, item_type=list)
    if not rows:
        raise invalid(f"`{what}.rows` needs at least one row")
    ncols = max(len(r) for r in rows)
    if ncols > 100:
        raise invalid(f"`{what}` has more than 100 columns")
    if any(len(r) != ncols for r in rows):
        raise invalid(f"`{what}.rows` rows must all have the same number of cells")
    header = opt_bool(b, "header", True)
    size = common.opt_num(b, "font_size", common.opt_num(b, "size", 9, minimum=4, maximum=200), minimum=4, maximum=200)
    font = font_name(b.get("font", "Helvetica"), f"{what}.font")
    align = common.check_choice(b.get("align", b.get("h_align", "left")), f"{what}.align", ("left", "center", "right"))
    base = ParagraphStyle(f"{what}.cell", fontName=font, fontSize=size, leading=size * 1.25, textColor=colour(b.get("color"), f"{what}.color", __import__("reportlab").lib.colors.black), alignment=ALIGN[align])
    head = ParagraphStyle(f"{what}.head", parent=base, fontName=font if b.get("bold") is False else (font + "-Bold" if font.startswith("Helvetica") and not any(font.endswith(s) for s in ("-Bold", "Oblique", "BoldOblique")) else font))
    data = []
    for r, row in enumerate(rows):
        ctx.block()
        cells = []
        for c, cell in enumerate(row):
            if cell is None:
                cell = ""
            text = inline(cell if isinstance(cell, str) else str(cell), f"{what}.rows[{r}][{c}]")
            ctx.text(text)
            cells.append(Paragraph(text.replace("\n", "<br/>") or " ", head if (header and r == 0) else base))
        data.append(cells)
    widths = None
    if b.get("col_widths") is not None:
        widths = opt_list(b, "col_widths", None, max_items=ncols)
        if len(widths) != ncols:
            raise invalid(f"`{what}.col_widths` must give {ncols} widths, one per column")
        widths = [length(v, f"{what}.col_widths") for v in widths]
        if sum(widths) > w + 0.5:
            raise invalid(f"`{what}.col_widths` add up to more than the page width")
    register_cid(base.fontName)
    register_cid(head.fontName)
    t = Table(data, colWidths=widths, repeatRows=1 if header and len(rows) > 1 else 0, hAlign="LEFT")
    cmds = [
        ("GRID", (0, 0), (-1, -1), 0.5, colour(b.get("grid", b.get("border")), f"{what}.grid", __import__("reportlab").lib.colors.grey)),
        ("VALIGN", (0, 0), (-1, -1), "MIDDLE"),
    ]
    pad = length(b.get("padding", 4), f"{what}.padding")
    if pad < 0:
        raise invalid(f"`{what}.padding` cannot be negative")
    cmds.append(("LEFTPADDING", (0, 0), (-1, -1), pad))
    cmds.append(("RIGHTPADDING", (0, 0), (-1, -1), pad))
    cmds.append(("TOPPADDING", (0, 0), (-1, -1), pad))
    cmds.append(("BOTTOMPADDING", (0, 0), (-1, -1), pad))
    if b.get("header_background") is not None:
        cmds.append(("BACKGROUND", (0, 0), (-1, 0), colour(b["header_background"], f"{what}.header_background")))
    if b.get("background") is not None:
        cmds.append(("BACKGROUND", (0, 0 if header else 0), (-1, -1), colour(b["background"], f"{what}.background")))
    if header:
        cmds.append(("LINEBELOW", (0, 0), (-1, 0), 1, colour(b.get("grid", b.get("border")), f"{what}.grid", __import__("reportlab").lib.colors.black)))
    t.setStyle(TableStyle(cmds))
    try:
        tw, _ = t.wrap(w, 100_000)
    except Exception as e:  # noqa: BLE001
        raise invalid(f"`{what}` could not be laid out: {common.clip(e, 160)}")
    if tw > w + 0.5:
        raise invalid(f"`{what}` needs {tw:.0f} pt of width, more than the {w:.0f} pt text area; give shorter cells or fewer columns")
    ctx.count("tables")
    return t


def build_flow(ctx, spec, styles, w, page_h):
    from reportlab.lib import colors
    from reportlab.platypus import HRFlowable, PageBreak, Spacer

    out = []
    content = spec
    if not isinstance(content, list):
        raise invalid("`content` must be a list of blocks")
    for i, b in enumerate(content):
        what = f"content[{i}]"
        if isinstance(b, str):
            b = {"type": "paragraph", "text": b}
        if not isinstance(b, dict) or not isinstance(b.get("type"), str):
            raise invalid(f"{what} must be a string or an object with a `type`")
        kind = b["type"]
        ctx.block()
        if kind == "paragraph":
            out.append(paragraph(ctx, b, i, styles, what))
        elif kind == "heading":
            f = heading(styles, ctx, b, i, w)
            if f is not None:
                out.append(f)
        elif kind == "list":
            out.append(list_flow(ctx, b, i, styles, what, None))
        elif kind == "table":
            out.append(table_flow(ctx, b, i, styles, what, w))
        elif kind == "image":
            check_options(b, {"type", "image", "width", "height", "align", "space_before", "space_after"}, ("image",))
            img = image_flowable(ctx, b["image"], b, what)
            if img.drawWidth > w + 0.5:
                raise invalid(f"`{what}` is {img.drawWidth:.0f} pt wide, wider than the {w:.0f} pt text area")
            out.append(Spacer(1, length(b.get("space_before", 0), f"{what}.space_before")))
            out.append(img)
            out.append(Spacer(1, length(b.get("space_after", 0), f"{what}.space_after")))
        elif kind == "page_break":
            check_options(b, {"type"})
            out.append(PageBreak())
            ctx.count("page_breaks")
        elif kind in ("spacer", "space"):
            check_options(b, {"type", "height"})
            out.append(Spacer(1, length(b.get("height", 12), f"{what}.height")))
        elif kind == "divider":
            check_options(b, {"type", "color", "thickness", "width", "space_before", "space_after"})
            t = length(b.get("thickness", 0.5), f"{what}.thickness")
            if not (0 < t <= 20):
                raise invalid(f"`{what}.thickness` must be between 0 and 20 pt")
            out.append(Spacer(1, length(b.get("space_before", 6), f"{what}.space_before")))
            out.append(HRFlowable(width=length(b.get("width", w), f"{what}.width") if b.get("width") is not None else "100%",
                                  thickness=t, color=colour(b.get("color"), f"{what}.color", colors.grey)))
            out.append(Spacer(1, length(b.get("space_after", 6), f"{what}.space_after")))
            ctx.count("dividers")
        else:
            raise invalid(f"{what}.type must be one of: heading, paragraph, list, table, image, page_break, spacer, divider")
    return out


# ------------------------------------------------------------------------------ positioned

def draw_positioned(page_canvas, ctx, items, page_no, template):
    """Draw the explicitly positioned elements named for a page (page number, or 'all')."""
    from reportlab.lib import colors

    for i, e in enumerate(items):
        what = f"positioned[{i}]"
        p = e.get("page", "all")
        if p != "all" and p != page_no:
            continue
        draw_one(page_canvas, ctx, e, what)


def _xy(e, what, default=(0, 0)):
    x = length(e.get("x", default[0]), f"{what}.x")
    y = length(e.get("y", default[1]), f"{what}.y")
    return x, y


def draw_one(c, ctx, e, what):
    from reportlab.lib import colors
    kind = e.get("type")
    if kind == "text":
        check_options(e, {"page", "type", "text", "x", "y", "width", "height", "font", "size", "color", "align", "valign", "bold", "italic", "leading", "opacity", "rotate", "layer"} - {"layer"})
        from reportlab.lib.styles import ParagraphStyle
        from reportlab.platypus import Paragraph

        text = inline(check_str(e.get("text"), f"{what}.text", allow_empty=True), f"{what}.text")
        ctx.text(text)
        size = common.opt_num(e, "size", 11, minimum=1, maximum=500)
        font = font_name(e.get("font", "Helvetica"), f"{what}.font")
        if e.get("bold") and font.startswith("Helvetica") and not font.endswith("Bold"):
            font = "Helvetica-Bold"
        if e.get("italic") and font.startswith("Helvetica") and not font.endswith("Oblique"):
            font = font + "-Oblique" if font != "Helvetica-Bold" else "Helvetica-BoldOblique"
        st = ParagraphStyle(what, fontName=font, fontSize=size, leading=length(e.get("leading", size * 1.2), f"{what}.leading"),
                            textColor=colour(e.get("color"), f"{what}.color", colors.black),
                            alignment=ALIGN[common.check_choice(e.get("align", "left"), f"{what}.align", ("left", "center", "right"))])
        x, y = _xy(e, what)
        width = length(e["width"], f"{what}.width") if e.get("width") is not None else None
        height = length(e["height"], f"{what}.height") if e.get("height") is not None else None
        if width is not None and width <= 0:
            raise invalid(f"`{what}.width` must be positive")
        p = Paragraph(text.replace("\n", "<br/>") or " ", st)
        if width is not None:
            w, h = p.wrap(width, height if height is not None else 100_000)
            if height is not None and h > height + 0.5:
                raise invalid(f"`{what}.text` needs {h:.0f} pt of height in its {width:.0f} pt box, more than the {height:.0f} pt given")
        else:
            w, h = p.wrap(1e6, 1e6)
        valign = common.check_choice(e.get("valign", "top"), f"{what}.valign", ("top", "middle", "bottom"))
        if height is not None and h > height + 0.5:
            raise invalid(f"`{what}.text` needs {h:.0f} pt of height in its box, more than the {height:.0f} pt given")
        dy = 0.0 if valign == "top" or height is None else (height - h if valign == "bottom" else (height - h) / 2)
        # (x, y) is the top-left corner of the box; the paragraph flows downward from there.
        c.saveState()
        if e.get("rotate"):
            c.translate(x, y)
            c.rotate(common.opt_num(e, "rotate", minimum=-360, maximum=360))
            c.translate(0, -(h + dy))
        else:
            c.translate(x, y - h - dy)
        p.drawOn(c, 0, 0)
        c.restoreState()
        ctx.count("text_items")
    elif kind == "image":
        check_options(e, {"page", "type", "image", "x", "y", "width", "height", "opacity", "rotate", "layer"}, ("image",))
        from reportlab.lib.utils import ImageReader

        ctx.image()
        data = ctx.assets.resolve(e["image"], f"{what}.image")
        ir = ImageReader(io.BytesIO(data))
        x, y = _xy(e, what)
        iw, ih = ir.getSize()
        w = length(e["width"], f"{what}.width") if e.get("width") is not None else None
        h = length(e["height"], f"{what}.height") if e.get("height") is not None else None
        if w is None and h is None:
            w, h = float(iw), float(ih)
        elif w is None:
            w = h * iw / ih
        elif h is None:
            h = w * ih / iw
        if w <= 0 or h <= 0:
            raise invalid(f"`{what}` width and height must be positive")
        c.saveState()
        if e.get("opacity") is not None:
            c.setFillAlpha(common.opt_num(e, "opacity", minimum=0, maximum=1))
        if e.get("rotate"):
            c.translate(x, y)
            c.rotate(common.opt_num(e, "rotate", minimum=-360, maximum=360))
            x, y = 0, 0
        c.drawImage(ir, x, y, width=w, height=h, mask="auto")
        c.restoreState()
        ctx.count("image_items")
    elif kind == "shape":
        check_options(e, {"page", "type", "shape", "x", "y", "width", "height", "fill", "stroke", "stroke_width", "radius", "points", "opacity", "rotate", "layer"}, ("shape",))
        shape = common.check_choice(e["shape"], f"{what}.shape", SHAPES)
        c.saveState()
        if e.get("opacity") is not None:
            a = common.opt_num(e, "opacity", minimum=0, maximum=1)
            c.setFillAlpha(a)
            c.setStrokeAlpha(a)
        fill = colour(e.get("fill"), f"{what}.fill", None)
        stroke = colour(e.get("stroke"), f"{what}.stroke", None)
        sw = common.opt_num(e, "stroke_width", 1, minimum=0, maximum=50)
        c.setLineWidth(sw)
        if fill is not None:
            c.setFillColor(fill)
        if stroke is not None:
            c.setStrokeColor(stroke)
        x, y = _xy(e, what)
        do_fill = 1 if fill is not None else 0
        do_stroke = 1 if stroke is not None or fill is None else 0
        if e.get("rotate"):
            c.translate(x, y)
            c.rotate(common.opt_num(e, "rotate", minimum=-360, maximum=360))
            x, y = 0, 0
        if shape == "line":
            raise invalid(f"`{what}`: draw lines with type \"line\"")
        w = length(e.get("width", 100), f"{what}.width")
        h = length(e.get("height", 60), f"{what}.height")
        if w <= 0 or h <= 0:
            raise invalid(f"`{what}` width and height must be positive")
        if shape == "rect":
            c.rect(x, y, w, h, stroke=do_stroke, fill=do_fill)
        elif shape == "round_rect":
            r = common.opt_num(e, "radius", 6, minimum=0, maximum=min(w, h) / 2)
            c.roundRect(x, y, w, h, r, stroke=do_stroke, fill=do_fill)
        elif shape == "circle":
            if abs(w - h) > 0.5:
                raise invalid(f"`{what}`: a circle has one size; give equal width and height")
            c.circle(x + w / 2, y + h / 2, w / 2, stroke=do_stroke, fill=do_fill)
        elif shape == "ellipse":
            c.ellipse(x, y, x + w, y + h, stroke=do_stroke, fill=do_fill)
        elif shape == "polygon":
            pts = opt_list(e, "points", None, max_items=200)
            if not pts or len(pts) < 3:
                raise invalid(f"`{what}.points` needs at least three [x, y] points")
            flat = []
            for k, pt in enumerate(pts):
                if not (isinstance(pt, list) and len(pt) == 2 and all(common.is_number(v) for v in pt)):
                    raise invalid(f"`{what}.points[{k}]` must be [x, y] in points")
                flat.extend([float(pt[0]), float(pt[1])])
            path = c.beginPath()
            path.moveTo(flat[0] + x, flat[1] + y)
            for k in range(2, len(flat), 2):
                path.lineTo(flat[k] + x, flat[k + 1] + y)
            path.close()
            c.drawPath(path, stroke=do_stroke, fill=do_fill)
        elif shape == "path":
            pts = opt_list(e, "points", None, max_items=2000)
            if not pts or len(pts) < 2:
                raise invalid(f"`{what}.points` needs at least two [x, y] points")
            path = c.beginPath()
            for k, pt in enumerate(pts):
                if not (isinstance(pt, list) and len(pt) == 2 and all(common.is_number(v) for v in pt)):
                    raise invalid(f"`{what}.points[{k}]` must be [x, y] in points")
                if k == 0:
                    path.moveTo(pt[0] + x, pt[1] + y)
                else:
                    path.lineTo(pt[0] + x, pt[1] + y)
            c.drawPath(path, stroke=1, fill=0)
        c.restoreState()
        ctx.count("shapes")
    elif kind == "line":
        check_options(e, {"page", "type", "x", "y", "x1", "y1", "x2", "y2", "stroke", "stroke_width", "opacity", "dash", "layer"})
        c.saveState()
        if e.get("opacity") is not None:
            c.setStrokeAlpha(common.opt_num(e, "opacity", minimum=0, maximum=1))
        if e.get("stroke") is not None:
            c.setStrokeColor(colour(e["stroke"], f"{what}.stroke"))
        c.setLineWidth(common.opt_num(e, "stroke_width", 1, minimum=0, maximum=50))
        if e.get("dash") is not None:
            dash = opt_list(e, "dash", None, max_items=4)
            if not dash or not all(common.is_number(v) and v > 0 for v in dash):
                raise invalid(f"`{what}.dash` must be a list of positive numbers")
            c.setDash([float(v) for v in dash])
        x, y = _xy(e, what)
        x1 = length(e.get("x1", 0), f"{what}.x1")
        y1 = length(e.get("y1", 0), f"{what}.y1")
        x2 = length(e.get("x2", 100), f"{what}.x2")
        y2 = length(e.get("y2", 0), f"{what}.y2")
        c.line(x + x1, y + y1, x + x2, y + y2)
        c.restoreState()
        ctx.count("lines")
    elif kind == "chart":
        check_options(e, {"page", "type", "chart_type", "x", "y", "width", "height", "categories", "series", "legend", "title",
                          "colors", "labels", "data_labels", "max", "min", "stacked", "opacity", "layer"}, ("chart_type", "categories", "series"))
        draw_chart(c, ctx, e, what)
    else:
        raise invalid(f"`{what}.type` must be one of: text, image, shape, line, chart")


def opacity(e):
    return e.get("opacity")


def draw_chart(c, ctx, e, what):
    """A simple bar, line or pie chart drawn straight onto the canvas (no chart fonts/images)."""
    from reportlab.lib import colors
    from reportlab.graphics.charts.barcharts import VerticalBarChart
    from reportlab.graphics.charts.legends import Legend
    from reportlab.graphics.charts.linecharts import HorizontalLineChart
    from reportlab.graphics.charts.piecharts import Pie
    from reportlab.graphics.shapes import Drawing, String

    kind = common.check_choice(e["chart_type"], f"{what}.chart_type", ("bar", "line", "pie"))
    cats = opt_list(e, "categories", [], max_items=ctx.max_points, item_type=(str, int, float))
    if not cats:
        raise invalid(f"`{what}.categories` needs at least one category")
    series = opt_list(e, "series", [], max_items=50, item_type=dict)
    if not series:
        raise invalid(f"`{what}.series` needs at least one series")
    for k, cat in enumerate(cats):
        ctx.text(str(cat))
    if kind == "pie":
        if len(series) != 1:
            raise invalid(f"`{what}`: a pie chart takes exactly one series")
    x, y = _xy(e, what)
    w = length(e.get("width", 300), f"{what}.width")
    h = length(e.get("height", 180), f"{what}.height")
    if w <= 0 or h <= 0 or w > 5000 or h > 5000:
        raise invalid(f"`{what}` width and height must be between 1 and 5000 pt")
    palette = [colour(v, f"{what}.colors") for v in opt_list(e, "colors", None, max_items=20) or []] or [colors.HexColor("#1f77b4"), colors.HexColor("#ff7f0e"), colors.HexColor("#2ca02c"), colors.HexColor("#d62728"), colors.HexColor("#9467bd"), colors.HexColor("#8c564b"), colors.HexColor("#e377c2"), colors.HexColor("#7f7f7f")]
    d = Drawing(w, h)
    title = e.get("title")
    if title is not None:
        title = check_str(title, f"{what}.title", max_len=200)
        ctx.text(title)
        d.add(String(w / 2, h - 12, title, fontName="Helvetica-Bold", fontSize=10, textAnchor="middle"))
    top = h - (26 if title is not None else 6)
    if kind == "pie":
        vals = series[0].get("values")
        check_options(series[0], {"name", "values"}, ("values",))
        if not isinstance(vals, list) or len(vals) != len(cats) or not all(v is None or common.is_number(v) for v in vals):
            raise invalid(f"`{what}.series[0].values` must be {len(cats)} numbers, one per category")
        values = [max(0.0, float(v or 0)) for v in vals]
        ctx.points += len(values)
        if ctx.points > ctx.max_points:
            raise limit(f"a chart may plot at most {ctx.max_points} points")
        pie = Pie()
        pie.x, pie.y, pie.width, pie.height = 10, 6, w - 20, max(10, top - 4)
        pie.data = values or [1]
        pie.labels = [common.clip(str(c), 30) for c in cats]
        pie.slices.fontName = "Helvetica"
        pie.slices.fontSize = 8
        for k in range(len(values)):
            pie.slices[k].fillColor = palette[k % len(palette)]
        d.add(pie)
    else:
        rows = []
        names = []
        for k, s in enumerate(series):
            check_options(s, {"name", "values", "color"}, ("values",))
            vals = s.get("values")
            if not isinstance(vals, list) or len(vals) != len(cats) or not all(v is None or common.is_number(v) for v in vals):
                raise invalid(f"`{what}.series[{k}].values` must be {len(cats)} numbers, one per category")
            rows.append([float(v) if v is not None else None for v in vals])
            names.append(str(s.get("name") or f"Series {k + 1}"))
            ctx.text(names[-1])
        ctx.points += len(rows) * len(cats)
        if ctx.points > ctx.max_points:
            raise limit(f"a chart may plot at most {ctx.max_points} points")
        d.add(String(w / 2, 2, "", fontSize=1))
        if kind == "bar":
            ch = VerticalBarChart()
            ch.groupSpacing = 6
        else:
            ch = HorizontalLineChart()
            ch.joinedLines = 1
        ch.x, ch.y = 34, 22
        ch.width, ch.height = max(10, w - 44), max(10, top - 30)
        ch.data = rows
        ch.categoryAxis.categoryNames = [common.clip(str(c), 16) for c in cats]
        ch.categoryAxis.labels.fontName = "Helvetica"
        ch.categoryAxis.labels.fontSize = 7
        ch.valueAxis.labels.fontName = "Helvetica"
        ch.valueAxis.labels.fontSize = 7
        ch.valueAxis.valueMax = None
        for k in range(len(rows)):
            col = colour(series[k].get("color"), f"{what}.series[{k}].color", palette[k % len(palette)])
            if kind == "bar":
                ch.bars[k].fillColor = col
            else:
                ch.lines[k].strokeColor = col
        if len(rows) > 1:
            lg = Legend()
            lg.x, lg.y = max(10, w - 110), max(2, top - 16)
            lg.fontName = "Helvetica"
            lg.fontSize = 7
            lg.columnMaximum = 1
            lg.alignment = "right"
            lg.colorNamePairs = [(ch.bars[k].fillColor if kind == "bar" else ch.lines[k].strokeColor, names[k][:24]) for k in range(len(rows))]
            d.add(lg)
        # value axis scaling
        flat = [v for r in rows for v in r if v is not None]
        if flat:
            hi = max(flat + [0.0])
            lo = min(flat + [0.0])
            ch.valueAxis.valueMin = lo
            ch.valueAxis.valueMax = hi if hi > lo else lo + 1
        d.add(ch)
    c.saveState()
    c.translate(x, y)
    d.drawOn(c, 0, 0)
    c.restoreState()
    ctx.count("charts")


# ------------------------------------------------------------------------------ templates

def make_doc(ctx, spec):
    from reportlab.lib import colors
    from reportlab.lib.styles import ParagraphStyle
    from reportlab.platypus import BaseDocTemplate, Frame, PageTemplate

    o = spec
    check_options(o, {"page_size", "margins", "header", "footer", "first_page", "content", "positioned", "title", "author",
                      "subject", "keywords", "creator", "metadata", "background", "properties", "assets", "_total"})
    for k in ("title", "author", "subject", "keywords", "creator"):
        if o.get(k) is not None:
            ctx.text(check_str(o[k], k, allow_empty=True, max_len=2000))
    size = page_size(o.get("page_size"), "page_size")
    m = opt_obj(o, "margins", {})
    check_options(m, {"top", "bottom", "left", "right"})
    top = length(m.get("top", 56), "margins.top")
    bottom = length(m.get("bottom", 56), "margins.bottom")
    left = length(m.get("left", 56), "margins.left")
    right = length(m.get("right", 56), "margins.right")
    if left + right >= size[0] - 36 or top + bottom >= size[1] - 36:
        raise invalid("`margins` leave no room for content on the page")
    doc = BaseDocTemplate(None, pagesize=size, leftMargin=left, rightMargin=right, topMargin=top, bottomMargin=bottom,
                          title=o.get("title"), author=o.get("author"), subject=o.get("subject"), creator=o.get("creator") or "Document extension",
                          keywords=o.get("keywords") if isinstance(o.get("keywords"), str) else None)
    meta = o.get("metadata")
    if meta is not None:
        meta = opt_obj(o, "metadata")
        check_options(meta, {"title", "author", "subject", "keywords", "creator", "producer"})
        for k, v in meta.items():
            if k == "producer":
                continue
            if v is not None:
                ctx.text(check_str(v, f"metadata.{k}", allow_empty=True, max_len=2000))
    frame = Frame(left, bottom, size[0] - left - right, size[1] - top - bottom, id="body", leftPadding=0, rightPadding=0, topPadding=0, bottomPadding=0)
    header = o.get("header")
    footer = o.get("footer")
    first = o.get("first_page")
    if header is not None:
        header = header if isinstance(header, (str, dict)) else invalid("`header` must be a string or an object")
    if first is not None and not isinstance(first, dict):
        raise invalid("`first_page` must be an object")
    positioned = o.get("positioned")
    if positioned is not None:
        positioned = opt_list(o, "positioned", [], max_items=ctx.max_blocks, item_type=dict)
        for i, e in enumerate(positioned):
            if not isinstance(e.get("type"), str):
                raise invalid(f"positioned[{i}] needs a `type`")
            t = e["type"]
            if t not in ("text", "image", "shape", "line", "chart"):
                raise invalid(f"positioned[{i}].type must be one of: text, image, shape, line, chart")
    page_state = {"page": 0}

    def draw_chrome(c, doc_, page_no, spec_page):
        for which, item in (("header", spec_page.get("header")), ("footer", spec_page.get("footer"))):
            if item is None:
                continue
            if isinstance(item, str):
                item = {"text": item}
            check_options(item, {"text", "font", "size", "color", "align", "page_numbers", "line", "image", "height"})
            text = item.get("text", "")
            if item.get("page_numbers") is True or (text is not None and ("{page}" in text or "{pages}" in text)):
                total = getattr(doc_, "_total_pages", 0)
                text = str(text).replace("{page}", str(page_no)).replace("{pages}", str(total))
            elif item.get("page_numbers") is False:
                text = str(text).replace("{page}", str(page_no))
            if item.get("page_numbers") is True and text == "":
                text = str(page_no)
            size_pt = common.opt_num(item, "size", 8, minimum=1, maximum=100)
            fname = font_name(item.get("font", "Helvetica"), f"{which}.font")
            col = colour(item.get("color"), f"{which}.color", colors.grey)
            y = size[1] - top + 24 if which == "header" else bottom - 28
            if which == "header" and item.get("image") is not None:
                from reportlab.lib.utils import ImageReader

                ctx.image()
                data = ctx.assets.resolve(item["image"], f"{which}.image")
                ir = ImageReader(io.BytesIO(data))
                iw, ih = ir.getSize()
                hh = length(item.get("height", 24), f"{which}.height")
                if hh <= 0:
                    raise invalid(f"`{which}.height` must be positive")
                c.drawImage(ir, left, size[1] - top + 8, width=hh * iw / ih, height=hh, mask="auto")
            if text:
                ctx.text(str(text))
                c.setFont(fname, size_pt)
                c.setFillColor(col)
                align = common.check_choice(item.get("align", "left" if which == "header" else "center"), f"{which}.align", ("left", "center", "right"))
                ty = size[1] - top + 26 if which == "header" else bottom - 30
                if ty < 0:
                    raise invalid(f"`margins` leave no room for the {which}")
                if align == "left":
                    c.drawString(left, ty, str(text))
                elif align == "right":
                    c.drawRightString(size[0] - right, ty, str(text))
                else:
                    c.drawCentredString(size[0] / 2, ty, str(text))
            if item.get("line"):
                c.setStrokeColor(col)
                c.setLineWidth(0.5)
                ly = size[1] - top + 16 if which == "header" else bottom - 16
                c.line(left, ly, size[0] - right, ly)

    def on_page(c, doc_):
        page_no = doc_.page
        page_state["page"] = page_no
        spec_page = dict(o)
        if page_no == 1 and first:
            spec_page.update({k: v for k, v in first.items() if k in ("header", "footer", "background")})
        bg = spec_page.get("background")
        if bg is not None:
            bgc = colour(bg, "background")
            if bgc is None:
                raise invalid("`background` must be a colour")
            c.saveState()
            c.setFillColor(bgc)
            c.rect(0, 0, size[0], size[1], stroke=0, fill=1)
            c.restoreState()
        try:
            draw_chrome(c, doc_, page_no, {**spec_page, "_total": doc_.page})
            if positioned:
                draw_positioned(c, ctx, positioned, page_no, doc_)
        except common.Fail as f:
            _Wrapped.original = f
            # reportlab calls annotateException on this, which rebuilds the class from one string.
            raise _Wrapped(f.message) from None
    doc.addPageTemplates([PageTemplate(id="page", frames=[frame], onPage=on_page)])
    styles = {}
    styles["h1"] = ParagraphStyle("h1", fontName="Helvetica-Bold", fontSize=18, leading=22, spaceBefore=8, spaceAfter=8, textColor=colors.HexColor("#111111"))
    styles["h2"] = ParagraphStyle("h2", fontName="Helvetica-Bold", fontSize=14, leading=18, spaceBefore=8, spaceAfter=6, textColor=colors.HexColor("#111111"))
    styles["h3"] = ParagraphStyle("h3", fontName="Helvetica-Bold", fontSize=12, leading=15, spaceBefore=6, spaceAfter=4, textColor=colors.HexColor("#111111"))
    for k in (4, 5, 6):
        styles[f"h{k}"] = ParagraphStyle(f"h{k}", fontName="Helvetica-Bold", fontSize=max(9, 12 - (k - 3)), leading=max(11, 15 - (k - 3)), spaceBefore=4, spaceAfter=2, textColor=colors.HexColor("#111111"))
    styles["body"] = ParagraphStyle("body", fontName="Helvetica", fontSize=10, leading=13, spaceAfter=4)
    return doc, styles, size, page_state


def pdf_generate(req):
    o = req.options
    check_options(o, {"content", "positioned", "properties", "assets", "page_size", "margins", "header", "footer", "first_page",
                      "title", "author", "subject", "keywords", "creator", "metadata", "background"}, ("content",))
    ctx = Ctx(req)
    content = opt_list(o, "content", [], max_items=ctx.max_blocks)
    props = opt_obj(o, "properties", {})
    check_options(props, {"title", "author", "subject", "keywords", "creator"})
    spec = {k: v for k, v in o.items() if k not in ("properties", "content", "assets")}
    for k, v in props.items():
        if spec.get(k) is None:
            spec[k] = v
    # Validate the page setup and styles once; the real build happens inside the error mapping.
    _, styles, size, _ = make_doc(ctx, {**spec, "content": content})
    page_state = {"page": 0}

    def build_once(total):
        nonlocal page_state
        doc, styles2, size2, page_state = make_doc(ctx, {**spec, "content": content, "_total": total})
        doc._total_pages = total
        flow = build_flow(ctx, content, styles2, size2[0] - doc.leftMargin - doc.rightMargin, size2[1] - doc.topMargin - doc.bottomMargin)
        buf = io.BytesIO()
        doc.filename = buf
        _Wrapped.original = None
        try:
            doc.build(flow)
        except _Wrapped:
            original, _Wrapped.original = _Wrapped.original, None
            raise original if original is not None else invalid("the PDF could not be generated")
        return buf.getvalue()

    try:
        data = build_once(0)
        if "{pages}" in _chrome_text(spec):
            # A second pass with the real page count.
            data = build_once(page_state["page"])
    except common.Fail:
        raise
    except Exception as e:  # noqa: BLE001
        from reportlab.platypus.doctemplate import LayoutError

        if isinstance(e, LayoutError):
            raise limit(f"the content does not fit in {ctx.max_pages} pages or a block is too wide: {common.clip(e, 160)}")
        raise invalid(f"the PDF could not be generated: {common.clip(e, 160)}")
    common.check_output_size(data, req.limits)
    if page_state["page"] > ctx.max_pages:
        raise limit(f"the document would have more than {ctx.max_pages} pages")
    ctx.count("pages", page_state["page"])
    return common.document_result(data, PDF, meta_of(ctx))


def _chrome_text(spec):
    out = ""
    for k in ("header", "footer"):
        v = spec.get(k)
        if isinstance(v, str):
            out += v
        elif isinstance(v, dict) and isinstance(v.get("text"), str):
            out += v["text"]
    first = spec.get("first_page")
    if isinstance(first, dict):
        for k in ("header", "footer"):
            v = first.get(k)
            if isinstance(v, str):
                out += v
            elif isinstance(v, dict) and isinstance(v.get("text"), str):
                out += v["text"]
    return out


def run(req):
    op = req.operation
    fn = {"capabilities": capabilities, "pdf.generate": pdf_generate}.get(op)
    if fn is None:
        raise common.unsupported("no such operation")
    return fn(req)
