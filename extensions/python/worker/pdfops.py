"""pypdf operations (D101): PDF inspection, merging, splitting, page edits, forms, bookmarks,
attachments and encryption.

A PDF is opened from bytes and written back to bytes. Nothing is executed, no embedded
JavaScript or action is run, no external resource is fetched, and nothing is written to disk.
An encrypted document is refused (`encrypted_document`) unless the call supplies `password`.
Text drawn on top of or under a page (`overlay`, `underlay`, `watermark`) is rendered by
reportlab in memory into a one-page overlay; nothing else needs reportlab."""

import io

from . import common
from .common import check_options, check_str, invalid, limit, malformed, opt_bool, opt_int, opt_list, opt_obj, warn

PDF = "application/pdf"
PAGE_SIZES = {
    "A0": (841.0, 1189.0), "A1": (594.0, 841.0), "A2": (420.0, 594.0), "A3": (297.0, 420.0), "A4": (210.0, 297.0),
    "A5": (148.0, 210.0), "A6": (105.0, 148.0), "LETTER": (215.9, 279.4), "LEGAL": (215.9, 355.6),
    "TABLOID": (279.4, 431.8), "EXECUTIVE": (184.15, 266.7),
}
PT_PER = {"pt": 1.0, "in": 72.0, "mm": 72.0 / 25.4, "cm": 72.0 / 2.54}
ALIGN_H = ("left", "center", "right")
POSITIONS = ("center", "top", "bottom", "left", "right", "top_left", "top_right", "bottom_left", "bottom_right")


class Ctx:
    def __init__(self, req):
        self.req = req
        self.warnings = []
        self.summary = {}
        lim = req.limits
        self.max_pages = int(lim.get("max_pages", 5000))
        self.max_ops = int(lim.get("max_operations", 2000))
        self.max_forms = int(lim.get("max_forms", 500))
        self.max_attachments = int(lim.get("max_attachments", 500))
        self.max_attachment_bytes = int(lim.get("max_attachment_bytes", 16 * common.MIB))
        self.max_outputs = int(lim.get("max_outputs", 64))
        self.max_text = int(lim.get("max_text_chars", 4 * common.MIB))
        self.text_chars = 0
        self.assets = common.Assets(req)

    def count(self, key, n=1):
        self.summary[key] = self.summary.get(key, 0) + n

    def text(self, s):
        self.text_chars += len(s)
        if self.text_chars > self.max_text:
            raise limit("the call supplies more text than the registered limit")


def meta_of(ctx):
    m = {}
    if ctx.warnings:
        m["warnings"] = ctx.warnings[:50]
    if ctx.summary:
        m["summary"] = ctx.summary
    return m or None


# ------------------------------------------------------------------------------ loading

def _pypdf():
    import pypdf
    import pypdf.errors  # noqa: F401

    return pypdf


def _password(options, key="password"):
    pw = options.get(key) if isinstance(options, dict) else None
    if pw is None:
        return None
    if not isinstance(pw, str):
        raise invalid(f"`{key}` must be a string")
    if len(pw) > 512:
        raise invalid(f"`{key}` is longer than 512 characters")
    return pw


def open_reader(data, password=None, what="document"):
    pypdf = _pypdf()
    if not data[:1024].count(b"%PDF-"):
        raise malformed(f"the {what} is not a PDF file")
    try:
        reader = pypdf.PdfReader(io.BytesIO(data), strict=False)
    except Exception as e:  # noqa: BLE001
        raise malformed(f"the {what} could not be read: {common.clip(e, 160)}")
    if reader.is_encrypted:
        if password is None:
            raise common.encrypted(
                "the PDF is encrypted; supply `password` to open it (an empty string for a permissions-only document)"
            )
        try:
            ok = reader.decrypt(password)
        except Exception as e:  # noqa: BLE001
            raise common.encrypted(f"the PDF could not be decrypted: {common.clip(e, 120)}")
        if not ok:
            raise invalid("`password` is wrong for this PDF")
    return reader


def load_one(req, options, what="document"):
    data = common.one_document(req, options)
    return data, open_reader(data, _password(options), what)


def check_pages(reader, ctx, what="document"):
    try:
        n = len(reader.pages)
    except Exception as e:  # noqa: BLE001
        raise malformed(f"the {what} pages could not be read: {common.clip(e, 160)}")
    if n > ctx.max_pages:
        raise limit(f"the {what} has more than {ctx.max_pages} pages")
    return n


def write_pdf(writer, ctx):
    buf = io.BytesIO()
    try:
        writer.write(buf)
    except Exception as e:  # noqa: BLE001
        raise invalid(f"the PDF could not be written: {common.clip(e, 160)}")
    return common.check_output_size(buf.getvalue(), ctx.req.limits)


def page_indices(spec, total, what="pages"):
    """1-based page selection: "all", a number, "2-5", "1,3-5" or a list of those -> 0-based indices."""
    if spec is None or spec == "all":
        return list(range(total))
    if isinstance(spec, str):
        parts = [p.strip() for p in spec.split(",") if p.strip()]
    elif common.is_int(spec):
        parts = [spec]
    elif isinstance(spec, list):
        parts = spec
    else:
        raise invalid(f"`{what}` must be \"all\", a page number, a range like \"2-5\" or a list of pages")
    if not parts:
        raise invalid(f"`{what}` names no pages")
    out = []
    for part in parts:
        if common.is_int(part):
            a = b = part
        elif isinstance(part, str):
            text = part.strip()
            if text == "all":
                out.extend(range(total))
                continue
            x, sep, y = text.partition("-")
            try:
                a, b = (int(x), int(y)) if sep else (int(text), int(text))
            except ValueError:
                raise invalid(f"`{what}`: `{common.clip(part, 30)}` is not a page number or range")
        else:
            raise invalid(f"`{what}` entries must be page numbers or ranges")
        if not 1 <= a <= b <= total:
            raise invalid(f"`{what}`: pages {a}-{b} are outside the document's {total} page(s)" if a != b else
                          f"`{what}`: page {a} is outside the document's {total} page(s)")
        out.extend(range(a - 1, b))
    return out


