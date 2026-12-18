"""python-pptx operations (D101): PPTX inspection, creation, editing and template filling.

python-pptx edits the package's XML in place, so slide content it does not model (animations,
transitions, SmartArt, embedded objects, custom XML) is carried through untouched. Macros are
refused, nothing is executed or fetched, and a signature that an edit invalidates is reported."""

import copy
import datetime as dt
import io
import re

from . import common, ooxml, style as st
from .common import check_options, check_str, invalid, limit, malformed, opt_bool, opt_int, opt_list, opt_obj, opt_str, warn

PPTX = "application/vnd.openxmlformats-officedocument.presentationml.presentation"
PLACEHOLDER = re.compile(r"\{\{\s*([A-Za-z0-9_.\- ]{1,100}?)\s*\}\}")
A_T = "{http://schemas.openxmlformats.org/drawingml/2006/main}t"
EMU_PT = 12700


class Ctx:
    def __init__(self, req, prs, data=None):
        self.req = req
        self.prs = prs
        self.original = data
        self.assets = common.Assets(req)
        self.warnings = []
        self.summary = {}
        lim = req.limits
        self.max_ops = int(lim.get("max_operations", 2000))
        self.max_slides = int(lim.get("max_slides", 500))
        self.max_shapes = int(lim.get("max_shapes", 50_000))
        self.max_tables = int(lim.get("max_tables", 200))
        self.max_rows = int(lim.get("max_table_rows", 1000))
        self.max_images = int(lim.get("max_images", 200))
        self.max_text = int(lim.get("max_text_chars", 4 * 1024 * 1024))
        self.max_points = int(lim.get("max_series_points", 50_000))
        self.text_chars = self.images = self.tables = self.shapes = 0
        self.removed_parts = set()

    def count(self, key, n=1):
        self.summary[key] = self.summary.get(key, 0) + n

    def text(self, s):
        self.text_chars += len(s)
        if self.text_chars > self.max_text:
            raise limit("the call supplies more text than the registered limit")

    def shape_added(self):
        self.shapes += 1
        if self.shapes > self.max_shapes:
            raise limit(f"at most {self.max_shapes} shapes per call")


def load(req, data):
    from pptx import Presentation

    if data[:8] == b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1":
        raise common.encrypted("the presentation is encrypted or in a legacy format; only unencrypted PPTX is supported")
    common.scan_package(data, req.limits, "presentation")
    names = ooxml.read_names(data)
    if "ppt/presentation.xml" not in names:
        raise malformed("the file is a package but not a PPTX presentation")
    ooxml.refuse_macros(data, "presentation")
    try:
        return Presentation(io.BytesIO(data))
    except Exception as e:  # noqa: BLE001
        raise malformed(f"the presentation could not be read: {common.clip(e, 160)}")


def save(ctx):
    buf = io.BytesIO()
    try:
        ctx.prs.save(buf)
    except Exception as e:  # noqa: BLE001
        raise invalid(f"the presentation could not be written: {common.clip(e, 160)}")
    out = buf.getvalue()
    common.check_output_size(out, ctx.req.limits)
    if ctx.original is not None:
        ooxml.enforce_fidelity(ctx.original, out, ctx.req.options, ctx.warnings, what="presentation", ignore=("digital signatures", "chart style parts"), ignore_parts=ctx.removed_parts)
        if ooxml.signatures(ctx.original):
            if not ctx.req.options.get("allow_loss", False):
                raise common.lossy("the presentation is digitally signed and any edit invalidates the signature; pass `allow_loss: true` to produce a copy whose signature is no longer valid")
            warn(ctx.warnings, "signature_invalidated", "the presentation's digital signature is no longer valid after this edit")
    return out


def meta_of(ctx):
    m = {}
    if ctx.warnings:
        m["warnings"] = ctx.warnings[:50]
    if ctx.summary:
        m["summary"] = ctx.summary
    return m or None


def L(value, what, default=None):
    """A length in EMU from points (number) or {"value", "unit"}."""
    from pptx.util import Emu

    v = st.pptx_length(value, what, default=default)
    return v if v is None else Emu(int(v))


# ------------------------------------------------------------------------------ lookup

def slide_arg(ctx, sel, what="slide"):
    slides = ctx.prs.slides
    if isinstance(sel, int) and not isinstance(sel, bool):
        if not 0 <= sel < len(slides):
            raise invalid(f"`{what}` {sel} is out of range (the presentation has {len(slides)} slides)")
        return slides[sel]
    if isinstance(sel, dict):
        check_options(sel, {"contains", "title", "occurrence"})
        occ, n = opt_int(sel, "occurrence", 1, minimum=1), 0
        for s in slides:
            texts = " ".join(sh.text_frame.text for sh in s.shapes if sh.has_text_frame)
            title = s.shapes.title.text_frame.text if s.shapes.title is not None else ""
            if sel.get("contains") is not None and sel["contains"] not in texts:
                continue
            if sel.get("title") is not None and sel["title"] != title:
                continue
            n += 1
            if n == occ:
                return s
        raise invalid(f"`{what}`: no slide matches {common.clip(str(sel), 80)}")
    raise invalid(f"`{what}` must be a slide index or {{\"contains\"|\"title\": text}}")


def layout_arg(ctx, sel):
    layouts = ctx.prs.slide_layouts
    if isinstance(sel, int) and not isinstance(sel, bool):
        if 0 <= sel < len(layouts):
            return layouts[sel]
        raise invalid(f"`layout` {sel} is out of range ({len(layouts)} layouts)")
    if isinstance(sel, str):
        for lay in layouts:
            if lay.name == sel:
                return lay
        raise invalid(f"no layout named `{common.clip(sel, 60)}`; this presentation has: {', '.join(l.name for l in layouts)}")
    raise invalid("`layout` must be a layout name or index")


def all_shapes(shapes):
    for sh in shapes:
        yield sh
        if sh.shape_type is not None and sh.shape_type == 6:  # group
            yield from all_shapes(sh.shapes)


def shape_arg(ctx, slide, sel, what="shape"):
    shapes = list(slide.shapes)
    if isinstance(sel, int) and not isinstance(sel, bool):
        if 0 <= sel < len(shapes):
            return shapes[sel]
        raise invalid(f"`{what}` {sel} is out of range (the slide has {len(shapes)} shapes)")
    if isinstance(sel, str):
        for sh in all_shapes(slide.shapes):
            if sh.name == sel:
                return sh
        low = sel.lower()
        for sh in slide.placeholders:
            t = placeholder_kind(sh)
            if t == low:
                return sh
        raise invalid(f"`{what}`: no shape named `{common.clip(sel, 60)}`")
    if isinstance(sel, dict) and set(sel) == {"id"}:
        for sh in all_shapes(slide.shapes):
            if sh.shape_id == sel["id"]:
                return sh
        raise invalid(f"`{what}`: no shape with that id")
    raise invalid(f"`{what}` must be a shape name, index, {{\"id\": n}}, or \"title\"/\"body\"/\"subtitle\"")


def placeholder_kind(sh):
    from pptx.enum.shapes import PP_PLACEHOLDER as P

    try:
        t = sh.placeholder_format.type
    except Exception:  # noqa: BLE001
        return None
    if t in (P.TITLE, P.CENTER_TITLE, P.VERTICAL_TITLE):
        return "title"
    if t == P.SUBTITLE:
        return "subtitle"
    if t in (P.BODY, P.OBJECT, P.VERTICAL_BODY):
        return "body"
    if t == P.PICTURE:
        return "picture"
    if t == P.TABLE:
        return "table"
    if t == P.CHART:
        return "chart"
    return str(t).split(".")[-1].split(" ")[0].lower()


