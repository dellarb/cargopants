"""python-docx operations (D101): DOCX inspection, creation, editing and template filling.

The document is opened from bytes and written back to bytes. python-docx edits the package's
XML in place, so content it does not model (comments, footnotes, fields, drawings, custom XML)
is carried through untouched; what an edit invalidates (a digital signature) is reported.
Macros are refused and nothing is executed or fetched."""

import copy
import datetime as dt
import io
import re

from . import common, ooxml, style as st
from .common import check_options, check_str, invalid, limit, malformed, opt_bool, opt_int, opt_list, opt_obj, opt_str, warn

DOCX = "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
PLACEHOLDER = re.compile(r"\{\{\s*([A-Za-z0-9_.\- ]{1,100}?)\s*\}\}")
LINK_SCHEMES = ("http://", "https://", "mailto:", "tel:")


class Ctx:
    def __init__(self, req, doc, data=None):
        self.req = req
        self.doc = doc
        self.original = data
        self.assets = common.Assets(req)
        self.warnings = []
        self.summary = {}
        lim = req.limits
        self.max_ops = int(lim.get("max_operations", 2000))
        self.max_blocks = int(lim.get("max_blocks", 10_000))
        self.max_tables = int(lim.get("max_tables", 500))
        self.max_rows = int(lim.get("max_table_rows", 5000))
        self.max_images = int(lim.get("max_images", 200))
        self.max_text = int(lim.get("max_text_chars", 4 * 1024 * 1024))
        self.text_chars = 0
        self.blocks_added = 0
        self.tables_added = 0
        self.images_added = 0

    def count(self, key, n=1):
        self.summary[key] = self.summary.get(key, 0) + n

    def text(self, s):
        self.text_chars += len(s)
        if self.text_chars > self.max_text:
            raise limit("the call supplies more text than the registered limit")

    def block(self, n=1):
        self.blocks_added += n
        if self.blocks_added > self.max_blocks:
            raise limit(f"at most {self.max_blocks} blocks per call")


def W(tag):
    from docx.oxml.ns import qn

    return qn(tag)


def load(req, data):
    import docx

    if data[:8] == b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1":
        raise common.encrypted("the document is encrypted or in a legacy format; only unencrypted DOCX is supported")
    common.scan_package(data, req.limits, "document")
    names = ooxml.read_names(data)
    if "word/document.xml" not in names and not any(n.startswith("word/") and n.endswith(".xml") for n in names):
        raise malformed("the file is a package but not a DOCX document")
    ooxml.refuse_macros(data, "document")
    try:
        return docx.Document(io.BytesIO(data))
    except Exception as e:  # noqa: BLE001
        raise malformed(f"the document could not be read: {common.clip(e, 160)}")


def save(ctx):
    buf = io.BytesIO()
    try:
        ctx.doc.save(buf)
    except Exception as e:  # noqa: BLE001
        raise invalid(f"the document could not be written: {common.clip(e, 160)}")
    out = buf.getvalue()
    common.check_output_size(out, ctx.req.limits)
    if ctx.original is not None:
        ooxml.enforce_fidelity(ctx.original, out, ctx.req.options, ctx.warnings, what="document",
                               ignore=("digital signatures",))
        sigs = ooxml.signatures(ctx.original)
        if sigs:
            if not ctx.req.options.get("allow_loss", False):
                raise common.lossy("the document is digitally signed and any edit invalidates the signature; pass `allow_loss: true` to produce a copy whose signature is no longer valid")
            warn(ctx.warnings, "signature_invalidated", "the document's digital signature is no longer valid after this edit")
    return out


def meta_of(ctx):
    m = {}
    if ctx.warnings:
        m["warnings"] = ctx.warnings[:50]
    if ctx.summary:
        m["summary"] = ctx.summary
    return m or None


# ------------------------------------------------------------------------------ block addressing

def body_blocks(doc):
    """The body's direct children that are content: paragraphs, tables and content controls."""
    return [c for c in doc.element.body.iterchildren() if c.tag in (W("w:p"), W("w:tbl"), W("w:sdt"))]


def block_text(el):
    return "".join(t.text or "" for t in el.iter(W("w:t")))


def resolve_block(ctx, sel, what="block"):
    blocks = body_blocks(ctx.doc)
    if isinstance(sel, int) and not isinstance(sel, bool):
        if not 0 <= sel < len(blocks):
            raise invalid(f"`{what}` {sel} is out of range (the document has {len(blocks)} blocks)")
        return blocks[sel]
    if isinstance(sel, dict):
        check_options(sel, {"contains", "style", "occurrence", "kind", "index"})
        occ = opt_int(sel, "occurrence", 1, minimum=1)
        want_index = opt_int(sel, "index", None, minimum=0)
        n = -1
        for el in blocks:
            if sel.get("kind") == "table" and el.tag != W("w:tbl"):
                continue
            if sel.get("kind") == "paragraph" and el.tag != W("w:p"):
                continue
            if sel.get("contains") is not None and sel["contains"] not in block_text(el):
                continue
            if sel.get("style") is not None:
                from docx.text.paragraph import Paragraph

                if el.tag != W("w:p") or Paragraph(el, ctx.doc._body).style.name != sel["style"]:
                    continue
            n += 1
            if want_index is not None:
                if n == want_index:
                    return el
                continue
            if n + 1 == occ:
                return el
        raise invalid(f"`{what}`: no block matches {common.clip(str(sel), 80)}")
    raise invalid(f"`{what}` must be a block index or an object with `contains`, `style`, `occurrence`")


def place(ctx, el, where):
    """Move a freshly appended element to `where`: "end" (default), "start", {"after": blk}, {"before": blk}."""
    if where is None or where == "end":
        return
    if where == "start":
        first = next(iter(ctx.doc.element.body.iterchildren()), None)
        if first is not None and first is not el:
            first.addprevious(el)
        return
    if isinstance(where, dict):
        check_options(where, {"after", "before"})
        if len(where) != 1:
            raise invalid("`where` takes exactly one of `after` or `before`")
        if "after" in where:
            resolve_block(ctx, where["after"], "where.after").addnext(el)
        else:
            resolve_block(ctx, where["before"], "where.before").addprevious(el)
        return
    raise invalid("`where` must be \"start\", \"end\", {\"after\": block} or {\"before\": block}")


# ------------------------------------------------------------------------------ formatting

RUN_KEYS = {"text", "bold", "italic", "underline", "strike", "font", "size", "color", "highlight", "superscript", "subscript",
            "small_caps", "all_caps", "link", "break", "tab", "style"}
PARA_KEYS = {"style", "alignment", "space_before", "space_after", "line_spacing", "left_indent", "right_indent", "first_line_indent",
             "keep_with_next", "keep_together", "page_break_before"}
ALIGN = {"left": 0, "center": 1, "right": 2, "justify": 3}


def style_by_name(ctx, name, kind, what="style"):
    from docx.enum.style import WD_STYLE_TYPE

    check_str(name, what, max_len=255)
    try:
        s = ctx.doc.styles[name]
    except KeyError:
        raise invalid(f"`{what}`: the document has no style `{common.clip(name, 60)}`; inspect lists the styles it has")
    want = {"paragraph": WD_STYLE_TYPE.PARAGRAPH, "character": WD_STYLE_TYPE.CHARACTER, "table": WD_STYLE_TYPE.TABLE}[kind]
    if s.type != want:
        raise invalid(f"`{what}`: `{name}` is not a {kind} style")
    return s