# ------------------------------------------------------------------------------ inspection

def _num(v, default=0.0):
    try:
        return float(v)
    except Exception:  # noqa: BLE001
        return default


def _rotation(page):
    try:
        return int(page.get("/Rotate", 0) or 0) % 360
    except Exception:  # noqa: BLE001
        return 0


def page_info(page, i):
    w = h = None
    try:
        mb = page.mediabox
        w, h = round(_num(mb.width), 2), round(_num(mb.height), 2)
    except Exception:  # noqa: BLE001
        pass
    return {"index": i, "width": w, "height": h, "rotation": _rotation(page), "page_count_hint": None}


def outline_items(reader, node=None, depth=0, out=None, budget=None):
    out = out if out is not None else []
    budget = budget if budget is not None else [2000]
    if depth > 20 or budget[0] <= 0:
        return out
    try:
        items = node if node is not None else reader.outline
    except Exception:  # noqa: BLE001
        return out
    for item in items:
        if budget[0] <= 0:
            return out
        if isinstance(item, list):
            outline_items(reader, item, depth + 1, out, budget)
            continue
        budget[0] -= 1
        title = None
        try:
            title = str(item.title)
        except Exception:  # noqa: BLE001
            pass
        page = None
        try:
            page = reader.get_destination_page_number(item)
        except Exception:  # noqa: BLE001
            pass
        out.append({"title": title, "page": page, "depth": depth})
    return out


def fields_info(reader, ctx):
    out = []
    try:
        fields = reader.get_fields() or {}
    except Exception as e:  # noqa: BLE001
        raise malformed(f"the form fields could not be read: {common.clip(e, 160)}")
    for name, f in fields.items():
        if len(out) >= ctx.max_forms:
            warn(ctx.warnings, "forms_truncated", f"only the first {ctx.max_forms} form fields are listed")
            break
        try:
            ftype = str(f.get("/FT", ""))
            ff = int(f.get("/Ff", 0) or 0)
            value = f.get("/V")
            if value is not None and not isinstance(value, (str, int, float, bool)):
                value = str(value)
            item = {
                "name": name,
                "type": {"Tx": "text", "Btn": "button", "Ch": "choice", "Sig": "signature"}.get(ftype.lstrip("/"), ftype.lstrip("/")),
                "value": value,
                "default": f.get("/DV") if isinstance(f.get("/DV"), (str, int, float, bool)) else None,
                "read_only": bool(ff & 1),
                "required": bool(ff & 2),
                "flags": ff,
            }
            opts = f.get("/Opt")
            if opts is not None and not isinstance(opts, (str, bytes)):
                try:
                    item["options"] = [str(o) if not hasattr(o, "get_object") else str(o.get_object()) for o in opts]
                except Exception:  # noqa: BLE001
                    pass
            multiselect = bool(ff & (1 << 21))
            if multiselect:
                item["multi_select"] = True
            out.append(item)
        except Exception:  # noqa: BLE001
            out.append({"name": name, "type": None, "value": None, "flags": 0, "read_only": False, "required": False})
    return out


def attachments_info(reader, ctx):
    out = []
    try:
        names = list(reader.attachments.keys())
    except Exception:  # noqa: BLE001
        names = []
    for i, name in enumerate(names):
        if i >= ctx.max_attachments:
            warn(ctx.warnings, "attachments_truncated", f"only the first {ctx.max_attachments} attachments are listed")
            break
        try:
            items = reader.attachments[name]
            out.append({"index": i, "name": name, "size": sum(len(x) for x in items)})
        except Exception:  # noqa: BLE001
            out.append({"index": i, "name": name, "size": None})
    return out


def document_inspect(req):
    o = req.options
    check_options(o, {"document", "password", "pages_limit", "include_bookmarks"})
    _, reader = load_one(req, o)
    ctx = Ctx(req)
    n = check_pages(reader, ctx)
    cap = opt_int(o, "pages_limit", 200, minimum=1, maximum=ctx.max_pages)
    pages = [page_info(reader.pages[i], i) for i in range(min(n, cap))]
    for p in pages:
        p.pop("page_count_hint", None)
    info = None
    try:
        meta = reader.metadata
        if meta is not None:
            info = {}
            for k, v in dict(meta).items():
                key = str(k).lstrip("/").lower()
                if key in ("mediabox", "cropbox") or key.startswith("/"):
                    continue
                val = str(v)
                ctx.text(val)
                info[key] = val
    except Exception:  # noqa: BLE001
        info = None
    result = {
        "format": "pdf",
        "page_count": n,
        "encrypted": bool(reader.is_encrypted),
        "pages": pages,
        "pages_truncated": n > cap,
        "metadata": info,
        "form_field_count": None,
        "attachment_count": None,
        "bookmark_count": None,
        "engine": "pypdf",
        "engine_version": __import__("pypdf").__version__,
    }
    if o.get("include_bookmarks", True):
        out = outline_items(reader)
        result["bookmarks"] = out[:500]
        result["bookmark_count"] = len(out)
    try:
        result["form_field_count"] = len(reader.get_fields() or {})
    except Exception:  # noqa: BLE001
        pass
    try:
        result["attachment_count"] = len(reader.attachments)
    except Exception:  # noqa: BLE001
        pass
    return common.json_result(result, ctx.warnings)