def placeholder_arg(slide, key):
    """A slide placeholder by idx (int / numeric string), kind (`title`, `body`, `subtitle`) or name."""
    phs = list(slide.placeholders)
    if isinstance(key, int) or (isinstance(key, str) and key.isdigit()):
        for p in phs:
            if p.placeholder_format.idx == int(key):
                return p
    elif isinstance(key, str):
        low = key.lower()
        for p in phs:
            if p.name == key:
                return p
        for p in phs:
            if placeholder_kind(p) == low:
                return p
    raise invalid(f"the slide has no placeholder `{common.clip(str(key), 40)}`; its placeholders are: " +
                  ", ".join(f"{p.placeholder_format.idx}:{placeholder_kind(p)}" for p in phs))


# ------------------------------------------------------------------------------ text

PARA_KEYS = {"text", "runs", "level", "alignment", "bullet", "space_before", "space_after", "line_spacing"}
RUN_KEYS = {"text", "bold", "italic", "underline", "size", "color", "font", "link"}


def style_run(ctx, run, spec, what):
    from pptx.dml.color import RGBColor
    from pptx.util import Pt

    f = run.font
    for k in ("bold", "italic", "underline"):
        if spec.get(k) is not None:
            setattr(f, k, opt_bool(spec, k))
    if spec.get("size") is not None:
        f.size = Pt(common.opt_num(spec, "size", minimum=1, maximum=400))
    if spec.get("font") is not None:
        f.name = check_str(spec["font"], f"{what}.font", max_len=64)
    if spec.get("color") is not None:
        c = st.colour(spec["color"], f"{what}.color")
        if c is not None:
            f.color.rgb = RGBColor.from_string(c)
    if spec.get("link") is not None:
        url = spec["link"]
        if not isinstance(url, str) or not url.lower().startswith(("http://", "https://", "mailto:")):
            raise invalid(f"`{what}.link` must be an http, https or mailto link")
        run.hyperlink.address = url


def set_paragraphs(ctx, tf, paragraphs, what, defaults=None):
    """Replace a text frame's content with paragraphs (strings, or objects with text/runs/level...)."""
    from pptx.enum.text import PP_ALIGN
    from pptx.util import Pt

    if isinstance(paragraphs, str):
        paragraphs = paragraphs.split("\n")
    if not isinstance(paragraphs, list):
        raise invalid(f"`{what}` must be text or a list of paragraphs")
    tf.clear()
    first = True
    for i, p in enumerate(paragraphs):
        w = f"{what}[{i}]"
        spec = {"text": p} if isinstance(p, str) else p
        if not isinstance(spec, dict):
            raise invalid(f"`{w}` must be a string or an object")
        check_options(spec, PARA_KEYS | RUN_KEYS)
        para = tf.paragraphs[0] if first else tf.add_paragraph()
        first = False
        runs = spec.get("runs", [{"text": spec.get("text", ""), **{k: spec[k] for k in RUN_KEYS - {"text"} if k in spec}}])
        for j, r in enumerate(runs):
            r = {"text": r} if isinstance(r, str) else r
            check_options(r, RUN_KEYS)
            if not isinstance(r.get("text", ""), str):
                raise invalid(f"`{w}.runs[{j}].text` must be a string")
            ctx.text(r.get("text", ""))
            run = para.add_run()
            run.text = r.get("text", "")
            style_run(ctx, run, {**(defaults or {}), **r}, f"{w}.runs[{j}]")
        if spec.get("level") is not None:
            para.level = opt_int(spec, "level", minimum=0, maximum=8)
        if spec.get("alignment") is not None:
            para.alignment = {"left": PP_ALIGN.LEFT, "center": PP_ALIGN.CENTER, "right": PP_ALIGN.RIGHT, "justify": PP_ALIGN.JUSTIFY}[common.check_choice(spec["alignment"], f"{w}.alignment", ("left", "center", "right", "justify"))]
        if spec.get("space_before") is not None:
            para.space_before = Pt(common.opt_num(spec, "space_before", minimum=0, maximum=1000))
        if spec.get("space_after") is not None:
            para.space_after = Pt(common.opt_num(spec, "space_after", minimum=0, maximum=1000))
        if spec.get("line_spacing") is not None:
            para.line_spacing = common.opt_num(spec, "line_spacing", minimum=0.1, maximum=20)


def set_shape_text(ctx, shape, value, what):
    if not shape.has_text_frame:
        raise invalid(f"`{what}`: this shape has no text")
    if isinstance(value, dict) and "paragraphs" in value:
        check_options(value, {"paragraphs", "font", "size", "color", "bold", "italic", "wrap", "autofit", "vertical_anchor"})
        set_paragraphs(ctx, shape.text_frame, value["paragraphs"], what + ".paragraphs", {k: value[k] for k in ("font", "size", "color", "bold", "italic") if k in value})
        text_frame_opts(shape.text_frame, value, what)
    else:
        set_paragraphs(ctx, shape.text_frame, value, what)


def text_frame_opts(tf, spec, what):
    from pptx.enum.text import MSO_ANCHOR, MSO_AUTO_SIZE

    if spec.get("wrap") is not None:
        tf.word_wrap = opt_bool(spec, "wrap")
    if spec.get("autofit") is not None:
        tf.auto_size = {"none": MSO_AUTO_SIZE.NONE, "shape": MSO_AUTO_SIZE.SHAPE_TO_FIT_TEXT, "text": MSO_AUTO_SIZE.TEXT_TO_FIT_SHAPE}[common.check_choice(spec["autofit"], f"{what}.autofit", ("none", "shape", "text"))]
    if spec.get("vertical_anchor") is not None:
        tf.vertical_anchor = {"top": MSO_ANCHOR.TOP, "middle": MSO_ANCHOR.MIDDLE, "bottom": MSO_ANCHOR.BOTTOM}[common.check_choice(spec["vertical_anchor"], f"{what}.vertical_anchor", ("top", "middle", "bottom"))]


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
    if fmt not in ("PNG", "JPEG", "GIF", "BMP", "TIFF"):
        raise invalid(f"an image asset is {fmt}; PNG, JPEG, GIF, BMP and TIFF are supported")


def fill_table(ctx, table, rows, what, header=True):
    from pptx.util import Pt

    for i, row in enumerate(rows):
        for j, v in enumerate(row):
            if j >= len(table.columns):
                break
            cell = table.cell(i, j)
            spec = v if isinstance(v, dict) else {"text": "" if v is None else str(v)}
            check_options(spec, {"text", "runs", "bold", "italic", "color", "size", "alignment", "fill"})
            paras = [{"runs": spec["runs"]}] if "runs" in spec else [{"text": spec.get("text", ""), **{k: spec[k] for k in ("bold", "italic", "color", "size", "alignment") if k in spec}}]
            set_paragraphs(ctx, cell.text_frame, paras, f"{what}[{i}][{j}]")
            if spec.get("fill") is not None:
                from pptx.dml.color import RGBColor

                c = st.colour(spec["fill"], f"{what}[{i}][{j}].fill")
                if c is not None:
                    cell.fill.solid()
                    cell.fill.fore_color.rgb = RGBColor.from_string(c)
    table.first_row = header