def fmt_run(ctx, run, spec, what):
    from docx.shared import Pt, RGBColor

    f = run.font
    for key, attr in (("bold", "bold"), ("italic", "italic"), ("strike", "strike"), ("superscript", "superscript"),
                      ("subscript", "subscript"), ("small_caps", "small_caps"), ("all_caps", "all_caps")):
        if spec.get(key) is not None:
            if not isinstance(spec[key], bool):
                raise invalid(f"`{what}.{key}` must be true or false")
            setattr(f, attr, spec[key])
    if spec.get("underline") is not None:
        u = spec["underline"]
        if isinstance(u, bool):
            f.underline = u
        else:
            from docx.enum.text import WD_UNDERLINE

            try:
                f.underline = getattr(WD_UNDERLINE, str(u).upper())
            except AttributeError:
                raise invalid(f"`{what}.underline` must be true/false or an underline style such as \"single\" or \"double\"")
    if spec.get("font") is not None:
        f.name = check_str(spec["font"], f"{what}.font", max_len=64)
        rpr = run._r.get_or_add_rPr()
        rfonts = rpr.rFonts
        if rfonts is not None:
            rfonts.set(W("w:eastAsia"), f.name)
    if spec.get("size") is not None:
        s = common.opt_num(spec, "size", minimum=1, maximum=400)
        f.size = Pt(s)
    if spec.get("color") is not None:
        c = st.colour(spec["color"], f"{what}.color")
        if c is not None:
            f.color.rgb = RGBColor.from_string(c)
    if spec.get("highlight") is not None:
        from docx.enum.text import WD_COLOR_INDEX

        try:
            f.highlight_color = getattr(WD_COLOR_INDEX, str(spec["highlight"]).upper())
        except AttributeError:
            raise invalid(f"`{what}.highlight` must be a colour such as yellow, green, cyan or gray")
    if spec.get("style") is not None:
        run.style = style_by_name(ctx, spec["style"], "character", f"{what}.style")


def add_link(ctx, para, text, url, spec, what):
    from docx.opc.constants import RELATIONSHIP_TYPE as RT
    from docx.oxml import OxmlElement
    from docx.oxml.ns import qn

    if not isinstance(url, str) or not (url.lower().startswith(LINK_SCHEMES)):
        raise invalid(f"`{what}.link` must be an http, https, mailto or tel link")
    if len(url) > 2000:
        raise invalid(f"`{what}.link` is too long")
    rid = para.part.relate_to(url, RT.HYPERLINK, is_external=True)
    h = OxmlElement("w:hyperlink")
    h.set(qn("r:id"), rid)
    h.set(qn("w:history"), "1")
    para._p.append(h)
    from docx.text.run import Run

    r = OxmlElement("w:r")
    h.append(r)
    run = Run(r, para)
    run.text = text
    fmt_run(ctx, run, {"underline": True, "color": "0563C1", **{k: v for k, v in spec.items() if k not in ("text", "link")}}, what)
    return run


def add_runs(ctx, para, content, what="runs"):
    """Fill a paragraph from a string or a list of strings / run objects."""
    if isinstance(content, str):
        content = [content]
    if not isinstance(content, list):
        raise invalid(f"`{what}` must be a string or a list of runs")
    for i, item in enumerate(content):
        w = f"{what}[{i}]"
        if isinstance(item, str):
            ctx.text(item)
            para.add_run(item)
            continue
        if not isinstance(item, dict):
            raise invalid(f"`{w}` must be a string or a run object")
        check_options(item, RUN_KEYS)
        text = item.get("text", "")
        if not isinstance(text, str):
            raise invalid(f"`{w}.text` must be a string")
        ctx.text(text)
        if item.get("link") is not None:
            add_link(ctx, para, text or item["link"], item["link"], item, w)
            continue
        run = para.add_run(text)
        if item.get("break") is not None:
            from docx.enum.text import WD_BREAK

            run.add_break({"line": WD_BREAK.LINE, "page": WD_BREAK.PAGE, "column": WD_BREAK.COLUMN}[common.check_choice(item["break"], f"{w}.break", ("line", "page", "column"))])
        if item.get("tab"):
            run.add_tab()
        fmt_run(ctx, run, item, w)


def fmt_para(ctx, para, spec, what):
    from docx.shared import Pt

    pf = para.paragraph_format
    if spec.get("style") is not None:
        para.style = style_by_name(ctx, spec["style"], "paragraph", f"{what}.style")
    if spec.get("alignment") is not None:
        from docx.enum.text import WD_ALIGN_PARAGRAPH

        a = common.check_choice(spec["alignment"], f"{what}.alignment", tuple(ALIGN))
        pf.alignment = {"left": WD_ALIGN_PARAGRAPH.LEFT, "center": WD_ALIGN_PARAGRAPH.CENTER, "right": WD_ALIGN_PARAGRAPH.RIGHT, "justify": WD_ALIGN_PARAGRAPH.JUSTIFY}[a]
    for key, attr in (("space_before", "space_before"), ("space_after", "space_after")):
        if spec.get(key) is not None:
            setattr(pf, attr, Pt(common.opt_num(spec, key, minimum=0, maximum=1000)))
    if spec.get("line_spacing") is not None:
        v = spec["line_spacing"]
        if isinstance(v, dict):
            check_options(v, {"pt"})
            pf.line_spacing = Pt(common.opt_num(v, "pt", minimum=1, maximum=1000))
        else:
            pf.line_spacing = common.opt_num(spec, "line_spacing", minimum=0.1, maximum=20)
    for key in ("left_indent", "right_indent", "first_line_indent"):
        if spec.get(key) is not None:
            setattr(pf, key, st.docx_length(spec[key], f"{what}.{key}"))
    for key in ("keep_with_next", "keep_together", "page_break_before"):
        if spec.get(key) is not None:
            setattr(pf, key, opt_bool(spec, key))


def new_paragraph(ctx, spec, what, default_style=None):
    check_options(spec, PARA_KEYS | {"op", "type", "text", "runs", "where"})
    if "text" in spec and "runs" in spec:
        raise invalid(f"`{what}` has both `text` and `runs`")
    ctx.block()
    para = ctx.doc.add_paragraph()
    sp = dict(spec)
    if default_style and "style" not in sp:
        sp["style"] = default_style
    fmt_para(ctx, para, sp, what)
    content = spec.get("runs", spec.get("text", ""))
    add_runs(ctx, para, content, what + ".runs")
    place(ctx, para._p, spec.get("where"))
    return para


# ------------------------------------------------------------------------------ edit operations

def e_add_paragraph(ctx, e):
    new_paragraph(ctx, e, "paragraph")
    ctx.count("paragraphs_added")


def e_add_heading(ctx, e):
    check_options(e, {"op", "type", "text", "runs", "level", "where", "style", "alignment"})
    level = opt_int(e, "level", 1, minimum=0, maximum=9)
    style = e.get("style") or ("Title" if level == 0 else f"Heading {level}")
    new_paragraph(ctx, {k: v for k, v in e.items() if k not in ("level",)}, "heading", style)
    ctx.count("headings_added")