def forms_list(req):
    o = req.options
    check_options(o, {"document", "password"})
    _, reader = load_one(req, o)
    ctx = Ctx(req)
    check_pages(reader, ctx)
    fields = fields_info(reader, ctx)
    return common.json_result({"fields": fields, "count": len(fields)}, ctx.warnings)


def attachments_list(req):
    o = req.options
    check_options(o, {"document", "password"})
    _, reader = load_one(req, o)
    ctx = Ctx(req)
    check_pages(reader, ctx)
    items = attachments_info(reader, ctx)
    return common.json_result({"attachments": items, "count": len(items)}, ctx.warnings)


# ------------------------------------------------------------------------------ writer helpers

def new_writer(reader=None):
    pypdf = _pypdf()
    w = pypdf.PdfWriter()
    if reader is not None:
        try:
            w.pdf_header = reader.pdf_header
        except Exception:  # noqa: BLE001
            pass
    return w


def copy_metadata(src, dst):
    try:
        meta = src.metadata
        if meta is None:
            return
        for k, v in dict(meta).items():
            try:
                dst.add_metadata({str(k): str(v)})
            except Exception:  # noqa: BLE001
                pass
    except Exception:  # noqa: BLE001
        pass


META_KEYS = ("title", "subject", "author", "keywords", "creator", "producer")


def set_metadata(ctx, writer, spec):
    check_options(spec, set(META_KEYS) | {"remove"})
    if spec.get("remove"):
        try:
            writer.metadata = None
        except Exception:  # noqa: BLE001
            pass
    for key in META_KEYS:
        if spec.get(key) is None:
            continue
        val = check_str(spec[key], key, allow_empty=True, max_len=2000)
        ctx.text(val)
        try:
            writer.add_metadata({"/" + key.capitalize(): val})
        except Exception as e:  # noqa: BLE001
            raise invalid(f"`{key}` could not be set: {common.clip(e, 120)}")
    ctx.count("metadata_set")


def check_size(value, what):
    """A page dimension in points, or {value, unit} with unit pt, in, mm or cm."""
    if isinstance(value, dict):
        check_options(value, {"value", "unit"}, ("value",))
        v = value["value"]
        unit = common.check_choice(value.get("unit", "pt"), f"{what}.unit", tuple(PT_PER))
    else:
        v, unit = value, "pt"
    if not common.is_number(v) or v <= 0:
        raise invalid(f"`{what}` must be a positive number of points or {{value, unit}}")
    pt = float(v) * PT_PER[unit]
    if not (3 <= pt <= 14400):
        raise invalid(f"`{what}` must be between 3 and 14400 points")
    return round(pt, 2)


def page_size(spec, what="size"):
    """{'size': 'A4', 'orientation': 'landscape'} or {'width': .., 'height': ..} -> (w, h) in points."""
    if isinstance(spec, str):
        spec = {"size": spec}
    if not isinstance(spec, dict):
        raise invalid(f"`{what}` must be a page size name or an object")
    if "size" in spec:
        check_options(spec, {"size", "orientation"}, ("size",))
        name = check_str(spec["size"], f"{what}.size", max_len=20).upper()
        if name not in PAGE_SIZES:
            raise invalid(f"`{what}.size` must be one of: {', '.join(sorted(PAGE_SIZES))}")
        w, h = PAGE_SIZES[name]
        w, h = w * PT_PER["mm"], h * PT_PER["mm"]
    else:
        check_options(spec, {"width", "height", "orientation"}, ("width", "height"))
        w, h = check_size(spec["width"], f"{what}.width"), check_size(spec["height"], f"{what}.height")
    orient = common.check_choice(spec.get("orientation", "portrait"), f"{what}.orientation", ("portrait", "landscape"))
    if (orient == "landscape") != (w > h) and w != h:
        w, h = h, w
    return round(w, 2), round(h, 2)


# ------------------------------------------------------------------------------ merge / split

def pdf_merge(req):
    o = req.options
    check_options(o, {"document", "password", "passwords", "blank_page", "metadata", "bookmark"})
    ctx = Ctx(req)
    docs = common.primary_inputs(req, o)
    if len(docs) < 2 and not o.get("blank_page"):
        if not docs:
            raise invalid("this operation needs at least one PDF input")
    if len(docs) > ctx.max_outputs:
        raise limit(f"at most {ctx.max_outputs} PDFs can be merged in one call")
    passwords = opt_list(o, "passwords", None, max_items=ctx.max_outputs, item_type=str)
    if passwords is not None and len(passwords) != len(docs):
        raise invalid("`passwords` must give one password for each input, in order")
    default_pw = _password(o)
    writer = new_writer()
    total = 0
    first = None
    for i, (path, data) in enumerate(docs):
        pw = passwords[i] if passwords is not None else default_pw
        what = f"input {i + 1}" + (f" ({common.clip(path, 60)})" if path and not path.startswith("asset:") else "")
        reader = open_reader(data, pw, what)
        n = check_pages(reader, ctx, what)
        if total + n > ctx.max_pages:
            raise limit(f"the merged PDF would have more than {ctx.max_pages} pages")
        for j in range(n):
            writer.add_page(reader.pages[j])
        total += n
        if first is None:
            first = reader
            copy_metadata(reader, writer)
        if o.get("bookmark"):
            label = common.clip(path or f"Document {i + 1}", 200)
            ctx.text(label)
            try:
                writer.add_outline_item(label, total - n)
            except Exception:  # noqa: BLE001
                pass
        ctx.count("documents_merged")
    if not total:
        raise invalid("the inputs have no pages")
    if o.get("blank_page"):
        spec = o["blank_page"] if isinstance(o["blank_page"], dict) else {"size": o["blank_page"]}
        w, h = page_size(spec, "blank_page")
        writer.add_blank_page(width=w, height=h)
        total += 1
        ctx.count("blank_pages_added")
    if o.get("metadata") is not None:
        set_metadata(ctx, writer, opt_obj(o, "metadata"))
    writer.compress_identical_objects()
    out = write_pdf(writer, ctx)
    ctx.count("pages_written", total)
    return common.document_result(out, PDF, meta_of(ctx))