def add_picture(ctx, slide_shapes, ref, geom, what):
    ctx.images += 1
    if ctx.images > ctx.max_images:
        raise limit(f"at most {ctx.max_images} images may be added")
    data = ctx.assets.resolve(ref, "image")
    check_image(data)
    ctx.shape_added()
    return slide_shapes.add_picture(io.BytesIO(data), *geom)


def geometry(ctx, e, slide, what, default=(40, 40, 400, 300)):
    left = L(e.get("left", default[0]), what + ".left")
    top = L(e.get("top", default[1]), what + ".top")
    width = L(e.get("width", default[2]), what + ".width") if e.get("width") is not None or default[2] is not None else None
    height = L(e.get("height", default[3]), what + ".height") if e.get("height") is not None or default[3] is not None else None
    return left, top, width, height


GEOM = {"left", "top", "width", "height"}


# ------------------------------------------------------------------------------ edits

def fill_placeholder(ctx, slide, ph, value, what):
    if isinstance(value, dict) and "image" in value:
        check_options(value, {"image"})
        if not hasattr(ph, "insert_picture"):
            raise invalid(f"`{what}`: this placeholder does not take a picture")
        ctx.images += 1
        data = ctx.assets.resolve(value["image"], "image")
        check_image(data)
        ph.insert_picture(io.BytesIO(data))
    elif isinstance(value, dict) and "table" in value:
        check_options(value, {"table", "header"})
        if not hasattr(ph, "insert_table"):
            raise invalid(f"`{what}`: this placeholder does not take a table")
        rows = value["table"]
        gf = ph.insert_table(rows=len(rows), cols=max(len(r) for r in rows))
        fill_table(ctx, gf.table, rows, what, opt_bool(value, "header", True))
    else:
        set_shape_text(ctx, ph, value, what)


def e_add_slide(ctx, e):
    check_options(e, {"op", "layout", "where", "placeholders", "title", "body", "notes", "background", "name"})
    if len(ctx.prs.slides) >= ctx.max_slides:
        raise limit(f"a presentation holds at most {ctx.max_slides} slides here")
    layout = layout_arg(ctx, e.get("layout", 1 if len(ctx.prs.slide_layouts) > 1 else 0))
    slide = ctx.prs.slides.add_slide(layout)
    phs = dict(opt_obj(e, "placeholders", {}))
    if e.get("title") is not None:
        phs.setdefault("title", e["title"])
    if e.get("body") is not None:
        phs.setdefault("body", e["body"])
    for key, val in phs.items():
        fill_placeholder(ctx, slide, placeholder_arg(slide, key), val, f"placeholders.{key}")
    # An empty layout placeholder left on the slide shows prompt text in the editor: drop unfilled ones.
    for ph in list(slide.placeholders):
        if ph.has_text_frame and not ph.text_frame.text and placeholder_kind(ph) in ("title", "body", "subtitle") and not any(
                str(ph.placeholder_format.idx) == str(k) or placeholder_kind(ph) == str(k) for k in phs):
            if not e.get("keep_empty_placeholders"):
                ph._element.getparent().remove(ph._element)
    if e.get("notes") is not None:
        e_set_notes(ctx, {"slide": len(ctx.prs.slides) - 1, "text": e["notes"]})
    if e.get("background") is not None:
        e_set_background(ctx, {"slide": len(ctx.prs.slides) - 1, "color": e["background"]})
    if e.get("where") is not None:
        move_slide(ctx, len(ctx.prs.slides) - 1, e["where"])
    ctx.count("slides_added")


def move_slide(ctx, idx, to):
    lst = ctx.prs.slides._sldIdLst
    items = list(lst)
    el = items[idx]
    if isinstance(to, dict):
        check_options(to, {"after", "before"})
        if len(to) != 1:
            raise invalid("`where` takes one of `after` or `before`")
        key = "after" if "after" in to else "before"
        target = list(lst)[ctx.prs.slides.index(slide_arg(ctx, to[key], "where"))]
        lst.remove(el)
        pos = list(lst).index(target) + (1 if key == "after" else 0)
        lst.insert(pos, el)
    elif to in ("start", "end"):
        lst.remove(el)
        lst.insert(0 if to == "start" else len(lst), el)
    elif isinstance(to, int) and not isinstance(to, bool):
        if not 0 <= to < len(items):
            raise invalid("the target position is outside the presentation")
        lst.remove(el)
        lst.insert(to, el)
    else:
        raise invalid("`where` must be a position, \"start\", \"end\", {\"after\": slide} or {\"before\": slide}")


def e_move_slide(ctx, e):
    check_options(e, {"op", "slide", "to"}, ("slide", "to"))
    s = slide_arg(ctx, e["slide"])
    move_slide(ctx, ctx.prs.slides.index(s), e["to"])
    ctx.count("slides_moved")


def e_delete_slide(ctx, e):
    check_options(e, {"op", "slide"}, ("slide",))
    s = slide_arg(ctx, e["slide"])
    lst = ctx.prs.slides._sldIdLst
    idx = ctx.prs.slides.index(s)
    sld = list(lst)[idx]
    # Parts only this slide used (its chart and the chart's embedded workbook) leave the package
    # with it; the fidelity guard is told so, the loss is the caller's own instruction.
    for rel in s.part.rels.values():
        if rel.is_external:
            continue
        target = rel.target_part
        if rel.reltype.endswith("/image"):
            continue
        ctx.removed_parts.add(str(target.partname).lstrip("/"))
        for inner in getattr(target, "rels", {}).values():
            if not inner.is_external:
                ctx.removed_parts.add(str(inner.target_part.partname).lstrip("/"))
    ctx.prs.part.drop_rel(sld.rId)
    lst.remove(sld)
    ctx.count("slides_deleted")


def clone_chart_part(ctx, source):
    """A fresh copy of a chart part, with its own embedded workbook, for a duplicated slide.
    Sharing one chart part between two slides would make editing one edit the other."""
    from pptx.opc.constants import RELATIONSHIP_TYPE as RT
    from pptx.parts.chart import ChartPart
    from pptx.parts.embeddedpackage import EmbeddedXlsxPart

    package = ctx.prs.part.package
    clone = ChartPart.load(package.next_partname(ChartPart.partname_template), source.content_type, package, source.blob)
    # The chart's relationships (in practice its embedded workbook) are copied too; the clone
    # gets its own workbook part, and its XML refers to the relationships by the same ids
    # because the relationships were added in the same order.
    for rId, rel in source.rels.items():
        if rel.is_external:
            new_id = clone.relate_to(rel.target_ref, rel.reltype, is_external=True)
        elif rel.reltype == RT.PACKAGE:
            fresh = EmbeddedXlsxPart.load(package.next_partname(EmbeddedXlsxPart.partname_template), EmbeddedXlsxPart.content_type, package, rel.target_part.blob)
            new_id = clone.relate_to(fresh, rel.reltype)
        elif rel.reltype == RT.IMAGE:
            new_id = clone.relate_to(rel.target_part, rel.reltype)
        else:
            raise common.lossy("this slide's chart relates to content that cannot be duplicated")
        if new_id != rId:
            _rewrite_rId(clone, rId, new_id)
    return clone