def e_add_list(ctx, e):
    check_options(e, {"op", "type", "items", "kind", "ordered", "style", "where", "level"})
    items = opt_list(e, "items", max_items=1000)
    if not items:
        raise invalid("`items` needs at least one entry")
    level = opt_int(e, "level", 1, minimum=1, maximum=3)
    if e.get("kind") is not None and e.get("ordered") is not None:
        raise invalid("give `kind` or `ordered`, not both")
    if e.get("kind") is not None:
        kind = common.check_choice(e["kind"], "kind", ("bullet", "number"))
    else:
        kind = "number" if opt_bool(e, "ordered", False) else "bullet"
    style = ("List Bullet" if kind == "bullet" else "List Number") + ("" if level == 1 else f" {level}")
    if e.get("style") is not None:
        style = check_str(e["style"], "style", max_len=100)
        style_by_name(ctx, style, "paragraph", "style")
    anchor = e.get("where")
    last = None
    for i, item in enumerate(items):
        spec = {"style": style, "where": anchor if last is None else {"after": _index_of(ctx, last)}}
        spec["runs" if isinstance(item, list) else "text"] = item
        para = new_paragraph(ctx, spec, f"items[{i}]")
        last = para._p
    ctx.count("list_items_added", len(items))


def _index_of(ctx, el):
    return body_blocks(ctx.doc).index(el)


def e_add_page_break(ctx, e):
    check_options(e, {"op", "type", "where"})
    from docx.enum.text import WD_BREAK

    ctx.block()
    p = ctx.doc.add_paragraph()
    p.add_run().add_break(WD_BREAK.PAGE)
    place(ctx, p._p, e.get("where"))


def fill_cell(ctx, cell, value, what):
    if isinstance(value, dict) and set(value) - {"text", "runs", "alignment", "bold", "italic", "color", "fill", "style", "size", "colspan", "rowspan"}:
        raise invalid(f"`{what}` has an unknown field")
    spec = value if isinstance(value, dict) else {"text": "" if value is None else str(value)}
    para = cell.paragraphs[0]
    for r in list(para.runs):
        r._r.getparent().remove(r._r)
    content = spec.get("runs", spec.get("text", ""))
    if isinstance(content, str):
        content = [{"text": content, **{k: spec[k] for k in ("bold", "italic", "color", "size") if k in spec}}]
    add_runs(ctx, para, content, what)
    if spec.get("alignment") is not None or spec.get("style") is not None:
        fmt_para(ctx, para, {k: spec[k] for k in ("alignment", "style") if k in spec}, what)
    if spec.get("fill") is not None:
        shade(cell, spec["fill"], what + ".fill")


def shade(cell, colour, what):
    from docx.oxml import OxmlElement
    from docx.oxml.ns import qn

    c = st.colour(colour, what)
    tcPr = cell._tc.get_or_add_tcPr()
    for old in tcPr.findall(qn("w:shd")):
        tcPr.remove(old)
    if c is not None:
        shd = OxmlElement("w:shd")
        shd.set(qn("w:val"), "clear")
        shd.set(qn("w:color"), "auto")
        shd.set(qn("w:fill"), c)
        tcPr.append(shd)


def e_add_table(ctx, e):
    check_options(e, {"op", "type", "rows", "header", "style", "widths", "merges", "where", "alignment", "autofit", "header_fill", "header_color"}, ("rows",))
    rows = e["rows"]
    if not isinstance(rows, list) or not rows or any(not isinstance(r, list) for r in rows):
        raise invalid("`rows` must be a non-empty list of rows, each a list of cell values")
    if len(rows) > ctx.max_rows:
        raise limit(f"a table may have at most {ctx.max_rows} rows")
    ctx.tables_added += 1
    if ctx.tables_added > ctx.max_tables:
        raise limit(f"at most {ctx.max_tables} tables per call")
    ncols = max(len(r) for r in rows)
    if ncols < 1 or ncols > 63:
        raise invalid("a table needs between 1 and 63 columns")
    ctx.block()
    table = ctx.doc.add_table(rows=len(rows), cols=ncols)
    table.style = style_by_name(ctx, e.get("style", "Table Grid"), "table", "style")
    if opt_bool(e, "autofit", True) is False:
        table.autofit = False
    for i, row in enumerate(rows):
        for j, v in enumerate(row):
            fill_cell(ctx, table.cell(i, j), v, f"rows[{i}][{j}]")
    if opt_bool(e, "header", True) and len(rows) > 0:
        for j in range(len(rows[0])):
            for r in table.cell(0, j).paragraphs[0].runs:
                r.bold = True
        if e.get("header_fill") is not None:
            for j in range(ncols):
                shade(table.cell(0, j), e["header_fill"], "header_fill")
        if e.get("header_color") is not None:
            from docx.shared import RGBColor

            for j in range(ncols):
                for r in table.cell(0, j).paragraphs[0].runs:
                    r.font.color.rgb = RGBColor.from_string(st.colour(e["header_color"], "header_color"))
        _repeat_header(table.rows[0])
    if e.get("widths") is not None:
        w = opt_list(e, "widths", max_items=ncols)
        for j, width in enumerate(w):
            for r in table.rows:
                r.cells[j].width = st.docx_length(width, f"widths[{j}]")
    for m in opt_list(e, "merges", [], max_items=500, item_type=dict):
        check_options(m, {"from", "to"}, ("from", "to"))
        a, b = m["from"], m["to"]
        try:
            table.cell(a[0], a[1]).merge(table.cell(b[0], b[1]))
        except Exception:  # noqa: BLE001
            raise invalid("`merges` must give [row, column] pairs inside the table")
    if e.get("alignment") is not None:
        from docx.enum.table import WD_TABLE_ALIGNMENT

        table.alignment = {"left": WD_TABLE_ALIGNMENT.LEFT, "center": WD_TABLE_ALIGNMENT.CENTER, "right": WD_TABLE_ALIGNMENT.RIGHT}[common.check_choice(e["alignment"], "alignment", ("left", "center", "right"))]
    place(ctx, table._tbl, e.get("where"))
    ctx.count("tables_added")


def _repeat_header(row):
    from docx.oxml import OxmlElement
    from docx.oxml.ns import qn

    trPr = row._tr.get_or_add_trPr()
    el = OxmlElement("w:tblHeader")
    el.set(qn("w:val"), "true")
    trPr.append(el)


def e_add_image(ctx, e):
    check_options(e, {"op", "type", "image", "width", "height", "alignment", "where", "caption"}, ("image",))
    ctx.images_added += 1
    if ctx.images_added > ctx.max_images:
        raise limit(f"at most {ctx.max_images} images may be added")
    data = ctx.assets.resolve(e["image"], "image")
    check_image(data)
    ctx.block()
    para = ctx.doc.add_paragraph()
    kw = {}
    if e.get("width") is not None:
        kw["width"] = st.docx_length(e["width"], "width")
    if e.get("height") is not None:
        kw["height"] = st.docx_length(e["height"], "height")
    para.add_run().add_picture(io.BytesIO(data), **kw)
    if e.get("alignment") is not None:
        fmt_para(ctx, para, {"alignment": e["alignment"]}, "image")
    place(ctx, para._p, e.get("where"))
    if e.get("caption"):
        cap = ctx.doc.add_paragraph(check_str(e["caption"], "caption", max_len=1000))
        try:
            cap.style = ctx.doc.styles["Caption"]
        except KeyError:
            pass
        para._p.addnext(cap._p)
    ctx.count("images_added")