def split_plan(total, mode, options):
    if mode == "each":
        return [[i] for i in range(total)]
    if mode == "ranges":
        ranges = opt_list(options, "ranges", None, max_items=500)
        if not ranges:
            raise invalid("`ranges` is required for `mode: \"ranges\"`: a list of page ranges like [\"1-3\", \"4\"]")
        return [page_indices(r, total, "ranges") for r in ranges]
    if mode == "chunks":
        size = opt_int(options, "size", 10, minimum=1, maximum=total)
        idx = page_indices(options.get("range", "all"), total, "range")
        return [idx[i:i + size] for i in range(0, len(idx), size)]
    raise invalid("`mode` must be one of: each, ranges, chunks")


def clean_name(name, what="names"):
    name = check_str(name, what, max_len=200)
    if "/" in name or "\\" in name or name in (".", "..") or any(ord(c) < 32 for c in name):
        raise invalid(f"`{common.clip(name, 60)}` is not a plain file name")
    if not name.lower().endswith(".pdf"):
        name += ".pdf"
    return name


def pdf_split(req):
    o = req.options
    check_options(o, {"document", "password", "mode", "ranges", "size", "range", "names", "metadata"})
    _, reader = load_one(req, o)
    ctx = Ctx(req)
    total = check_pages(reader, ctx)
    if not total:
        raise invalid("the document has no pages")
    plan = split_plan(total, o.get("mode", "each"), o)
    if len(plan) > ctx.max_outputs:
        raise limit(f"the document would be split into more than {ctx.max_outputs} files")
    names = opt_list(o, "names", None, max_items=ctx.max_outputs, item_type=str)
    if names is not None and len(names) != len(plan):
        raise invalid(f"`names` must give one file name for each of the {len(plan)} outputs")
    meta = opt_obj(o, "metadata") if o.get("metadata") is not None else None
    files, seen = [], set()
    for i, idx in enumerate(plan):
        if not idx:
            raise invalid("a split range names no pages")
        writer = new_writer(reader)
        for j in idx:
            writer.add_page(reader.pages[j])
        copy_metadata(reader, writer)
        if meta is not None:
            set_metadata(ctx, writer, meta)
        name = clean_name(names[i], f"names[{i}]") if names is not None else f"part-{i + 1:03d}.pdf"
        if name.lower() in seen:
            raise invalid(f"two outputs would be named `{name}`")
        seen.add(name.lower())
        files.append({"name": name, "content_type": PDF, "data": write_pdf(writer, ctx)})
        ctx.count("documents_split")
    ctx.count("pages_written", sum(len(p) for p in plan))
    return common.files_result(files, meta_of(ctx))


# ------------------------------------------------------------------------------ overlays

def _colour(value, what):
    from reportlab.lib.colors import HexColor

    if value is None:
        return HexColor("#808080")
    if not isinstance(value, str):
        raise invalid(f"`{what}` must be a colour such as \"#808080\"")
    text = value.strip().lstrip("#")
    if len(text) not in (6, 8) or any(c not in "0123456789abcdefABCDEF" for c in text):
        raise invalid(f"`{what}` must be a colour such as \"#808080\"")
    return HexColor("#" + text[:6])