def _rewrite_rId(part, old, new):
    """Point the clone's XML at `new` wherever it named the source relationship `old`."""
    key = "{http://schemas.openxmlformats.org/officeDocument/2006/relationships}id"
    for node in part._element.iter():
        if node.attrib.get(key) == old:
            node.attrib[key] = new


def duplicate(ctx, src):
    from pptx.opc.constants import RELATIONSHIP_TYPE as RT

    new = ctx.prs.slides.add_slide(src.slide_layout)
    for sh in list(new.shapes):
        sh._element.getparent().remove(sh._element)
    rid_map = {}
    for rel in src.part.rels.values():
        if rel.reltype in (RT.SLIDE_LAYOUT, RT.NOTES_SLIDE):
            continue
        if rel.reltype == RT.IMAGE:
            rid_map[rel.rId] = new.part.relate_to(rel.target_part, RT.IMAGE)
        elif rel.is_external:
            rid_map[rel.rId] = new.part.relate_to(rel.target_ref, rel.reltype, is_external=True)
        elif rel.reltype == RT.CHART:
            rid_map[rel.rId] = new.part.relate_to(clone_chart_part(ctx, rel.target_part), RT.CHART)
        elif rel.reltype in (RT.OLE_OBJECT, RT.MEDIA, RT.VIDEO):
            raise common.lossy("this slide holds an embedded media or OLE object, which cannot be duplicated without sharing or losing it")
        else:
            rid_map[rel.rId] = new.part.relate_to(rel.target_part, rel.reltype)
    for el in src.shapes._spTree.iterchildren():
        if el.tag.endswith("}nvGrpSpPr") or el.tag.endswith("}grpSpPr"):
            continue
        c = copy.deepcopy(el)
        for node in c.iter():
            for attr in list(node.attrib):
                if attr.startswith("{http://schemas.openxmlformats.org/officeDocument/2006/relationships}") and node.attrib[attr] in rid_map:
                    node.attrib[attr] = rid_map[node.attrib[attr]]
        new.shapes._spTree.append(c)
    if src.has_notes_slide:
        new.notes_slide.notes_text_frame.text = src.notes_slide.notes_text_frame.text
    bg = src._element.cSld.find("{http://schemas.openxmlformats.org/presentationml/2006/main}bg")
    if bg is not None:
        new._element.cSld.insert(0, copy.deepcopy(bg))
    return new


def e_duplicate_slide(ctx, e):
    check_options(e, {"op", "slide", "where"}, ("slide",))
    if len(ctx.prs.slides) >= ctx.max_slides:
        raise limit(f"a presentation holds at most {ctx.max_slides} slides here")
    src = slide_arg(ctx, e["slide"])
    new = duplicate(ctx, src)
    move_slide(ctx, len(ctx.prs.slides) - 1, e["where"] if e.get("where") is not None else {"after": ctx.prs.slides.index(src)})
    ctx.count("slides_duplicated")
    return new


def e_set_text(ctx, e):
    check_options(e, {"op", "slide", "shape", "text"}, ("slide", "shape", "text"))
    s = slide_arg(ctx, e["slide"])
    set_shape_text(ctx, shape_arg(ctx, s, e["shape"]), e["text"], "text")
    ctx.count("texts_set")


def e_add_textbox(ctx, e):
    check_options(e, {"op", "slide", "text", "name"} | GEOM | {"font", "size", "color", "bold", "italic", "wrap", "autofit", "vertical_anchor", "fill"})
    s = slide_arg(ctx, e["slide"])
    ctx.shape_added()
    l, t, w, h = geometry(ctx, e, s, "textbox", (40, 40, 400, 60))
    tb = s.shapes.add_textbox(l, t, w, h)
    if e.get("name"):
        tb.name = check_str(e["name"], "name", max_len=100)
    val = e.get("text", "")
    set_shape_text(ctx, tb, {"paragraphs": val, **{k: e[k] for k in ("font", "size", "color", "bold", "italic", "wrap", "autofit", "vertical_anchor") if k in e}}, "text")
    if e.get("fill") is not None:
        fill_shape(tb, e["fill"], "fill")
    ctx.count("textboxes_added")


def fill_shape(shape, colour, what):
    from pptx.dml.color import RGBColor

    c = st.colour(colour, what)
    if c is None:
        shape.fill.background()
    else:
        shape.fill.solid()
        shape.fill.fore_color.rgb = RGBColor.from_string(c)


def line_shape(shape, spec, what):
    from pptx.dml.color import RGBColor
    from pptx.util import Pt

    check_options(spec, {"color", "width", "dash"})
    if spec.get("color") is not None:
        c = st.colour(spec["color"], what + ".color")
        if c is None:
            shape.line.fill.background()
        else:
            shape.line.color.rgb = RGBColor.from_string(c)
    if spec.get("width") is not None:
        shape.line.width = Pt(common.opt_num(spec, "width", minimum=0, maximum=100))


SHAPES = ["rectangle", "rounded_rectangle", "oval", "triangle", "diamond", "right_arrow", "left_arrow", "up_arrow", "down_arrow",
          "pentagon", "hexagon", "star", "chevron", "cloud", "heart", "lightning_bolt", "callout", "plus", "cube", "can"]


def e_add_shape(ctx, e):
    from pptx.enum.shapes import MSO_CONNECTOR, MSO_SHAPE

    check_options(e, {"op", "slide", "type", "name", "text", "fill", "line", "rotation", "x1", "y1", "x2", "y2"} | GEOM)
    s = slide_arg(ctx, e["slide"])
    kind = common.check_choice(e.get("type", "rectangle"), "type", tuple(SHAPES) + ("line",))
    ctx.shape_added()
    if kind == "line":
        for k in ("x1", "y1", "x2", "y2"):
            if e.get(k) is None:
                raise invalid(f"`{k}` is required for a line")
        sh = s.shapes.add_connector(MSO_CONNECTOR.STRAIGHT, L(e["x1"], "x1"), L(e["y1"], "y1"), L(e["x2"], "x2"), L(e["y2"], "y2"))
    else:
        mso = {"rectangle": MSO_SHAPE.RECTANGLE, "rounded_rectangle": MSO_SHAPE.ROUNDED_RECTANGLE, "oval": MSO_SHAPE.OVAL,
               "triangle": MSO_SHAPE.ISOSCELES_TRIANGLE, "diamond": MSO_SHAPE.DIAMOND, "right_arrow": MSO_SHAPE.RIGHT_ARROW,
               "left_arrow": MSO_SHAPE.LEFT_ARROW, "up_arrow": MSO_SHAPE.UP_ARROW, "down_arrow": MSO_SHAPE.DOWN_ARROW,
               "pentagon": MSO_SHAPE.REGULAR_PENTAGON, "hexagon": MSO_SHAPE.HEXAGON, "star": MSO_SHAPE.STAR_5_POINT,
               "chevron": MSO_SHAPE.CHEVRON, "cloud": MSO_SHAPE.CLOUD, "heart": MSO_SHAPE.HEART, "lightning_bolt": MSO_SHAPE.LIGHTNING_BOLT,
               "callout": MSO_SHAPE.RECTANGULAR_CALLOUT, "plus": MSO_SHAPE.CROSS, "cube": MSO_SHAPE.CUBE, "can": MSO_SHAPE.CAN}[kind]
        l, t, w, h = geometry(ctx, e, s, "shape", (80, 80, 160, 100))
        sh = s.shapes.add_shape(mso, l, t, w, h)
    if e.get("name"):
        sh.name = check_str(e["name"], "name", max_len=100)
    if e.get("fill") is not None and kind != "line":
        fill_shape(sh, e["fill"], "fill")
    if e.get("line") is not None:
        line_shape(sh, e["line"], "line")
    if e.get("rotation") is not None:
        sh.rotation = common.opt_num(e, "rotation", minimum=-360, maximum=360)
    if e.get("text") is not None and kind != "line":
        set_shape_text(ctx, sh, e["text"], "text")
    ctx.count("shapes_added")