def check_image(data):
    from PIL import Image as PILImage

    try:
        PILImage.MAX_IMAGE_PIXELS = 50_000_000
        with PILImage.open(io.BytesIO(data)) as im:
            fmt = im.format
            if im.size[0] * im.size[1] > 50_000_000:
                raise limit("an image has more than 50 megapixels")
            im.verify()
    except common.Fail:
        raise
    except Exception:  # noqa: BLE001
        raise invalid("an image asset is not a readable PNG, JPEG, GIF or BMP image")
    if fmt not in ("PNG", "JPEG", "GIF", "BMP"):
        raise invalid(f"an image asset is {fmt}; PNG, JPEG, GIF and BMP are supported")


def e_add_section(ctx, e):
    check_options(e, {"op", "type", "start", "orientation", "page_width", "page_height", "margins"})
    from docx.enum.section import WD_SECTION

    kind = {"new_page": WD_SECTION.NEW_PAGE, "continuous": WD_SECTION.CONTINUOUS, "even_page": WD_SECTION.EVEN_PAGE, "odd_page": WD_SECTION.ODD_PAGE}[common.check_choice(e.get("start", "new_page"), "start", ("new_page", "continuous", "even_page", "odd_page"))]
    sec = ctx.doc.add_section(kind)
    setup_section(ctx, sec, e, "section")
    ctx.count("sections_added")


def setup_section(ctx, sec, e, what):
    from docx.enum.section import WD_ORIENT

    if e.get("orientation") is not None:
        o = common.check_choice(e["orientation"], f"{what}.orientation", ("portrait", "landscape"))
        want = WD_ORIENT.LANDSCAPE if o == "landscape" else WD_ORIENT.PORTRAIT
        if sec.orientation != want:
            sec.orientation = want
            if e.get("page_width") is None and e.get("page_height") is None:
                sec.page_width, sec.page_height = sec.page_height, sec.page_width
    for key, attr in (("page_width", "page_width"), ("page_height", "page_height")):
        if e.get(key) is not None:
            setattr(sec, attr, st.docx_length(e[key], f"{what}.{key}"))
    if e.get("margins") is not None:
        m = e["margins"]
        check_options(m, {"left", "right", "top", "bottom", "header", "footer", "gutter"})
        for k, v in m.items():
            setattr(sec, {"left": "left_margin", "right": "right_margin", "top": "top_margin", "bottom": "bottom_margin",
                          "header": "header_distance", "footer": "footer_distance", "gutter": "gutter"}[k], st.docx_length(v, f"{what}.margins.{k}"))
    if e.get("different_first_page") is not None:
        sec.different_first_page_header_footer = opt_bool(e, "different_first_page")


def e_section_setup(ctx, e):
    check_options(e, {"op", "type", "section", "orientation", "page_width", "page_height", "margins", "different_first_page", "even_odd"})
    secs = ctx.doc.sections
    i = opt_int(e, "section", 0, minimum=0, maximum=len(secs) - 1)
    setup_section(ctx, secs[i], e, "section")
    if e.get("even_odd") is not None:
        ctx.doc.settings.odd_and_even_pages_header_footer = opt_bool(e, "even_odd")


def _field(par, instr):
    from docx.oxml import OxmlElement
    from docx.oxml.ns import qn

    def run(child):
        r = OxmlElement("w:r")
        r.append(child)
        par._p.append(r)

    b = OxmlElement("w:fldChar"); b.set(qn("w:fldCharType"), "begin"); run(b)
    t = OxmlElement("w:instrText"); t.set(qn("xml:space"), "preserve"); t.text = f" {instr} "; run(t)
    s = OxmlElement("w:fldChar"); s.set(qn("w:fldCharType"), "separate"); run(s)
    r = OxmlElement("w:r"); tt = OxmlElement("w:t"); tt.text = "1"; r.append(tt); par._p.append(r)
    en = OxmlElement("w:fldChar"); en.set(qn("w:fldCharType"), "end"); run(en)


def hf_paragraph(ctx, part_el, text, spec, what):
    """A header/footer paragraph; `{page}` and `{pages}` become live fields."""
    para = part_el.add_paragraph()
    ctx.text(text)
    pieces = re.split(r"(\{page\}|\{pages\})", text)
    for piece in pieces:
        if piece == "{page}":
            _field(para, "PAGE")
        elif piece == "{pages}":
            _field(para, "NUMPAGES")
        elif piece:
            para.add_run(piece)
    fmt_para(ctx, para, {k: v for k, v in spec.items() if k in ("alignment", "style", "space_after")}, what)
    for r in para.runs:
        fmt_run(ctx, r, {k: v for k, v in spec.items() if k in ("bold", "italic", "size", "color", "font")}, what)
    return para


def e_header_footer(ctx, e):
    check_options(e, {"op", "type", "section", "kind", "variant", "text", "paragraphs", "link_to_previous", "alignment", "bold", "italic", "size", "color", "font", "clear"}, ("kind",))
    secs = ctx.doc.sections
    sec = secs[opt_int(e, "section", 0, minimum=0, maximum=len(secs) - 1)]
    kind = common.check_choice(e["kind"], "kind", ("header", "footer"))
    variant = common.check_choice(e.get("variant", "primary"), "variant", ("primary", "first", "even"))
    if variant == "first":
        sec.different_first_page_header_footer = True
    if variant == "even":
        ctx.doc.settings.odd_and_even_pages_header_footer = True
    attr = {"primary": "", "first": "first_page_", "even": "even_page_"}[variant] + kind
    part = getattr(sec, attr)
    if e.get("link_to_previous") is not None:
        part.is_linked_to_previous = opt_bool(e, "link_to_previous")
        if part.is_linked_to_previous:
            return
    part.is_linked_to_previous = False
    if opt_bool(e, "clear", True) and (e.get("text") is not None or e.get("paragraphs") is not None):
        for p in list(part.paragraphs):
            p._p.getparent().remove(p._p)
    paras = e.get("paragraphs")
    if e.get("text") is not None:
        paras = [{"text": e["text"], **{k: e[k] for k in ("alignment", "bold", "italic", "size", "color", "font") if k in e}}]
    for i, item in enumerate(paras or []):
        item = {"text": item} if isinstance(item, str) else item
        hf_paragraph(ctx, part, check_str(item.get("text", ""), f"paragraphs[{i}].text", allow_empty=True, max_len=5000), item, f"paragraphs[{i}]")
    if not part.paragraphs:
        part.add_paragraph()
    ctx.count("headers_footers_set")