def stamp_page(page, spec, ctx, what):
    """One overlay page of the page's own size, drawn with reportlab in memory."""
    from reportlab.pdfbase import pdfmetrics
    from reportlab.pdfgen import canvas

    w, h = float(page.mediabox.width), float(page.mediabox.height)
    rot = _rotation(page)
    buf = io.BytesIO()
    c = canvas.Canvas(buf, pagesize=(w, h), invariant=1)
    try:
        c.saveState()
        if rot:
            # Draw in the orientation the viewer displays (displayed size w x h after rotation).
            c.translate(w / 2, h / 2)
            c.rotate(rot)
            c.translate(-h / 2, -w / 2)
            dw, dh = h, w
        else:
            dw, dh = w, h
        opacity = common.opt_num(spec, "opacity", 1.0, minimum=0, maximum=1)
        if spec.get("image") is not None:
            data = ctx.assets.resolve(spec["image"], f"{what}.image")
            from PIL import Image

            try:
                iw, ih = Image.open(io.BytesIO(data)).size
            except Exception:  # noqa: BLE001
                iw = ih = 0
            tw = float(spec.get("width", dw))
            th = float(spec.get("height") or (tw * ih / iw if iw else dh))
            mx = {"left": 0.0, "center": (dw - tw) / 2, "right": dw - tw}[common.check_choice(spec.get("align", "center"), f"{what}.align", ALIGN_H)]
            my = {"top": dh - th, "center": (dh - th) / 2, "bottom": 0.0}.get(spec.get("position", "center"), (dh - th) / 2)
            x, y = common.opt_num(spec, "x", mx), common.opt_num(spec, "y", my)
            c.setFillAlpha(opacity)
            c.drawImage(io.BytesIO(data), x, y, width=tw, height=th, mask="auto")
        else:
            text = check_str(spec["text"], f"{what}.text", allow_empty=True, max_len=4000)
            ctx.text(text)
            size = common.opt_num(spec, "size", 48, minimum=1, maximum=2000)
            font = check_str(spec.get("font", "Helvetica"), f"{what}.font", max_len=60)
            if font not in pdfmetrics.getRegisteredFontNames():
                raise invalid(f"`{what}.font` is not a known font: {common.clip(font, 60)}")
            c.setFillColor(_colour(spec.get("color"), f"{what}.color"), alpha=opacity)
            c.setFont(font, size)
            position = common.check_choice(spec.get("position", "center"), f"{what}.position", POSITIONS)
            align = common.check_choice(spec.get("align", "center"), f"{what}.align", ALIGN_H)
            if position in ("top_left", "bottom_left"):
                align = "left"
            elif position in ("top_right", "bottom_right"):
                align = "right"
            lines = text.split("\n")[:200]
            lead = size * 1.2
            margin = 36.0
            tx = {"left": margin, "center": dw / 2, "right": dw - margin}[align]
            if position.startswith("top"):
                y0 = dh - margin - size
            elif position.startswith("bottom"):
                y0 = margin + lead * (len(lines) - 1)
            else:
                y0 = (dh - lead * len(lines)) / 2 + lead * (len(lines) - 1) - size * 0.2
            ox, oy = common.opt_num(spec, "offset_x", 0), common.opt_num(spec, "offset_y", 0)
            c.translate(common.opt_num(spec, "x", tx) + ox, common.opt_num(spec, "y", y0) + oy)
            if spec.get("rotate"):
                c.rotate(common.opt_num(spec, "rotate", minimum=-360, maximum=360))
            for k, line in enumerate(lines):
                if align == "left":
                    c.drawString(0, -k * lead, line)
                elif align == "right":
                    c.drawRightString(0, -k * lead, line)
                else:
                    c.drawCentredString(0, -k * lead, line)
        c.restoreState()
        c.showPage()
        c.save()
    except common.Fail:
        raise
    except Exception as e:  # noqa: BLE001
        raise invalid(f"the {what} could not be rendered: {common.clip(e, 160)}")
    return buf.getvalue()


def overlay_pages(writer, plan, ctx):
    """plan: [(page index in the writer, spec, under)] applied after the pages are in place."""
    from pypdf import PdfReader, Transformation

    for k, spec, under in plan:
        if not 0 <= k < len(writer.pages):
            raise invalid(f"a {('underlay' if under else 'overlay')} names a page outside the result")
        page = writer.pages[k]
        data = stamp_page(page, spec, ctx, "underlay" if under else "overlay")
        layer = PdfReader(io.BytesIO(data)).pages[0]
        try:
            page.merge_transformed_page(layer, Transformation().translate(0, 0), over=not under, expand=False)
        except Exception as e:  # noqa: BLE001
            raise invalid(f"the {('underlay' if under else 'overlay')} could not be applied: {common.clip(e, 160)}")
        ctx.count("underlays_applied" if under else "overlays_applied")


# ------------------------------------------------------------------------------ edits

OVERLAY_FIELDS = {"text", "size", "color", "font", "opacity", "align", "position", "x", "y", "offset_x", "offset_y", "rotate", "image", "width", "height"}


def e_extract(state, e, ctx):
    check_options(e, {"op", "pages"}, ("pages",))
    idx = page_indices(e["pages"], len(state["pages"]), "pages")
    state["pages"] = [state["pages"][k] for k in idx]
    ctx.count("pages_extracted", len(idx))


def e_remove(state, e, ctx):
    check_options(e, {"op", "pages"}, ("pages",))
    drop = set(page_indices(e["pages"], len(state["pages"]), "pages"))
    if len(drop) >= len(state["pages"]):
        raise invalid("`pages` would remove every page of the document")
    state["pages"] = [p for k, p in enumerate(state["pages"]) if k not in drop]
    ctx.count("pages_removed", len(drop))


def e_reorder(state, e, ctx):
    check_options(e, {"op", "order"}, ("order",))
    order = e["order"]
    if not isinstance(order, list) or not order:
        raise invalid("`order` must be a list of current page positions, starting from 1")
    cur = state["pages"]
    out = []
    for v in order:
        if not common.is_int(v) or not 1 <= v <= len(cur):
            raise invalid(f"`order` entry `{common.clip(str(v), 20)}` is not a page position between 1 and {len(cur)}")
        if v - 1 in out:
            raise invalid(f"`order` names page {v} twice")
        out.append(v - 1)
    # Pages the order leaves out move to the end, in their current order.
    out.extend(k for k in range(len(cur)) if k not in out)
    state["pages"] = [cur[k] for k in out]
    ctx.count("pages_reordered", len(out))


def e_rotate(state, e, ctx):
    check_options(e, {"op", "pages", "degrees"}, ("pages", "degrees"))
    deg = opt_int(e, "degrees", required=True)
    if deg % 90 != 0 or not -360 <= deg <= 360:
        raise invalid("`degrees` must be a multiple of 90 between -360 and 360")
    cur = state["pages"]
    for k in page_indices(e["pages"], len(cur), "pages"):
        p = cur[k]
        state["rotation"][p] = (state["rotation"].get(p, 0) + deg) % 360
        ctx.count("pages_rotated")