def e_add_image(ctx, e):
    check_options(e, {"op", "slide", "image", "name"} | GEOM, ("slide", "image"))
    s = slide_arg(ctx, e["slide"])
    l, t, w, h = geometry(ctx, e, s, "image", (40, 40, None, None))
    pic = add_picture(ctx, s.shapes, e["image"], (l, t, w, h), "image")
    if e.get("name"):
        pic.name = check_str(e["name"], "name", max_len=100)
    ctx.count("images_added")


def e_add_table(ctx, e):
    check_options(e, {"op", "slide", "rows", "header", "name", "col_widths", "row_height", "font_size"} | GEOM, ("slide", "rows"))
    s = slide_arg(ctx, e["slide"])
    rows = e["rows"]
    if not isinstance(rows, list) or not rows or any(not isinstance(r, list) for r in rows):
        raise invalid("`rows` must be a non-empty list of rows")
    if len(rows) > ctx.max_rows:
        raise limit(f"a table may have at most {ctx.max_rows} rows")
    ctx.tables += 1
    if ctx.tables > ctx.max_tables:
        raise limit(f"at most {ctx.max_tables} tables per call")
    ctx.shape_added()
    ncols = max(len(r) for r in rows)
    if ncols > 40:
        raise invalid("a table may have at most 40 columns")
    l, t, w, h = geometry(ctx, e, s, "table", (40, 120, ctx.prs.slide_width / EMU_PT - 80, 40 * len(rows)))
    gf = s.shapes.add_table(len(rows), ncols, l, t, w, h)
    if e.get("name"):
        gf.name = check_str(e["name"], "name", max_len=100)
    fill_table(ctx, gf.table, rows, "rows", opt_bool(e, "header", True))
    if e.get("col_widths") is not None:
        for j, cw in enumerate(opt_list(e, "col_widths", max_items=ncols)):
            gf.table.columns[j].width = L(cw, f"col_widths[{j}]")
    if e.get("font_size") is not None:
        from pptx.util import Pt

        for r in gf.table.rows:
            for c in r.cells:
                for p in c.text_frame.paragraphs:
                    for run in p.runs:
                        run.font.size = Pt(common.opt_num(e, "font_size", minimum=1, maximum=200))
    ctx.count("tables_added")


def e_set_table_cell(ctx, e):
    check_options(e, {"op", "slide", "shape", "row", "column", "value"}, ("slide", "shape", "row", "column", "value"))
    s = slide_arg(ctx, e["slide"])
    sh = shape_arg(ctx, s, e["shape"])
    if not sh.has_table:
        raise invalid("`shape` is not a table")
    try:
        fill_table_cell = sh.table.cell(opt_int(e, "row", required=True, minimum=0), opt_int(e, "column", required=True, minimum=0))
    except IndexError:
        raise invalid("`row`/`column` is outside the table")
    spec = e["value"] if isinstance(e["value"], dict) else {"text": str(e["value"])}
    set_paragraphs(ctx, fill_table_cell.text_frame, [spec], "value")
    ctx.count("cells_set")


CHART_TYPES = {"bar": "BAR_CLUSTERED", "column": "COLUMN_CLUSTERED", "column_stacked": "COLUMN_STACKED", "bar_stacked": "BAR_STACKED",
               "line": "LINE", "line_markers": "LINE_MARKERS", "pie": "PIE", "doughnut": "DOUGHNUT", "area": "AREA",
               "scatter": "XY_SCATTER", "radar": "RADAR"}


def chart_data(ctx, e, what):
    from pptx.chart.data import CategoryChartData, XyChartData

    kind = common.check_choice(e.get("type", "column"), "type", tuple(CHART_TYPES))
    series = opt_list(e, "series", max_items=50, item_type=dict)
    if not series:
        raise invalid("`series` needs at least one series")
    points = 0
    if kind == "scatter":
        cd = XyChartData()
        for i, s in enumerate(series):
            check_options(s, {"name", "points"}, ("points",))
            ser = cd.add_series(str(s.get("name", f"Series {i + 1}")))
            for pt in s["points"]:
                if not (isinstance(pt, list) and len(pt) == 2 and all(common.is_number(v) for v in pt)):
                    raise invalid(f"{what}.series[{i}].points must be [x, y] number pairs")
                ser.add_data_point(*pt)
                points += 1
    else:
        cats = opt_list(e, "categories", max_items=ctx.max_points, item_type=(str, int, float))
        if not cats:
            raise invalid("`categories` is required")
        cd = CategoryChartData()
        cd.categories = [str(c) if isinstance(c, str) else c for c in cats]
        for i, s in enumerate(series):
            check_options(s, {"name", "values"}, ("values",))
            vals = s["values"]
            if not isinstance(vals, list) or len(vals) != len(cats) or not all(v is None or common.is_number(v) for v in vals):
                raise invalid(f"{what}.series[{i}].values must be {len(cats)} numbers (or null), one per category")
            cd.add_series(str(s.get("name", f"Series {i + 1}")), vals)
            points += len(vals)
    if points > ctx.max_points:
        raise limit(f"a chart may plot at most {ctx.max_points} points")
    return kind, cd


def e_add_chart(ctx, e):
    from pptx.enum.chart import XL_CHART_TYPE, XL_LEGEND_POSITION

    check_options(e, {"op", "slide", "type", "categories", "series", "title", "legend", "name", "data_labels"} | GEOM, ("slide", "series"))
    s = slide_arg(ctx, e["slide"])
    kind, cd = chart_data(ctx, e, "chart")
    ctx.shape_added()
    l, t, w, h = geometry(ctx, e, s, "chart", (40, 100, ctx.prs.slide_width / EMU_PT - 80, 340))
    gf = s.shapes.add_chart(getattr(XL_CHART_TYPE, CHART_TYPES[kind]), l, t, w, h, cd)
    chart = gf.chart
    if e.get("name"):
        gf.name = check_str(e["name"], "name", max_len=100)
    if e.get("title") is not None:
        chart.has_title = True
        chart.chart_title.text_frame.text = check_str(e["title"], "title", max_len=255)
    else:
        chart.has_title = False
    legend = e.get("legend", "bottom" if len(e["series"]) > 1 or kind in ("pie", "doughnut") else None)
    if legend in (None, False, "none"):
        chart.has_legend = False
    else:
        chart.has_legend = True
        chart.legend.position = {"bottom": XL_LEGEND_POSITION.BOTTOM, "right": XL_LEGEND_POSITION.RIGHT, "top": XL_LEGEND_POSITION.TOP, "left": XL_LEGEND_POSITION.LEFT}[common.check_choice(legend, "legend", ("bottom", "right", "top", "left"))]
        chart.legend.include_in_layout = False
    if e.get("data_labels"):
        chart.plots[0].has_data_labels = True
    ctx.count("charts_added")