def e_properties(ctx, e):
    check_options(e, {"op", "type", "title", "subject", "author", "keywords", "comments", "category", "last_modified_by", "language",
                      "content_status", "created", "modified", "revision", "identifier"})
    cp = ctx.doc.core_properties
    for k, v in e.items():
        if k in ("op", "type"):
            continue
        if k in ("created", "modified"):
            try:
                setattr(cp, k, dt.datetime.fromisoformat(v))
            except Exception:  # noqa: BLE001
                raise invalid(f"`{k}` must be an ISO 8601 datetime")
        elif k == "revision":
            cp.revision = opt_int(e, k, minimum=1, maximum=100000)
        else:
            ctx.text(check_str(v, k, allow_empty=True, max_len=2000))
            setattr(cp, k, v)
    ctx.count("properties_set")


def e_set_style(ctx, e):
    from docx.shared import Pt, RGBColor

    check_options(e, {"op", "type", "style", "kind", "base", "font", "paragraph", "create"}, ("style",))
    name = check_str(e["style"], "style", max_len=255)
    kind = common.check_choice(e.get("kind", "paragraph"), "kind", ("paragraph", "character"))
    try:
        s = ctx.doc.styles[name]
    except KeyError:
        if not e.get("create"):
            raise invalid(f"no style `{common.clip(name, 60)}`; pass `create: true` to add it")
        from docx.enum.style import WD_STYLE_TYPE

        s = ctx.doc.styles.add_style(name, WD_STYLE_TYPE.PARAGRAPH if kind == "paragraph" else WD_STYLE_TYPE.CHARACTER)
    if e.get("base") is not None:
        s.base_style = style_by_name(ctx, e["base"], kind, "base")
    f = e.get("font")
    if f is not None:
        check_options(f, {"name", "size", "bold", "italic", "color", "underline"})
        if f.get("name"):
            s.font.name = check_str(f["name"], "font.name", max_len=64)
        if f.get("size") is not None:
            s.font.size = Pt(common.opt_num(f, "size", minimum=1, maximum=400))
        for k in ("bold", "italic", "underline"):
            if f.get(k) is not None:
                setattr(s.font, k, opt_bool(f, k))
        if f.get("color") is not None:
            s.font.color.rgb = RGBColor.from_string(st.colour(f["color"], "font.color"))
    p = e.get("paragraph")
    if p is not None and kind == "paragraph":
        check_options(p, PARA_KEYS - {"style"})
        pf = s.paragraph_format
        class _P:  # reuse fmt_para on a style's paragraph format
            paragraph_format = pf
            style = None
        fmt_para(ctx, _P, p, "paragraph")
    ctx.count("styles_set")


def iter_paragraphs(el):
    """Every w:p under an element: tables, content controls and text boxes included."""
    return list(el.iter(W("w:p")))


def e_set_paragraph(ctx, e):
    from docx.text.paragraph import Paragraph

    check_options(e, PARA_KEYS | {"op", "type", "block", "index", "text", "runs"})
    sel = e.get("block", e.get("index"))
    if sel is None:
        raise invalid("`block` is required")
    el = resolve_block(ctx, sel)
    if el.tag != W("w:p"):
        raise invalid("`block` is not a paragraph")
    para = Paragraph(el, ctx.doc._body)
    if "text" in e or "runs" in e:
        for child in list(el):
            if child.tag != W("w:pPr"):
                el.remove(child)
        add_runs(ctx, para, e.get("runs", e.get("text", "")), "runs")
    fmt_para(ctx, para, e, "paragraph")
    ctx.count("paragraphs_changed")


def e_delete_block(ctx, e):
    check_options(e, {"op", "type", "block"}, ("block",))
    el = resolve_block(ctx, e["block"])
    if el.tag == W("w:p") and el.find(f"./{W('w:pPr')}/{W('w:sectPr')}") is not None:
        raise invalid("this paragraph ends a section; delete the section break through `section_setup` instead")
    el.getparent().remove(el)
    ctx.count("blocks_deleted")


def e_move_block(ctx, e):
    check_options(e, {"op", "type", "block", "where"}, ("block", "where"))
    el = resolve_block(ctx, e["block"])
    where = e["where"]
    if isinstance(where, dict) and (where.get("after") is not None or where.get("before") is not None):
        target = resolve_block(ctx, where.get("after", where.get("before")), "where")
        if target is el:
            raise invalid("a block cannot move relative to itself")
        el.getparent().remove(el)
        (target.addnext if "after" in where else target.addprevious)(el)
    elif where in ("start", "end"):
        body = ctx.doc.element.body
        el.getparent().remove(el)
        if where == "start":
            body.insert(0, el)
        else:
            sect = body.find(W("w:sectPr"))
            (sect.addprevious(el) if sect is not None else body.append(el))
    else:
        raise invalid("`where` must be \"start\", \"end\", {\"after\": block} or {\"before\": block}")
    ctx.count("blocks_moved")


def table_arg(ctx, e, key="table"):
    """A table by position among the body's tables (0 = the first), by block index into the
    result of `tables.list` with `{"index": n}`, or by a selector object like any block."""
    from docx.table import Table

    sel = e.get(key)
    if isinstance(sel, int) and not isinstance(sel, bool) and 0 <= sel < len(ctx.doc.tables):
        return ctx.doc.tables[sel]
    if isinstance(sel, dict):
        sel = dict(sel)
        if sel.get("index") is not None and sel.get("kind") is None:
            sel["kind"] = "table"
    el = resolve_block(ctx, sel, key)
    if el.tag != W("w:tbl"):
        raise invalid(f"`{key}` is not a table")
    return Table(el, ctx.doc._body)


def e_set_cell(ctx, e):
    check_options(e, {"op", "type", "table", "row", "column", "value", "fill"}, ("table", "row", "column", "value"))
    t = table_arg(ctx, e)
    try:
        cell = t.cell(opt_int(e, "row", required=True, minimum=0), opt_int(e, "column", required=True, minimum=0))
    except IndexError:
        raise invalid("`row`/`column` is outside the table")
    fill_cell(ctx, cell, e["value"], "value")
    if e.get("fill") is not None:
        shade(cell, e["fill"], "fill")
    ctx.count("cells_set")


def e_add_table_row(ctx, e):
    check_options(e, {"op", "type", "table", "values", "at"}, ("table", "values"))
    t = table_arg(ctx, e)
    if len(t.rows) >= ctx.max_rows:
        raise limit(f"a table may have at most {ctx.max_rows} rows")
    vals = opt_list(e, "values", max_items=63)
    row = t.add_row()
    for j, v in enumerate(vals[: len(row.cells)]):
        fill_cell(ctx, row.cells[j], v, f"values[{j}]")
    if e.get("at") is not None:
        at = opt_int(e, "at", minimum=0, maximum=len(t.rows) - 1)
        t._tbl.remove(row._tr)
        t._tbl.insert(list(t._tbl).index(t.rows[at]._tr), row._tr) if at < len(t.rows) else t._tbl.append(row._tr)
    ctx.count("rows_added")


def e_delete_table_row(ctx, e):
    check_options(e, {"op", "type", "table", "row"}, ("table", "row"))
    t = table_arg(ctx, e)
    r = opt_int(e, "row", required=True, minimum=0, maximum=len(t.rows) - 1)
    t._tbl.remove(t.rows[r]._tr)
    ctx.count("rows_deleted")