def e_crop(state, e, ctx):
    check_options(e, {"op", "pages", "box", "margins", "kind", "left", "right", "top", "bottom"})
    kind = common.check_choice(e.get("kind", "CropBox"), "kind", ("CropBox", "MediaBox", "BleedBox", "TrimBox", "ArtBox"))
    cur = state["pages"]
    idx = page_indices(e.get("pages", "all"), len(cur), "pages")
    reader = state["reader"]
    for k in idx:
        page = reader.pages[cur[k]]
        mb = page.mediabox
        x0, y0, x1, y1 = float(mb.left), float(mb.bottom), float(mb.right), float(mb.top)
        if e.get("box") is not None:
            b = e["box"]
            if not (isinstance(b, list) and len(b) == 4 and all(common.is_number(v) for v in b)):
                raise invalid("`box` must be [x0, y0, x1, y1] in points")
            vals = [float(v) for v in b]
            if not (x0 <= vals[0] < vals[2] <= x1 and y0 <= vals[1] < vals[3] <= y1):
                raise invalid("`box` must lie inside the page and have a positive width and height")
        else:
            m = e.get("margins") if e.get("margins") is not None else {k2: e[k2] for k2 in ("left", "right", "top", "bottom") if k2 in e}
            if not isinstance(m, dict) or not m:
                raise invalid("`crop` needs `box` or `margins` (left, right, top, bottom in points)")
            check_options(m, {"left", "right", "top", "bottom"})
            left = common.opt_num(m, "left", 0, minimum=0)
            right = common.opt_num(m, "right", 0, minimum=0)
            top = common.opt_num(m, "top", 0, minimum=0)
            bottom = common.opt_num(m, "bottom", 0, minimum=0)
            vals = [x0 + left, y0 + bottom, x1 - right, y1 - top]
            if vals[0] >= vals[2] or vals[1] >= vals[3]:
                raise invalid("the margins leave no visible page")
        state["boxes"][cur[k]] = {"kind": kind, "values": [round(v, 2) for v in vals]}
        ctx.count("pages_cropped")


def _overlay_from(e, what, defaults):
    check_options(e, {"op", "pages"} | OVERLAY_FIELDS)
    spec = {k: e[k] for k in OVERLAY_FIELDS if k in e}
    if spec.get("text") is None and spec.get("image") is None:
        raise invalid(f"`{what}` needs `text` or `image`")
    if spec.get("text") is not None and not isinstance(spec["text"], str):
        raise invalid("`text` must be a string")
    for k, v in defaults.items():
        spec.setdefault(k, v)
    return spec


def _add_overlays(state, e, ctx, spec, kind):
    cur = state["pages"]
    idx = page_indices(e.get("pages", "all"), len(cur), "pages")
    state.setdefault("overlays", [])
    under = kind == "underlay"
    for k in idx:
        state["overlays"].append((k, spec, under))
    ctx.count({"overlay": "overlays_planned", "underlay": "underlays_planned", "watermark": "watermarks_planned"}[kind], len(idx))


def e_overlay(state, e, ctx):
    _add_overlays(state, e, ctx, _overlay_from(e, "overlay", {"opacity": 1.0}), "overlay")


def e_underlay(state, e, ctx):
    _add_overlays(state, e, ctx, _overlay_from(e, "underlay", {"opacity": 1.0}), "underlay")


def e_watermark(state, e, ctx):
    _add_overlays(state, e, ctx, _overlay_from(e, "watermark", {"opacity": 0.2, "rotate": 45, "size": 72}), "watermark")


def e_fill_form(state, e, ctx):
    check_options(e, {"op", "fields"}, ("fields",))
    fields = opt_obj(e, "fields")
    if not fields:
        raise invalid("`fields` must be an object mapping field names to values")
    try:
        known = state["reader"].get_fields() or {}
    except Exception:  # noqa: BLE001
        known = {}
    if not known:
        raise invalid("the document has no form fields")
    values = {}
    for k, v in fields.items():
        check_str(k, "fields", max_len=500)
        if k not in known:
            raise invalid(f"the document has no form field `{common.clip(k, 60)}`")
        if v is None:
            values[k] = ""
        elif isinstance(v, bool):
            values[k] = "/Yes" if v else "/Off"
        elif isinstance(v, (str, int, float)):
            ctx.text(str(v))
            values[k] = str(v) if not isinstance(v, str) or not v.startswith("/") else v
        else:
            raise invalid(f"`fields.{common.clip(k, 60)}` must be a string, number, boolean or null")
    state.setdefault("form_values", {}).update(values)
    ctx.count("form_fields_filled", len(values))


def e_metadata(state, e, ctx):
    check_options(e, {"op", "set"} | set(META_KEYS) | {"remove"})
    if e.get("set") is not None:
        spec = opt_obj(e, "set")
    else:
        spec = {k: e[k] for k in (*META_KEYS, "remove") if k in e}
    if not spec:
        raise invalid("`metadata` needs at least one field or `remove: true`")
    check_options(spec, set(META_KEYS) | {"remove"})
    state["metadata"].update(spec)


def e_bookmarks(state, e, ctx):
    check_options(e, {"op", "items"})
    items = opt_list(e, "items", [], max_items=2000, item_type=dict)
    out = []
    for k, it in enumerate(items):
        check_options(it, {"title", "page", "depth"}, ("title", "page"))
        title = check_str(it["title"], f"items[{k}].title", max_len=500)
        ctx.text(title)
        page = opt_int(it, "page", required=True, minimum=1)
        out.append({"title": title, "page": page - 1, "depth": opt_int(it, "depth", 0, minimum=0, maximum=10)})
    state["outline"] = out
    ctx.count("bookmarks_set", len(out))