def e_update_chart(ctx, e):
    check_options(e, {"op", "slide", "shape", "categories", "series"}, ("slide", "shape", "series"))
    s = slide_arg(ctx, e["slide"])
    sh = shape_arg(ctx, s, e["shape"])
    if not sh.has_chart:
        raise invalid("`shape` is not a chart")
    kind = "scatter" if "XY" in str(sh.chart.chart_type) else "column"
    _, cd = chart_data(ctx, {**e, "type": kind}, "chart")
    sh.chart.replace_data(cd)
    ctx.count("charts_updated")


def e_set_notes(ctx, e):
    check_options(e, {"op", "slide", "text"}, ("slide", "text"))
    s = slide_arg(ctx, e["slide"])
    ctx.text(e["text"] if isinstance(e["text"], str) else "")
    s.notes_slide.notes_text_frame.text = check_str(e["text"], "text", allow_empty=True, max_len=100000)
    ctx.count("notes_set")


def e_set_background(ctx, e):
    from pptx.dml.color import RGBColor

    check_options(e, {"op", "slide", "color"}, ("slide", "color"))
    s = slide_arg(ctx, e["slide"])
    c = st.colour(e["color"], "color")
    if c is None:
        raise invalid("`color` must be a colour")
    s.background.fill.solid()
    s.background.fill.fore_color.rgb = RGBColor.from_string(c)


def e_delete_shape(ctx, e):
    check_options(e, {"op", "slide", "shape"}, ("slide", "shape"))
    s = slide_arg(ctx, e["slide"])
    sh = shape_arg(ctx, s, e["shape"])
    sh._element.getparent().remove(sh._element)
    ctx.count("shapes_deleted")


def e_format_shape(ctx, e):
    check_options(e, {"op", "slide", "shape", "fill", "line", "rotation", "name", "text_style"} | GEOM, ("slide", "shape"))
    s = slide_arg(ctx, e["slide"])
    sh = shape_arg(ctx, s, e["shape"])
    for k in ("left", "top", "width", "height"):
        if e.get(k) is not None:
            setattr(sh, k, L(e[k], k))
    if e.get("fill") is not None:
        fill_shape(sh, e["fill"], "fill")
    if e.get("line") is not None:
        line_shape(sh, e["line"], "line")
    if e.get("rotation") is not None:
        sh.rotation = common.opt_num(e, "rotation", minimum=-360, maximum=360)
    if e.get("name"):
        sh.name = check_str(e["name"], "name", max_len=100)
    if e.get("text_style") is not None and sh.has_text_frame:
        for p in sh.text_frame.paragraphs:
            for r in p.runs:
                style_run(ctx, r, e["text_style"], "text_style")
    ctx.count("shapes_changed")


def e_replace_text(ctx, e):
    check_options(e, {"op", "find", "replace", "slide", "scope", "match_case"}, ("find", "replace"))
    find = check_str(e["find"], "find", max_len=1000)
    repl = check_str(e["replace"], "replace", allow_empty=True, max_len=100000)
    scope = common.check_choice(e.get("scope", "all"), "scope", ("slides", "notes", "all"))
    pat = re.compile(re.escape(find), 0 if opt_bool(e, "match_case", True) else re.I)
    slides = [slide_arg(ctx, e["slide"])] if e.get("slide") is not None else list(ctx.prs.slides)
    n = 0
    for s in slides:
        for tf_el in text_roots(s, scope):
            for p in tf_el.iter("{http://schemas.openxmlformats.org/drawingml/2006/main}p"):
                n += common.replace_in_nodes(list(p.iter(A_T)), pat, lambda m: repl)
    ctx.text(repl)
    ctx.count("replacements", n)
    if n == 0:
        warn(ctx.warnings, "no_match", f"`{common.clip(find, 60)}` was not found")


def text_roots(slide, scope):
    roots = []
    if scope in ("slides", "all"):
        roots.append(slide.shapes._spTree)
    if scope in ("notes", "all") and slide.has_notes_slide:
        roots.append(slide.notes_slide.shapes._spTree)
    return roots


def e_properties(ctx, e):
    check_options(e, {"op", "title", "subject", "author", "keywords", "comments", "category", "last_modified_by", "language", "content_status",
                      "created", "modified", "revision"})
    cp = ctx.prs.core_properties
    for k, v in e.items():
        if k == "op":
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


def e_slide_size(ctx, e):
    check_options(e, {"op", "size", "width", "height"})
    set_slide_size(ctx, e)


def set_slide_size(ctx, spec):
    from pptx.util import Emu

    prs = ctx.prs
    if spec.get("size") is not None:
        w, h = {"4:3": (9144000, 6858000), "16:9": (12192000, 6858000), "16:10": (10972800, 6858000)}[common.check_choice(spec["size"], "size", ("4:3", "16:9", "16:10"))]
    else:
        w, h = int(L(spec.get("width", prs.slide_width / EMU_PT), "width")), int(L(spec.get("height", prs.slide_height / EMU_PT), "height"))
    if not (914400 <= w <= 51206400 and 914400 <= h <= 51206400):
        raise invalid("the slide size must be between 1 and 56 inches on each side")
    ow, oh = prs.slide_width, prs.slide_height
    if (w, h) == (ow, oh):
        return
    fx, fy = w / ow, h / oh
    # rescale master and layout geometry so placeholders keep their relative place
    for owner in [prs.slide_master, *prs.slide_layouts, *prs.slides]:
        for sh in owner.shapes:
            try:
                if sh.left is not None:
                    sh.left, sh.width = Emu(int(sh.left * fx)), Emu(int(sh.width * fx))
                    sh.top, sh.height = Emu(int(sh.top * fy)), Emu(int(sh.height * fy))
            except Exception:  # noqa: BLE001
                pass
    prs.slide_width, prs.slide_height = Emu(w), Emu(h)


EDITS = {
    "add_slide": e_add_slide, "move_slide": e_move_slide, "delete_slide": e_delete_slide, "duplicate_slide": e_duplicate_slide,
    "set_text": e_set_text, "add_textbox": e_add_textbox, "add_shape": e_add_shape, "add_image": e_add_image, "add_table": e_add_table,
    "set_table_cell": e_set_table_cell, "add_chart": e_add_chart, "update_chart": e_update_chart, "set_notes": e_set_notes,
    "set_background": e_set_background, "delete_shape": e_delete_shape, "format_shape": e_format_shape, "replace_text": e_replace_text,
    "properties": e_properties, "slide_size": e_slide_size,
}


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
        try:
            fn(ctx, e)
        except common.Fail as f:
            if f.code in ("invalid_options", "limit_exceeded"):
                raise common.Fail(f.code, f"edits[{i}] ({e['op']}): {f.message}")
            raise
        except (ValueError, TypeError, KeyError, AttributeError, IndexError) as ex:
            raise invalid(f"edits[{i}] ({e['op']}) could not be applied: {common.clip(ex, 160)}")


# ------------------------------------------------------------------------------ create / edit / fill