def e_replace_text(ctx, e):
    check_options(e, {"op", "type", "find", "replace", "scope", "match_case", "count", "style"}, ("find", "replace"))
    find = check_str(e["find"], "find", max_len=1000)
    repl = check_str(e["replace"], "replace", allow_empty=True, max_len=100000)
    scope = common.check_choice(e.get("scope", "all"), "scope", ("body", "headers", "footers", "all"))
    n = replace_everywhere(ctx, find, repl, scope, opt_bool(e, "match_case", True), opt_int(e, "count", None, minimum=1), e.get("style"))
    ctx.count("replacements", n)
    if n == 0:
        warn(ctx.warnings, "no_match", f"`{common.clip(find, 60)}` was not found")


def scopes(ctx, scope):
    roots = []
    if scope in ("body", "all"):
        roots.append(ctx.doc.element.body)
    if scope in ("headers", "footers", "all"):
        seen = set()
        for sec in ctx.doc.sections:
            parts = []
            if scope in ("headers", "all"):
                parts += [sec.header, sec.first_page_header, sec.even_page_header]
            if scope in ("footers", "all"):
                parts += [sec.footer, sec.first_page_footer, sec.even_page_footer]
            for p in parts:
                if p.is_linked_to_previous:
                    continue
                el = p._element
                if id(el) not in seen:
                    seen.add(id(el))
                    roots.append(el)
    return roots


def para_text_nodes(p):
    """The w:t nodes of a paragraph's live runs (deleted tracked text excluded), in order."""
    return [t for t in p.iter(W("w:t")) if not _in(t, W("w:del"))]


def _in(el, tag):
    a = el.getparent()
    while a is not None:
        if a.tag == tag:
            return True
        a = a.getparent()
    return False


def replace_in_paragraph(p, pattern, make, limit_n=None):
    return common.replace_in_nodes(para_text_nodes(p), pattern, make, limit_n)


def replace_everywhere(ctx, find, repl, scope, match_case, count, style=None):
    pat = re.compile(re.escape(find), 0 if match_case else re.I)
    total = 0
    for root in scopes(ctx, scope):
        for p in iter_paragraphs(root):
            left = None if count is None else count - total
            if left is not None and left <= 0:
                return total
            ctx.text(repl)
            total += replace_in_paragraph(p, pat, lambda m: repl, left)
    return total


def e_comment(ctx, e):
    check_options(e, {"op", "type", "block", "text", "author", "initials"}, ("block", "text"))
    from docx.text.paragraph import Paragraph

    el = resolve_block(ctx, e["block"])
    if el.tag != W("w:p"):
        raise invalid("`block` is not a paragraph")
    para = Paragraph(el, ctx.doc._body)
    if not para.runs:
        raise invalid("the paragraph has no text to comment on")
    ctx.text(e["text"])
    ctx.doc.add_comment(para.runs, text=check_str(e["text"], "text", max_len=5000), author=opt_str(e, "author", "Author", max_len=100), initials=opt_str(e, "initials", None, max_len=10))
    ctx.count("comments_added")


EDITS = {
    "add_paragraph": e_add_paragraph, "add_heading": e_add_heading, "add_list": e_add_list, "add_table": e_add_table,
    "add_image": e_add_image, "add_page_break": e_add_page_break, "add_section": e_add_section, "section_setup": e_section_setup,
    "header_footer": e_header_footer, "properties": e_properties, "set_style": e_set_style, "set_paragraph": e_set_paragraph,
    "delete_block": e_delete_block, "move_block": e_move_block, "set_cell": e_set_cell, "add_table_row": e_add_table_row,
    "delete_table_row": e_delete_table_row, "replace_text": e_replace_text, "comment": e_comment,
}
BLOCK_TYPES = {"paragraph": "add_paragraph", "heading": "add_heading", "list": "add_list", "table": "add_table", "image": "add_image",
               "page_break": "add_page_break", "section": "add_section"}


def apply_edits(ctx, edits):
    if not isinstance(edits, list):
        raise invalid("`edits` must be a list of edit objects")
    if len(edits) > ctx.max_ops:
        raise limit(f"at most {ctx.max_ops} edits per call")
    for i, e in enumerate(edits):
        if not isinstance(e, dict) or not isinstance(e.get("op"), str):
            raise invalid(f"edits[{i}] must be an object with an `op`")
        fn = EDITS.get(e["op"])
        if fn is None:
            raise invalid(f"edits[{i}]: unknown op `{common.clip(e['op'], 40)}`; known: {', '.join(sorted(EDITS))}")
        run_one(ctx, fn, e, f"edits[{i}] ({e['op']})")


def run_one(ctx, fn, e, label):
    try:
        fn(ctx, e)
    except common.Fail as f:
        if f.code in ("invalid_options", "limit_exceeded"):
            raise common.Fail(f.code, f"{label}: {f.message}")
        raise
    except (ValueError, TypeError, KeyError, AttributeError, IndexError) as ex:
        raise invalid(f"{label} could not be applied: {common.clip(ex, 160)}")


# ------------------------------------------------------------------------------ create / edit / fill

def create(req):
    import docx

    o = req.options
    check_options(o, {"blocks", "edits", "properties", "page", "styles", "default_font", "header", "footer", "assets"})
    doc = docx.Document()
    ctx = Ctx(req, doc)
    # python-docx's template starts with one empty paragraph: none. Remove it so blocks start the document.
    first = next(iter(doc.element.body.iterchildren()), None)
    if first is not None and first.tag == W("w:p") and not block_text(first):
        doc.element.body.remove(first)
    if o.get("default_font") is not None:
        e_set_style(ctx, {"style": "Normal", "font": o["default_font"]})
    for s in opt_list(o, "styles", [], max_items=100, item_type=dict):
        e_set_style(ctx, {"create": True, **s})
    if o.get("page") is not None:
        setup_section(ctx, doc.sections[0], opt_obj(o, "page"), "page")
    if o.get("properties") is not None:
        e_properties(ctx, {"op": "properties", **o["properties"]})
    for kind in ("header", "footer"):
        if o.get(kind) is not None:
            spec = o[kind]
            e_header_footer(ctx, {"kind": kind, **({"text": spec} if isinstance(spec, str) else spec)})
    blocks = opt_list(o, "blocks", [], max_items=ctx.max_blocks)
    for i, b in enumerate(blocks):
        if isinstance(b, str):
            b = {"type": "paragraph", "text": b}
        if not isinstance(b, dict) or b.get("type") not in BLOCK_TYPES:
            raise invalid(f"blocks[{i}] must be a string or an object with `type`: {', '.join(BLOCK_TYPES)}")
        spec = {k: v for k, v in b.items() if k != "type"}
        spec["op"] = BLOCK_TYPES[b["type"]]
        spec["type"] = b["type"]
        run_one(ctx, EDITS[spec["op"]], spec, f"blocks[{i}] ({b['type']})")
    apply_edits(ctx, opt_list(o, "edits", [], max_items=ctx.max_ops))
    if not doc.core_properties.author or doc.core_properties.author == "python-docx":
        doc.core_properties.author = "Document extension"
    return common.document_result(save(ctx), DOCX, meta_of(ctx))