def e_attach(state, e, ctx):
    check_options(e, {"op", "name", "data", "file"})
    name = check_str(e.get("name", e.get("file")), "name", max_len=200)
    if "/" in name or "\\" in name or name in (".", "..") or any(ord(c) < 32 for c in name):
        raise invalid("`name` must be a plain file name")
    source = e.get("data")
    if source is None:
        raise invalid("`attach` needs `data` ({\"base64\": …} or a string)")
    data = common.to_bytes(source, "attach.data")
    if len(data) > ctx.max_attachment_bytes:
        raise limit(f"an attachment may be at most {ctx.max_attachment_bytes // common.MIB} MiB")
    if len(state["attachments_add"]) >= ctx.max_attachments:
        raise limit(f"at most {ctx.max_attachments} attachments may be added")
    state["attachments_add"].append({"name": name, "data": data})
    ctx.count("attachments_added")


def e_detach(state, e, ctx):
    check_options(e, {"op", "name"}, ("name",))
    name = check_str(e["name"], "name", max_len=200)
    try:
        names = state["reader"].attachments
    except Exception:  # noqa: BLE001
        names = {}
    if name not in names:
        raise invalid(f"the document has no attachment `{common.clip(name, 60)}`")
    state["attachments_remove"].add(name)
    state["attachments_keep"] = True
    ctx.count("attachments_removed")


def e_encrypt(state, e, ctx):
    check_options(e, {"op", "user_password", "owner_password", "algorithm", "permissions"})
    user = check_str(e.get("user_password", ""), "user_password", allow_empty=True, max_len=512)
    owner = check_str(e.get("owner_password", user), "owner_password", allow_empty=True, max_len=512)
    if not user and not owner:
        raise invalid("`encrypt` needs a `user_password` or an `owner_password`")
    algo = common.check_choice(e.get("algorithm", "rc4-128"), "algorithm", ("rc4-128", "rc4-40", "aes-128", "aes-256"))
    if algo.startswith("aes") and not _aes_available():
        raise invalid(f"`algorithm: \"{algo}\"` needs the optional cryptography package, which this build does not bundle; use `rc4-128`")
    pypdf_algo = {"aes-128": "AES-128", "aes-256": "AES-256", "rc4-128": "RC4-128", "rc4-40": "RC4-40"}[algo]
    flag = -1
    if e.get("permissions") is not None:
        perms = opt_obj(e, "permissions")
        check_options(perms, {"print", "modify", "copy", "annotate", "forms", "extract", "assemble", "print_high_quality"})
        for key, bit in (("print", 4), ("modify", 8), ("copy", 16), ("annotate", 32), ("forms", 256),
                         ("extract", 512), ("assemble", 1024), ("print_high_quality", 2048)):
            if perms.get(key) is False:
                flag &= ~bit
    state["encrypt"] = {"user_password": user, "owner_password": owner, "pypdf_algorithm": pypdf_algo, "permissions_flag": flag}
    ctx.count("encrypted")


def _aes_available():
    """Whether this build can write AES-encrypted PDFs: pypdf needs the optional `cryptography`
    package for AES (the pinned requirements do not include it; RC4 is done in pure Python)."""
    try:
        from pypdf._crypt_providers import aes_cbc_encrypt

        aes_cbc_encrypt(b"0" * 16, b"0" * 16, b"0" * 16)
        return True
    except Exception:  # noqa: BLE001
        return False


def e_decrypt(state, e, ctx):
    check_options(e, {"op"})
    if not state["reader"].is_encrypted:
        raise invalid("the document is not encrypted")
    ctx.count("decrypted")


def e_insert_blank(state, e, ctx):
    check_options(e, {"op", "at", "size", "width", "height", "orientation"})
    spec = {k: e[k] for k in ("size", "width", "height", "orientation") if k in e}
    w, h = page_size(spec if ("size" in spec or "width" in spec) else {"size": "A4"})
    at = opt_int(e, "at", len(state["pages"]) + 1, minimum=1, maximum=len(state["pages"]) + 1)
    state["pages"].insert(at - 1, ("blank", w, h))
    ctx.count("blank_pages_inserted")


def e_merge(state, e, ctx):
    check_options(e, {"op", "at", "document", "asset"}, ("document",))
    data = ctx.assets.resolve(e.get("document", e.get("asset")), "merge.document")
    other = open_reader(data, None, "merge document")
    n = len(other.pages)
    if len(state["pages"]) + n > ctx.max_pages:
        raise limit(f"the merged PDF would have more than {ctx.max_pages} pages")
    at = opt_int(e, "at", len(state["pages"]) + 1, minimum=1, maximum=len(state["pages"]) + 1)
    if state.get("extra") is None:
        state["extra"] = []
    for k in range(n):
        state["extra"].append(other.pages[k])
        state["pages"].insert(at - 1 + k, ("extra", len(state["extra"]) - 1))
    ctx.count("pages_merged", n)


EDITS = {
    "extract": e_extract, "remove": e_remove, "reorder": e_reorder, "rotate": e_rotate, "crop": e_crop,
    "overlay": e_overlay, "underlay": e_underlay, "watermark": e_watermark, "fill_form": e_fill_form,
    "metadata": e_metadata, "bookmarks": e_bookmarks, "attach": e_attach, "detach": e_detach,
    "encrypt": e_encrypt, "decrypt": e_decrypt, "insert_blank": e_insert_blank, "merge": e_merge,
}