def create(req):
    from pptx import Presentation

    o = req.options
    check_options(o, {"slide_size", "slides", "edits", "properties", "assets"})
    prs = Presentation()
    ctx = Ctx(req, prs)
    # drop the template's empty slide list (python-pptx's default has none)
    if o.get("slide_size") is not None:
        s = o["slide_size"]
        set_slide_size(ctx, s if isinstance(s, dict) else {"size": s})
    if o.get("properties") is not None:
        e_properties(ctx, {"op": "properties", **o["properties"]})
    slides = opt_list(o, "slides", [], max_items=ctx.max_slides, item_type=dict)
    for i, sl in enumerate(slides):
        spec = dict(sl)
        elems = spec.pop("elements", [])
        spec["op"] = "add_slide"
        try:
            e_add_slide(ctx, spec)
        except common.Fail as f:
            if f.code in ("invalid_options", "limit_exceeded"):
                raise common.Fail(f.code, f"slides[{i}]: {f.message}")
            raise
        idx = len(prs.slides) - 1
        for j, el in enumerate(opt_list({"elements": elems}, "elements", [], max_items=200, item_type=dict)):
            kind = el.get("type")
            fn = {"textbox": e_add_textbox, "shape": e_add_shape, "image": e_add_image, "table": e_add_table, "chart": e_add_chart}.get(kind)
            if fn is None:
                raise invalid(f"slides[{i}].elements[{j}].type must be one of: textbox, shape, image, table, chart")
            body = {k: v for k, v in el.items() if k != "type"}
            if kind == "chart" and "chart_type" in body:
                body["type"] = body.pop("chart_type")
            if kind == "shape":
                body["type"] = el.get("shape", el.get("kind", "rectangle"))
                body.pop("shape", None)
                body.pop("kind", None)
            try:
                fn(ctx, {**body, "slide": idx})
            except common.Fail as f:
                if f.code in ("invalid_options", "limit_exceeded"):
                    raise common.Fail(f.code, f"slides[{i}].elements[{j}]: {f.message}")
                raise
    apply_edits(ctx, opt_list(o, "edits", [], max_items=ctx.max_ops))
    if not prs.core_properties.author or prs.core_properties.author == "Steve Canny":
        prs.core_properties.author = "Document extension"
    return common.document_result(save(ctx), PPTX, meta_of(ctx))


def edit(req):
    o = req.options
    check_options(o, {"edits", "document", "assets", "allow_loss", "properties"})
    data = common.one_document(req, o)
    prs = load(req, data)
    ctx = Ctx(req, prs, data)
    ooxml.check_signature_warning(data, ctx.warnings, "presentation")
    if o.get("properties") is not None:
        e_properties(ctx, {"op": "properties", **o["properties"]})
    apply_edits(ctx, opt_list(o, "edits", [], max_items=ctx.max_ops))
    return common.document_result(save(ctx), PPTX, meta_of(ctx))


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


def fill_roots(ctx, values, missing, miss, roots, filled, image_ok=True):
    """Fill `{{key}}` placeholders in every a:p under the given roots."""
    def make(m):
        key = m.group(1).strip()
        try:
            v = lookup(values, key)
        except KeyError:
            miss.add(key)
            return m.group(0) if missing == "keep" else ""
        if isinstance(v, (dict, list)):
            raise invalid(f"placeholder `{key}` is a structure; use a dotted path to a single value" if not (isinstance(v, dict) and "image" in v) else f"placeholder `{key}` is an image: it must be the only text in its shape")
        filled[0] += 1
        s = "" if v is None else (str(v).lower() if isinstance(v, bool) else str(v))
        ctx.text(s)
        return s

    for root in roots:
        for p in root.iter("{http://schemas.openxmlformats.org/drawingml/2006/main}p"):
            nodes = list(p.iter(A_T))
            if nodes and "{{" in "".join(n.text or "" for n in nodes):
                common.replace_in_nodes(nodes, PLACEHOLDER, make)