def edit(req):
    o = req.options
    check_options(o, {"edits", "document", "assets", "allow_loss", "properties"})
    data = common.one_document(req, o)
    doc = load(req, data)
    ctx = Ctx(req, doc, data)
    ooxml.check_signature_warning(data, ctx.warnings, "document")
    if o.get("properties") is not None:
        e_properties(ctx, {"op": "properties", **o["properties"]})
    apply_edits(ctx, opt_list(o, "edits", [], max_items=ctx.max_ops))
    return common.document_result(save(ctx), DOCX, meta_of(ctx))


def lookup(values, path):
    cur = values
    for part in path.split("."):
        if isinstance(cur, dict) and part in cur:
            cur = cur[part]
        elif isinstance(cur, list) and part.isdigit() and int(part) < len(cur):
            cur = cur[int(part)]
        else:
            raise KeyError(path)
    return cur


def fill(req):
    o = req.options
    check_options(o, {"values", "missing", "scope", "repeat", "edits", "document", "assets", "allow_loss", "properties"})
    data = common.one_document(req, o)
    doc = load(req, data)
    ctx = Ctx(req, doc, data)
    ooxml.check_signature_warning(data, ctx.warnings, "document")
    values = opt_obj(o, "values", {})
    missing = common.check_choice(o.get("missing", "error"), "missing", ("error", "keep", "empty"))
    scope = common.check_choice(o.get("scope", "all"), "scope", ("body", "headers", "footers", "all"))
    for i, rep in enumerate(opt_list(o, "repeat", [], max_items=50, item_type=dict)):
        repeat_table_rows(ctx, rep, i)
    miss, filled = set(), [0]

    def make(m):
        key = m.group(1).strip()
        try:
            v = lookup(values, key)
        except KeyError:
            miss.add(key)
            if missing == "keep":
                return m.group(0)
            return ""
        filled[0] += 1
        if isinstance(v, dict) and "image" in v:
            return lambda node, v=v: insert_picture(ctx, node, v)
        if isinstance(v, (dict, list)):
            raise invalid(f"placeholder `{key}` is a structure; use a dotted path to a single value")
        s = "" if v is None else (str(v).lower() if isinstance(v, bool) else str(v))
        ctx.text(s)
        return s

    pat = PLACEHOLDER
    for root in scopes(ctx, scope):
        for p in iter_paragraphs(root):
            text = "".join(t.text or "" for t in para_text_nodes(p))
            if "{{" in text:
                replace_in_paragraph(p, pat, make)
    if scope in ("all", "body"):
        check_other_parts(ctx)
    if miss and missing == "error":
        raise invalid("no value for placeholder(s): " + ", ".join(sorted(miss)[:20]) + "; supply them in `values` or set `missing` to `keep` or `empty`")
    if miss:
        warn(ctx.warnings, "placeholders_unfilled", f"{len(miss)} placeholder(s) without a value were {'left as written' if missing == 'keep' else 'emptied'}: {', '.join(sorted(miss)[:20])}")
    ctx.count("placeholders_filled", filled[0])
    if o.get("properties") is not None:
        e_properties(ctx, {"op": "properties", **o["properties"]})
    apply_edits(ctx, opt_list(o, "edits", [], max_items=ctx.max_ops))
    return common.document_result(save(ctx), DOCX, meta_of(ctx))


def check_other_parts(ctx):
    """Footnotes, endnotes and comments are carried through untouched; say so if they hold placeholders."""
    for part in ctx.doc.part.package.iter_parts():
        name = str(part.partname)
        if name in ("/word/footnotes.xml", "/word/endnotes.xml", "/word/comments.xml"):
            blob = getattr(part, "blob", b"") or b""
            if b"{{" in blob:
                warn(ctx.warnings, "placeholder_not_filled", f"{name.rsplit('/', 1)[1]} holds placeholders; they are not filled")


def insert_picture(ctx, node, spec):
    from docx.text.run import Run

    check_options(spec, {"image", "width", "height"})
    ctx.images_added += 1
    if ctx.images_added > ctx.max_images:
        raise limit(f"at most {ctx.max_images} images may be added")
    data = ctx.assets.resolve(spec["image"], "image")
    check_image(data)
    r = node.getparent()
    run = Run(r, None)
    kw = {}
    if spec.get("width") is not None:
        kw["width"] = st.docx_length(spec["width"], "width")
    if spec.get("height") is not None:
        kw["height"] = st.docx_length(spec["height"], "height")
    pic_run = ctx.doc.add_paragraph().add_run()
    pic_run.add_picture(io.BytesIO(data), **kw)
    pic = pic_run._r
    pic.getparent().getparent().remove(pic.getparent())
    r.addnext(pic)
    ctx.count("images_added")


def repeat_table_rows(ctx, rep, i):
    from docx.table import Table

    check_options(rep, {"table", "row", "key", "items"}, ("table", "key", "items"))
    t = table_arg(ctx, {"table": rep["table"]})
    key = check_str(rep["key"], "key", max_len=100)
    items = opt_list(rep, "items", max_items=ctx.max_rows, item_type=dict)
    ri = opt_int(rep, "row", len(t.rows) - 1, minimum=0, maximum=len(t.rows) - 1)
    tmpl = t.rows[ri]._tr
    anchor = tmpl
    for n, item in enumerate(items):
        new = copy.deepcopy(tmpl)
        anchor.addnext(new)
        anchor = new
        for p in new.iter(W("w:p")):
            def make(m, item=item, n=n):
                k = m.group(1).strip()
                if not k.startswith(key + "."):
                    return m.group(0)
                try:
                    v = lookup({key: item}, k)
                except KeyError:
                    raise invalid(f"repeat[{i}].items[{n}] has no value for `{k}`")
                ctx.text(str(v))
                return "" if v is None else str(v)
            replace_in_paragraph(p, PLACEHOLDER, make)
    tmpl.getparent().remove(tmpl)
    ctx.count("rows_repeated", len(items))


# ------------------------------------------------------------------------------ inspection

def jv(v):
    if isinstance(v, (dt.datetime, dt.date)):
        return v.isoformat()
    return v


def para_info(ctx, el, index, full=False):
    from docx.text.paragraph import Paragraph

    p = Paragraph(el, ctx.doc._body)
    text = p.text
    out = {"index": index, "kind": "paragraph", "style": p.style.name if p.style is not None else None,
           "text": text if full else common.clip(text, 300)}
    pf = p.paragraph_format
    if pf.alignment is not None:
        out["alignment"] = str(pf.alignment).split(".")[-1].split(" ")[0].lower()
    if el.find(f".//{W('w:drawing')}") is not None:
        out["has_image"] = True
    if el.find(f"./{W('w:pPr')}/{W('w:sectPr')}") is not None:
        out["ends_section"] = True
    if full:
        sp = {}
        for k in ("space_before", "space_after", "left_indent", "first_line_indent", "line_spacing"):
            v = getattr(pf, k)
            if v is not None:
                sp[k] = round(v.pt, 2) if hasattr(v, "pt") else v
        if sp:
            out["spacing"] = sp
        out["runs"] = [run_info(r) for r in p.runs][:200]
    return out


def run_info(r):
    out = {"text": r.text}
    f = r.font
    for k in ("bold", "italic", "underline", "strike"):
        v = getattr(f, k)
        if v:
            out[k] = v if not isinstance(v, bool) else True
    if f.name:
        out["font"] = f.name
    if f.size:
        out["size"] = f.size.pt
    try:
        if f.color is not None and f.color.type is not None and f.color.rgb is not None:
            out["color"] = "#" + str(f.color.rgb)
    except Exception:  # noqa: BLE001
        pass
    if r.style is not None and r.style.name != "Default Paragraph Font":
        out["style"] = r.style.name
    return out