def edit(req):
    o = req.options
    check_options(o, {"edits", "document", "password", "assets", "allow_loss", "properties"})
    _, reader = load_one(req, o)
    ctx = Ctx(req)
    total = check_pages(reader, ctx)
    edits = opt_list(o, "edits", [], max_items=ctx.max_ops, item_type=dict)
    state = {
        "reader": reader, "pages": list(range(total)), "rotation": {}, "boxes": {}, "outline": None,
        "metadata": {}, "encrypt": None, "attachments_add": [], "attachments_remove": set(), "attachments_keep": False,
        "form_values": {}, "overlays": [], "extra": None,
    }
    for i, e in enumerate(edits):
        if not isinstance(e, dict) or not isinstance(e.get("op"), str):
            raise invalid(f"edits[{i}] must be an object with an `op`")
        fn = EDITS.get(e["op"])
        if fn is None:
            raise invalid(f"edits[{i}]: unknown op `{common.clip(e['op'], 40)}`; known: {', '.join(sorted(EDITS))}")
        try:
            fn(state, e, ctx)
        except common.Fail as f:
            if f.code in ("invalid_options", "limit_exceeded"):
                raise common.Fail(f.code, f"edits[{i}] ({e['op']}): {f.message}")
            raise
        except (ValueError, TypeError, KeyError, IndexError) as ex:
            raise invalid(f"edits[{i}] ({e['op']}) could not be applied: {common.clip(ex, 160)}")
        ctx.count("edits_applied")
    if not state["pages"]:
        raise invalid("the edits leave the document with no pages")
    writer = new_writer(reader)
    for idx in state["pages"]:
        if isinstance(idx, tuple) and idx[0] == "blank":
            writer.add_blank_page(width=idx[1], height=idx[2])
            continue
        if isinstance(idx, tuple) and idx[0] == "extra":
            writer.add_page(state["extra"][idx[1]])
            continue
        page = reader.pages[idx]
        if idx in state["rotation"]:
            page.rotate(state["rotation"][idx])
        if idx in state["boxes"]:
            b = state["boxes"][idx]
            from pypdf.generic import FloatObject, NameObject, RectangleObject

            try:
                page[NameObject("/" + b["kind"])] = RectangleObject([FloatObject(v) for v in b["values"]])
            except Exception as ex:  # noqa: BLE001
                raise invalid(f"the {b['kind']} could not be set: {common.clip(ex, 160)}")
        writer.add_page(page)
    if state["overlays"]:
        overlay_pages(writer, state["overlays"], ctx)
    if state["outline"] is not None:
        for item in state["outline"]:
            if not 0 <= item["page"] < len(state["pages"]):
                raise invalid(f"a bookmark names page {item['page'] + 1}, but the result has {len(state['pages'])} page(s)")
            try:
                writer.add_outline_item(item["title"], item["page"])
            except Exception as ex:  # noqa: BLE001
                raise invalid(f"a bookmark could not be added: {common.clip(ex, 120)}")
    copy_metadata(reader, writer)
    if state["metadata"]:
        if state["metadata"].get("remove"):
            writer.metadata = None
        rest = {k: v for k, v in state["metadata"].items() if k != "remove"}
        if rest:
            set_metadata(ctx, writer, rest)
    for a in state["attachments_add"]:
        try:
            writer.add_attachment(a["name"], a["data"])
        except Exception as ex:  # noqa: BLE001
            raise invalid(f"the attachment `{common.clip(a['name'], 60)}` could not be added: {common.clip(ex, 120)}")
    try:
        existing = list(reader.attachments.items())
    except Exception:  # noqa: BLE001
        existing = []
    for name, blobs in existing:
        if name in state["attachments_remove"]:
            continue
        if any(a["name"] == name for a in state["attachments_add"]):
            continue
        for blob in blobs:
            try:
                writer.add_attachment(name, blob)
                ctx.count("attachments_copied")
            except Exception:  # noqa: BLE001
                warn(ctx.warnings, "attachment_not_copied", f"the attachment `{common.clip(name, 60)}` could not be carried over")
    if state["form_values"]:
        try:
            # The writer is a fresh document holding copies of the pages; it needs the source's
            # /AcroForm dictionary (the same indirect field objects the pages' widgets refer to).
            root_in = reader.trailer["/Root"]
            if "/AcroForm" in root_in:
                from pypdf.generic import NameObject

                # Copy the form dictionary (and the field objects it names) into the writer: the
                # widget annotations on the copied pages refer to the same field objects.
                writer._root_object[NameObject("/AcroForm")] = root_in.raw_get("/AcroForm").clone(writer)
            writer.update_page_form_field_values(None, state["form_values"], auto_regenerate=False)
        except Exception as ex:  # noqa: BLE001
            raise invalid(f"the form fields could not be filled: {common.clip(ex, 160)}")
    enc = state["encrypt"]
    if enc is not None:
        try:
            writer.encrypt(user_password=enc["user_password"], owner_password=enc["owner_password"], algorithm=enc["pypdf_algorithm"], permissions_flag=enc["permissions_flag"])
        except Exception as ex:  # noqa: BLE001
            raise invalid(f"the PDF could not be encrypted: {common.clip(ex, 160)}")
    elif reader.is_encrypted:
        # Decrypting: the output is written without encryption (or re-encrypted by a later `encrypt` edit).
        ctx.count("decrypted")
    try:
        writer.compress_identical_objects()
    except Exception:  # noqa: BLE001
        pass
    out = write_pdf(writer, ctx)
    ctx.count("pages_written", len(state["pages"]))
    return common.document_result(out, PDF, meta_of(ctx))


def run(req):
    op = req.operation
    fn = {
        "document.inspect": document_inspect, "forms.list": forms_list, "attachments.list": attachments_list,
        "pdf.merge": pdf_merge, "pdf.split": pdf_split, "pdf.edit": edit,
    }.get(op)
    if fn is None:
        raise common.unsupported("no such operation")
    return fn(req)