def image_placeholders(ctx, slide, values, filled):
    """A shape whose whole text is `{{key}}` with an image value becomes that picture, fitted to the shape's box."""
    for sh in list(all_shapes(slide.shapes)):
        if not sh.has_text_frame:
            continue
        m = PLACEHOLDER.fullmatch(sh.text_frame.text.strip())
        if not m:
            continue
        try:
            v = lookup(values, m.group(1).strip())
        except KeyError:
            continue
        if not (isinstance(v, dict) and "image" in v):
            continue
        check_options(v, {"image"})
        data = ctx.assets.resolve(v["image"], "image")
        check_image(data)
        from PIL import Image as PILImage

        with PILImage.open(io.BytesIO(data)) as im:
            iw, ih = im.size
        bw, bh, bl, bt = sh.width, sh.height, sh.left, sh.top
        scale = min(bw / iw, bh / ih)
        w, h = int(iw * scale), int(ih * scale)
        ctx.images += 1
        if ctx.images > ctx.max_images:
            raise limit(f"at most {ctx.max_images} images may be added")
        pic = slide.shapes.add_picture(io.BytesIO(data), bl + (bw - w) // 2, bt + (bh - h) // 2, w, h)
        sh._element.addprevious(pic._element)
        sh._element.getparent().remove(sh._element)
        filled[0] += 1


def fill(req):
    o = req.options
    check_options(o, {"values", "missing", "scope", "repeat_slides", "repeat", "edits", "document", "assets", "allow_loss", "properties"})
    data = common.one_document(req, o)
    prs = load(req, data)
    ctx = Ctx(req, prs, data)
    ooxml.check_signature_warning(data, ctx.warnings, "presentation")
    values = opt_obj(o, "values", {})
    missing = common.check_choice(o.get("missing", "error"), "missing", ("error", "keep", "empty"))
    scope = common.check_choice(o.get("scope", "all"), "scope", ("slides", "notes", "all"))
    for i, rep in enumerate(opt_list(o, "repeat_slides", [], max_items=20, item_type=dict)):
        repeat_slide(ctx, rep, i)
    for i, rep in enumerate(opt_list(o, "repeat", [], max_items=50, item_type=dict)):
        repeat_table_rows(ctx, rep, i)
    miss, filled = set(), [0]
    for s in prs.slides:
        if scope in ("slides", "all"):
            image_placeholders(ctx, s, values, filled)
        fill_roots(ctx, values, missing, miss, text_roots(s, scope), filled)
    if miss and missing == "error":
        raise invalid("no value for placeholder(s): " + ", ".join(sorted(miss)[:20]) + "; supply them in `values` or set `missing` to `keep` or `empty`")
    if miss:
        warn(ctx.warnings, "placeholders_unfilled", f"{len(miss)} placeholder(s) without a value were {'left as written' if missing == 'keep' else 'emptied'}: {', '.join(sorted(miss)[:20])}")
    ctx.count("placeholders_filled", filled[0])
    if o.get("properties") is not None:
        e_properties(ctx, {"op": "properties", **o["properties"]})
    apply_edits(ctx, opt_list(o, "edits", [], max_items=ctx.max_ops))
    return common.document_result(save(ctx), PPTX, meta_of(ctx))


def repeat_slide(ctx, rep, i):
    check_options(rep, {"slide", "key", "items"}, ("slide", "key", "items"))
    src = slide_arg(ctx, rep["slide"], "slide")
    key = check_str(rep["key"], "key", max_len=100)
    items = opt_list(rep, "items", max_items=ctx.max_slides, item_type=dict)
    if len(ctx.prs.slides) + len(items) > ctx.max_slides + 1:
        raise limit(f"a presentation holds at most {ctx.max_slides} slides here")
    pos = ctx.prs.slides.index(src)
    made = []
    for n, item in enumerate(items):
        new = duplicate(ctx, src)
        made.append(new)
        miss = set()
        fill_roots(ctx, {key: item}, "keep", miss, text_roots(new, "all"), [0])
        real = [m for m in miss if m.startswith(key + ".")]
        if real:
            raise invalid(f"repeat_slides[{i}].items[{n}] has no value for `{real[0]}`")
        image_placeholders(ctx, new, {key: item}, [0])
    for n, new in enumerate(made):
        move_slide(ctx, ctx.prs.slides.index(new), pos + 1 + n)
    e_delete_slide(ctx, {"slide": pos})
    ctx.count("slides_repeated", len(items))


def repeat_table_rows(ctx, rep, i):
    check_options(rep, {"slide", "shape", "row", "key", "items"}, ("slide", "shape", "key", "items"))
    s = slide_arg(ctx, rep["slide"])
    sh = shape_arg(ctx, s, rep["shape"])
    if not sh.has_table:
        raise invalid(f"repeat[{i}].shape is not a table")
    tbl = sh.table._tbl
    trs = tbl.findall("{http://schemas.openxmlformats.org/drawingml/2006/main}tr")
    ri = opt_int(rep, "row", len(trs) - 1, minimum=0, maximum=len(trs) - 1)
    key = check_str(rep["key"], "key", max_len=100)
    items = opt_list(rep, "items", max_items=ctx.max_rows, item_type=dict)
    tmpl, anchor = trs[ri], trs[ri]
    for n, item in enumerate(items):
        new = copy.deepcopy(tmpl)
        anchor.addnext(new)
        anchor = new
        miss = set()
        fill_roots(ctx, {key: item}, "keep", miss, [new], [0])
        real = [m for m in miss if m.startswith(key + ".")]
        if real:
            raise invalid(f"repeat[{i}].items[{n}] has no value for `{real[0]}`")
    tbl.remove(tmpl)
    sh.height = sum((r.height for r in sh.table.rows), 0)
    ctx.count("rows_repeated", len(items))


# ------------------------------------------------------------------------------ inspection

def pt(v):
    return None if v is None else round(v / EMU_PT, 1)


def shape_info(sh, full=False):
    out = {"id": sh.shape_id, "name": sh.name, "type": str(sh.shape_type).split(".")[-1].split(" ")[0].lower() if sh.shape_type is not None else None,
           "left": pt(sh.left), "top": pt(sh.top), "width": pt(sh.width), "height": pt(sh.height)}
    if sh.is_placeholder:
        out["placeholder"] = {"idx": sh.placeholder_format.idx, "kind": placeholder_kind(sh)}
    if sh.has_text_frame and sh.text_frame.text:
        out["text"] = sh.text_frame.text if full else common.clip(sh.text_frame.text, 300)
    if getattr(sh, "has_table", False) and sh.has_table:
        t = sh.table
        out["table"] = {"rows": len(t.rows), "columns": len(t.columns),
                        "cells": [[c.text for c in r.cells] for r in list(t.rows)[:50]] if full else None}
    if getattr(sh, "has_chart", False) and sh.has_chart:
        ch = sh.chart
        info = {"chart_type": str(ch.chart_type).split(".")[-1].split(" ")[0].lower(),
                "title": ch.chart_title.text_frame.text if ch.has_title and ch.chart_title.has_text_frame else None}
        try:
            plot = ch.plots[0]
            info["categories"] = [str(c) for c in plot.categories][:200]
            info["series"] = [{"name": s.name, "values": list(s.values)[:200]} for s in plot.series][:50]
        except Exception:  # noqa: BLE001
            pass
        out["chart"] = info
    if sh.shape_type is not None and sh.shape_type == 13:
        try:
            out["image"] = {"content_type": sh.image.content_type, "pixels": list(sh.image.size)}
        except Exception:  # noqa: BLE001
            pass
    if sh.shape_type is not None and sh.shape_type == 6:
        out["children"] = [shape_info(c, full) for c in sh.shapes][:100]
    return out


def slide_info(ctx, s, i, full=False):
    title = s.shapes.title.text_frame.text if s.shapes.title is not None and s.shapes.title.has_text_frame else None
    out = {"index": i, "slide_id": s.slide_id, "layout": s.slide_layout.name, "title": title,
           "shapes": [shape_info(sh, full) for sh in s.shapes][:500]}
    if s.has_notes_slide:
        out["notes"] = s.notes_slide.notes_text_frame.text if full else common.clip(s.notes_slide.notes_text_frame.text, 500)
    xml = s._element.xml if hasattr(s._element, "xml") else ""
    if "<p:transition" in xml or "<mc:AlternateContent" in xml:
        out["has_transition"] = "<p:transition" in xml or "transition" in xml
    if "<p:timing" in xml:
        out["has_animation"] = True
    return out


def inspect(req):
    o = req.options
    check_options(o, {"document"})
    data = common.one_document(req, o)
    prs = load(req, data)
    ctx = Ctx(req, prs, data)
    warnings = ctx.warnings
    ooxml.check_signature_warning(data, warnings, "presentation")
    cp = prs.core_properties
    layouts = [{"index": i, "name": l.name, "placeholders": [{"idx": p.placeholder_format.idx, "kind": placeholder_kind(p), "name": p.name} for p in l.placeholders]}
               for i, l in enumerate(prs.slide_layouts)]
    result = {"format": "pptx", "slide_count": len(prs.slides), "slide_width": pt(prs.slide_width), "slide_height": pt(prs.slide_height),
              "slides": [slide_info(ctx, s, i) for i, s in enumerate(prs.slides)][:500], "layouts": layouts, "masters": len(prs.slide_masters),
              "properties": {k: (v.isoformat() if isinstance(v, dt.datetime) else v) for k, v in
                             ((k, getattr(cp, k)) for k in ("title", "subject", "author", "keywords", "comments", "category", "last_modified_by", "language", "content_status", "created", "modified", "revision")) if v not in (None, "")},
              "engine": "python-pptx", "engine_version": __import__("pptx").__version__}
    return common.json_result(result, warnings)


def slides_list(req):
    o = req.options
    check_options(o, {"document", "contains", "layout", "offset", "limit", "full"})
    data = common.one_document(req, o)
    prs = load(req, data)
    ctx = Ctx(req, prs, data)
    off, cap = opt_int(o, "offset", 0, minimum=0), opt_int(o, "limit", 50, minimum=1, maximum=200)
    full = opt_bool(o, "full", False)
    out, total = [], 0
    for i, s in enumerate(prs.slides):
        if o.get("layout") is not None and s.slide_layout.name != o["layout"]:
            continue
        if o.get("contains") is not None:
            text = " ".join(sh.text_frame.text for sh in all_shapes(s.shapes) if sh.has_text_frame)
            if s.has_notes_slide:
                text += " " + s.notes_slide.notes_text_frame.text
            if o["contains"] not in text:
                continue
        total += 1
        if total <= off:
            continue
        if len(out) < cap:
            out.append(slide_info(ctx, s, i, full))
    return common.json_result({"slides": out, "total_matches": total, "offset": off, "limit": cap, "has_more": total > off + len(out)}, ctx.warnings)


def run(req):
    op = req.operation
    fn = {"presentation.inspect": inspect, "slides.list": slides_list, "presentation.create": create, "presentation.edit": edit, "template.fill": fill}.get(op)
    if fn is None:
        raise common.unsupported("no such operation")
    return fn(req)