def table_info(ctx, el, index, full=False):
    from docx.table import Table

    t = Table(el, ctx.doc._body)
    rows = []
    cap = 200 if not full else 5000
    for ri, row in enumerate(t.rows):
        if ri >= cap:
            break
        cells, seen = [], set()
        for cell in row.cells:
            if id(cell._tc) in seen:
                continue
            seen.add(id(cell._tc))
            c = {"text": cell.text if full else common.clip(cell.text, 200)}
            span = cell._tc.grid_span
            if span > 1:
                c["colspan"] = span
            if cell._tc.vMerge:
                c["vmerge"] = cell._tc.vMerge
            if cell.width is not None:
                c["width_pt"] = round(cell.width.pt, 1)
            cells.append(c)
        rows.append({"cells": cells})
    return {"index": index, "kind": "table", "style": t.style.name if t.style is not None else None,
            "rows": len(t.rows), "columns": len(t.columns), "table_rows": rows, "truncated": len(t.rows) > cap}


def sections_info(doc):
    out = []
    for i, s in enumerate(doc.sections):
        item = {"index": i, "start": str(s.start_type).split(".")[-1].split(" ")[0].lower(),
                "orientation": str(s.orientation).split(".")[-1].split(" ")[0].lower(),
                "page_width_pt": round(s.page_width.pt, 1) if s.page_width else None,
                "page_height_pt": round(s.page_height.pt, 1) if s.page_height else None,
                "margins_pt": {k: round(getattr(s, v).pt, 1) if getattr(s, v) is not None else None for k, v in
                               (("left", "left_margin"), ("right", "right_margin"), ("top", "top_margin"), ("bottom", "bottom_margin"))},
                "different_first_page": s.different_first_page_header_footer}
        for kind in ("header", "footer"):
            part = getattr(s, kind)
            item[kind] = {"linked_to_previous": part.is_linked_to_previous,
                          "text": "\n".join(p.text for p in part.paragraphs) if not part.is_linked_to_previous else None}
            if s.different_first_page_header_footer:
                fp = getattr(s, "first_page_" + kind)
                item[kind]["first_page_text"] = "\n".join(p.text for p in fp.paragraphs) if not fp.is_linked_to_previous else None
        out.append(item)
    return out


def inspect(req):
    o = req.options
    check_options(o, {"document", "blocks"})
    data = common.one_document(req, o)
    doc = load(req, data)
    ctx = Ctx(req, doc, data)
    warnings = ctx.warnings
    ooxml.check_signature_warning(data, warnings, "document")
    names = ooxml.read_names(data)
    body = doc.element.body
    blocks = body_blocks(doc)
    cp = doc.core_properties
    styles = {"paragraph": [], "character": [], "table": []}
    from docx.enum.style import WD_STYLE_TYPE

    for s in doc.styles:
        k = {WD_STYLE_TYPE.PARAGRAPH: "paragraph", WD_STYLE_TYPE.CHARACTER: "character", WD_STYLE_TYPE.TABLE: "table"}.get(s.type)
        if k:
            styles[k].append(s.name)
    info = []
    for i, el in enumerate(blocks[:2000]):
        if el.tag == W("w:p"):
            info.append(para_info(ctx, el, i))
        elif el.tag == W("w:tbl"):
            t = table_info(ctx, el, i)
            info.append({k: t[k] for k in ("index", "kind", "style", "rows", "columns")})
        else:
            info.append({"index": i, "kind": "content_control", "text": common.clip(block_text(el), 300)})
    flags = {"tracked_changes": bool(body.xpath(".//w:ins | .//w:del")), "comments": any(n == "word/comments.xml" for n in names),
             "footnotes": any(n == "word/footnotes.xml" for n in names), "macros": False,
             "content_controls": len(body.xpath(".//w:sdt")), "fields": len(body.xpath(".//w:fldSimple | .//w:instrText")),
             "text_boxes": len(body.xpath(".//w:txbxContent"))}
    if flags["tracked_changes"]:
        warn(warnings, "tracked_changes", "the document has tracked changes; text operations see only the live text and leave the revision marks in place")
    result = {"format": "docx", "block_count": len(blocks), "blocks": info, "truncated": len(blocks) > 2000,
              "paragraph_count": len(doc.paragraphs), "table_count": len(doc.tables), "image_count": len(doc.inline_shapes),
              "sections": sections_info(doc), "styles": styles, "features": flags,
              "properties": {k: jv(getattr(cp, k)) for k in ("title", "subject", "author", "keywords", "comments", "category", "last_modified_by",
                                                              "language", "content_status", "created", "modified", "revision") if getattr(cp, k) not in (None, "")},
              "engine": "python-docx", "engine_version": __import__("docx").__version__ if hasattr(__import__("docx"), "__version__") else "1.2.0"}
    return common.json_result(result, warnings)


def paragraphs_list(req):
    o = req.options
    check_options(o, {"document", "contains", "style", "offset", "limit", "include_runs"})
    data = common.one_document(req, o)
    doc = load(req, data)
    ctx = Ctx(req, doc, data)
    off, cap = opt_int(o, "offset", 0, minimum=0), opt_int(o, "limit", 200, minimum=1, maximum=1000)
    full = opt_bool(o, "include_runs", False)
    out, seen, total = [], 0, 0
    from docx.text.paragraph import Paragraph

    for i, el in enumerate(body_blocks(doc)):
        if el.tag != W("w:p"):
            continue
        if o.get("contains") is not None and o["contains"] not in block_text(el):
            continue
        if o.get("style") is not None and Paragraph(el, doc._body).style.name != o["style"]:
            continue
        total += 1
        if total <= off:
            continue
        if len(out) < cap:
            out.append(para_info(ctx, el, i, full))
    return common.json_result({"paragraphs": out, "total_matches": total, "offset": off, "limit": cap, "has_more": total > off + len(out)}, ctx.warnings)


def tables_list(req):
    o = req.options
    check_options(o, {"document", "contains", "offset", "limit"})
    data = common.one_document(req, o)
    doc = load(req, data)
    ctx = Ctx(req, doc, data)
    off, cap = opt_int(o, "offset", 0, minimum=0), opt_int(o, "limit", 20, minimum=1, maximum=200)
    out, total = [], 0
    for i, el in enumerate(body_blocks(doc)):
        if el.tag != W("w:tbl"):
            continue
        if o.get("contains") is not None and o["contains"] not in block_text(el):
            continue
        total += 1
        if total <= off:
            continue
        if len(out) < cap:
            out.append(table_info(ctx, el, i, True))
    return common.json_result({"tables": out, "total_matches": total, "offset": off, "limit": cap, "has_more": total > off + len(out)}, ctx.warnings)


def run(req):
    op = req.operation
    return {"document.inspect": inspect, "paragraphs.list": paragraphs_list, "tables.list": tables_list,
            "document.create": create, "document.edit": edit, "template.fill": fill}.get(op, _none)(req)


def _none(req):
    raise common.unsupported("no such operation")
