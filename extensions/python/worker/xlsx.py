"""openpyxl operations (D101): XLSX inspection, creation, editing and template filling.

The workbook is opened from bytes and written back to bytes. Formulas are data: they are stored
as text and never calculated; cached values are read only when asked. Macros are refused,
external links are never followed, and anything openpyxl cannot keep on a round trip is refused
(`unsupported_content`) or, with `allow_loss: true`, reported as a warning."""

import copy
import datetime as dt
import io
import re

from . import common, ooxml, style as st
from .common import (check_options, check_str, invalid, limit, malformed, opt_bool, opt_int,
                     opt_list, opt_obj, opt_str, warn)

XLSX = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
MAX_ROW, MAX_COL = 1_048_576, 16_384
NAME_RE = re.compile(r"^[A-Za-z_\\][A-Za-z0-9_.]*$")
PLACEHOLDER = re.compile(r"\{\{\s*([A-Za-z0-9_.\- ]{1,100}?)\s*\}\}")
LINK_SCHEMES = ("http://", "https://", "mailto:", "tel:")
RISKY_FUNCS = re.compile(r"\b(WEBSERVICE|FILTERXML|CALL|REGISTER\.ID|EXEC|RTD)\s*\(|\|'|^=\s*cmd\b", re.I)


# ------------------------------------------------------------------------------ loading

class Ctx:
    def __init__(self, req, wb, data=None):
        self.req = req
        self.wb = wb
        self.original = data
        self.assets = common.Assets(req)
        self.warnings = []
        self.limits = req.limits
        self.max_cells = int(self.limits.get("max_cells", 200_000))
        self.max_ops = int(self.limits.get("max_operations", 2000))
        self.max_images = int(self.limits.get("max_images", 200))
        self.max_points = int(self.limits.get("max_series_points", 50_000))
        self.max_text = int(self.limits.get("max_text_chars", 4 * 1024 * 1024))
        self.cells_touched = 0
        self.text_chars = 0
        self.images_added = 0
        self.removed = set()
        self.summary = {}

    def count(self, key, n=1):
        self.summary[key] = self.summary.get(key, 0) + n

    def touch(self, n):
        self.cells_touched += n
        if self.cells_touched > self.max_cells:
            raise limit(f"the call touches more than {self.max_cells} cells")

    def text(self, s):
        self.text_chars += len(s)
        if self.text_chars > self.max_text:
            raise limit("the call supplies more text than the registered limit")


def load(req, data):
    import openpyxl

    if data[:8] == b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1":
        raise common.encrypted("the workbook is encrypted or in a legacy format; only unencrypted XLSX is supported")
    common.scan_package(data, req.limits, "workbook")
    names = ooxml.read_names(data)
    if "xl/workbook.xml" not in names:
        raise malformed("the file is a package but not an XLSX workbook")
    ooxml.refuse_macros(data, "workbook")
    try:
        wb = openpyxl.load_workbook(io.BytesIO(data), data_only=False, keep_vba=False, keep_links=True)
    except common.Fail:
        raise
    except Exception as e:  # noqa: BLE001
        raise malformed(f"the workbook could not be read: {common.clip(e, 160)}")
    return wb


def _save_in_memory(wb, buf):
    """openpyxl's writer spools each worksheet to a NamedTemporaryFile on disk before zipping
    (openpyxl.worksheet._writer.WorksheetWriter) when saving an ordinary workbook; the worker
    never writes a file (the launcher gives it RLIMIT_FSIZE 0). The worksheet writer already
    accepts a BytesIO `out` and reads it back in `read()`; write each sheet to memory and add
    it to the zip with `writestr` instead."""
    import openpyxl.writer.excel as xl
    from openpyxl.worksheet._writer import WorksheetWriter

    class InMemoryWorksheetWriter(WorksheetWriter):
        def __init__(self, ws):
            super().__init__(ws, out=io.BytesIO())

        def cleanup(self):  # nothing on disk to remove
            pass

    def write_worksheet(self, ws):
        ws._drawing = xl.SpreadsheetDrawing()
        ws._drawing.charts = ws._charts
        ws._drawing.images = ws._images
        if self.workbook.write_only:
            if not ws.closed:
                ws.close()
            writer = ws._writer
            self._archive.writestr(ws.path[1:], writer.read())
        else:
            writer = InMemoryWorksheetWriter(ws)
            writer.write()
            self._archive.writestr(ws.path[1:], writer.read())
        ws._rels = writer._rels
        self.manifest.append(ws)
        writer.cleanup()

    original = xl.ExcelWriter.write_worksheet
    xl.ExcelWriter.write_worksheet = write_worksheet
    try:
        wb.save(buf)
    finally:
        xl.ExcelWriter.write_worksheet = original


def save(ctx, ignore=()):
    wb = ctx.wb
    buf = io.BytesIO()
    try:
        _save_in_memory(wb, buf)
    except common.Fail:
        raise
    except Exception as e:  # noqa: BLE001
        raise invalid(f"the workbook could not be written: {common.clip(e, 160)}")
    out = buf.getvalue()
    common.check_output_size(out, ctx.limits)
    if ctx.original is not None:
        extra = set(ignore)
        if "sheet" in ctx.removed:
            extra |= {"VML drawings"}
        ooxml.enforce_fidelity(ctx.original, out, ctx.req.options, ctx.warnings, ignore=extra, what="workbook")
        scan_loose_features(ctx.original, ctx.warnings, ctx.req.options)
        charts = sum(1 for n in ooxml.read_names(ctx.original) if re.match(r"xl/charts/chart\d+\.xml$", n))
        if charts and "charts" not in ctx.removed:
            warn(ctx.warnings, "charts_rewritten",
                 f"{charts} existing chart(s) were re-serialised by openpyxl; their data and main settings are kept, fine formatting may differ")
    return out


def scan_loose_features(data, warnings, options):
    """Sheet-level XML features openpyxl does not keep (extensions, sparklines, drawing shapes)."""
    import zipfile

    found = set()
    with zipfile.ZipFile(io.BytesIO(data)) as zf:
        for info in zf.infolist():
            n = info.filename
            if re.match(r"xl/worksheets/sheet\d+\.xml$", n) and info.file_size < 64 * common.MIB:
                raw = zf.read(n)
                if b"<extLst" in raw:
                    if b"sparklineGroup" in raw:
                        found.add("sparklines")
                    if b"x14:conditionalFormatting" in raw or b"x14:dataValidation" in raw:
                        found.add("extended conditional formats or validations (x14)")
            elif re.match(r"xl/drawings/drawing\d+\.xml$", n) and info.file_size < 64 * common.MIB:
                raw = zf.read(n)
                if re.search(rb"<(xdr:)?(sp|cxnSp|grpSp)[ >]", raw):
                    found.add("drawing shapes and text boxes")
    if found:
        what = ", ".join(sorted(found))
        if not options.get("allow_loss", False):
            raise common.lossy(
                f"saving would drop content openpyxl cannot keep: {what}; pass `allow_loss: true` to accept the loss"
            )
        warn(warnings, "content_dropped", f"the saved workbook no longer contains: {what}")


# ------------------------------------------------------------------------------ references

def ref_bounds(text, what="range"):
    from openpyxl.utils.cell import range_boundaries

    if not isinstance(text, str) or not text or len(text) > 100:
        raise invalid(f"`{what}` must be a range such as \"A1:C10\"")
    t = text.replace("$", "")
    try:
        c1, r1, c2, r2 = range_boundaries(t)
    except Exception:  # noqa: BLE001
        raise invalid(f"`{what}` is not a valid range: {common.clip(text, 60)}")
    if c1 is None or r1 is None:
        # whole column / whole row ranges
        c1 = c1 or 1
        c2 = c2 or MAX_COL
        r1 = r1 or 1
        r2 = r2 or MAX_ROW
    if min(c1, r1) < 1 or c2 > MAX_COL or r2 > MAX_ROW or c1 > c2 or r1 > r2:
        raise invalid(f"`{what}` is outside the worksheet grid")
    return c1, r1, c2, r2


def cell_ref(text, what="cell"):
    c1, r1, c2, r2 = ref_bounds(text, what)
    if (c1, r1) != (c2, r2):
        raise invalid(f"`{what}` must be a single cell")
    return c1, r1


def sheet_of(ctx, name, what="sheet"):
    wb = ctx.wb
    if name is None:
        if len(wb.worksheets) == 0:
            raise invalid("the workbook has no worksheet")
        return wb.worksheets[0] if len(wb.worksheets) else None
    if isinstance(name, int) and not isinstance(name, bool):
        if 0 <= name < len(wb.worksheets):
            return wb.worksheets[name]
        raise invalid(f"`{what}` index {name} is out of range")
    if not isinstance(name, str):
        raise invalid(f"`{what}` must be a sheet name")
    if name not in wb.sheetnames:
        raise invalid(f"`{what}`: no sheet named `{common.clip(name, 60)}`")
    return wb[name]


def valid_title(title, what="name"):
    check_str(title, what, max_len=31)
    if re.search(r"[\[\]:*?/\\]", title) or title.startswith("'") or title.endswith("'"):
        raise invalid(f"`{what}` cannot contain [ ] : * ? / \\ or start or end with an apostrophe")
    return title


def split_ref(ctx, text, default_ws, what):
    """'Sheet'!A1:B2 or A1:B2 -> (worksheet, bounds)."""
    if not isinstance(text, str) or len(text) > 300:
        raise invalid(f"`{what}` must be a range reference such as \"Data!B2:B10\"")
    if "!" in text:
        sheet, rng = text.rsplit("!", 1)
        sheet = sheet.strip()
        if sheet.startswith("'") and sheet.endswith("'") and len(sheet) >= 2:
            sheet = sheet[1:-1].replace("''", "'")
        ws = sheet_of(ctx, sheet, what)
    else:
        ws, rng = default_ws, text
    return ws, ref_bounds(rng, what)


# ------------------------------------------------------------------------------ values

def to_cell_value(ctx, spec, what="value"):
    """(value, kind) for a JSON cell value: scalars, or {"formula"|"date"|"datetime"|"time"}."""
    if spec is None or isinstance(spec, bool):
        return spec, "plain"
    if isinstance(spec, (int, float)):
        if isinstance(spec, float) and (spec != spec or spec in (float("inf"), float("-inf"))):
            raise invalid(f"`{what}` is not a finite number")
        return spec, "plain"
    if isinstance(spec, str):
        ctx.text(spec)
        if len(spec) > 32767:
            raise invalid(f"`{what}` is longer than the 32,767 characters a cell holds")
        return spec, "text"
    if isinstance(spec, dict):
        if "formula" in spec:
            f = spec["formula"]
            if not isinstance(f, str) or not f.strip():
                raise invalid(f"`{what}.formula` must be a formula string")
            f = f.strip()
            if not f.startswith("="):
                f = "=" + f
            if len(f) > 8192:
                raise invalid(f"`{what}.formula` is longer than 8,192 characters")
            if RISKY_FUNCS.search(f):
                warn(ctx.warnings, "risky_formula",
                     f"formula `{common.clip(f, 60)}` calls a function that reaches outside the workbook; it is stored as text and never run here")
            if re.search(r"\[[^\]]*\.(xls|xlsx|xlsm|xlsb)[^\]]*\]|'?https?://|file:", f, re.I):
                warn(ctx.warnings, "external_reference_formula",
                     f"formula `{common.clip(f, 60)}` refers outside the workbook; it is stored as text and never evaluated here")
            ctx.text(f)
            return f, "formula"
        for key, parse in (("date", dt.date.fromisoformat), ("datetime", dt.datetime.fromisoformat),
                           ("time", dt.time.fromisoformat)):
            if key in spec:
                try:
                    return parse(spec[key]), "date"
                except Exception:  # noqa: BLE001
                    raise invalid(f"`{what}.{key}` must be an ISO 8601 {key}")
    raise invalid(f"`{what}` must be a string, number, boolean, null, or an object with `formula`, `date`, `datetime` or `time`")


def put_value(ctx, cell, spec, what):
    value, kind = to_cell_value(ctx, spec, what)
    try:
        cell.value = value
        if kind == "text":
            cell.data_type = "s"
    except Exception as e:  # noqa: BLE001
        raise invalid(f"`{what}` cannot be stored: {common.clip(e, 120)}")


def check_link(url, what):
    if not isinstance(url, str) or len(url) > 2000:
        raise invalid(f"`{what}` must be a link string")
    if url.startswith("#"):
        return url
    if not url.lower().startswith(LINK_SCHEMES):
        raise invalid(f"`{what}` must be an http, https, mailto or tel link, or a #location inside the workbook")
    return url


CELL_KEYS = {"value", "formula", "date", "datetime", "time", "style", "number_format", "hyperlink", "comment"}


def put_cell(ctx, ws, cell, spec, what):
    """A cell spec: a plain value, or an object with a value plus style, link and comment."""
    if isinstance(spec, dict) and (set(spec) & CELL_KEYS) and not (set(spec) & {"formula", "date", "datetime", "time"} and len(spec) == 1):
        check_options(spec, CELL_KEYS)
        inner = {k: spec[k] for k in ("formula", "date", "datetime", "time") if k in spec}
        if "value" in spec and inner:
            raise invalid(f"`{what}` has both `value` and `{next(iter(inner))}`")
        if "value" in spec:
            put_value(ctx, cell, spec["value"], what + ".value")
        elif inner:
            put_value(ctx, cell, inner, what)
        if spec.get("style") is not None:
            apply_style(ctx, [cell], spec["style"], what + ".style")
        if spec.get("number_format") is not None:
            cell.number_format = nfmt(spec["number_format"], what + ".number_format")
        if spec.get("hyperlink") is not None:
            link_cell(cell, spec["hyperlink"], what + ".hyperlink")
        if spec.get("comment") is not None:
            comment_cell(ctx, cell, spec["comment"], what + ".comment")
    else:
        put_value(ctx, cell, spec, what)


def nfmt(value, what):
    return check_str(value, what, max_len=255)


def link_cell(cell, url, what):
    if url is False:
        cell.hyperlink = None
        return
    cell.hyperlink = check_link(url, what)
    if cell.value is None:
        cell.value = url
    cell.style = "Hyperlink" if "Hyperlink" in cell.parent.parent.named_styles else cell.style


def comment_cell(ctx, cell, spec, what):
    from openpyxl.comments import Comment

    if spec is False or spec == "":
        cell.comment = None
        return
    if isinstance(spec, str):
        spec = {"text": spec}
    if not isinstance(spec, dict):
        raise invalid(f"`{what}` must be text or {{\"text\", \"author\"}}")
    check_options(spec, {"text", "author", "width", "height"})
    text = check_str(spec.get("text"), what + ".text", max_len=32767)
    ctx.text(text)
    c = Comment(text, check_str(spec.get("author", "Author"), what + ".author", max_len=100))
    if spec.get("width"):
        c.width = opt_int(spec, "width", minimum=50, maximum=2000)
    if spec.get("height"):
        c.height = opt_int(spec, "height", minimum=20, maximum=2000)
    cell.comment = c


# ------------------------------------------------------------------------------ styles

FONT_ATTRS = ("name", "size", "bold", "italic", "underline", "strikethrough", "color", "vertAlign", "outline", "shadow")
ALIGN_ATTRS = ("horizontal", "vertical", "wrap_text", "shrink_to_fit", "text_rotation", "indent", "relativeIndent", "readingOrder", "justifyLastLine")
STYLE_KEYS = {"font", "fill", "border", "alignment", "number_format", "protection", "named_style"}


def apply_style(ctx, cells, spec, what="style"):
    """Apply a style description to cells, changing only the aspects named in it."""
    if not isinstance(spec, dict):
        raise invalid(f"`{what}` must be an object")
    check_options(spec, STYLE_KEYS)
    from openpyxl.styles import Protection

    font = st.xlsx_font(spec["font"], what + ".font") if spec.get("font") is not None else None
    fill = st.xlsx_fill(spec["fill"], what + ".fill") if spec.get("fill") is not None else None
    border = st.xlsx_border(spec["border"], what + ".border") if spec.get("border") is not None else None
    align = st.xlsx_alignment(spec["alignment"], what + ".alignment") if spec.get("alignment") is not None else None
    fmt = nfmt(spec["number_format"], what + ".number_format") if spec.get("number_format") is not None else None
    prot = None
    if spec.get("protection") is not None:
        p = spec["protection"]
        check_options(p, {"locked", "hidden"})
        prot = Protection(locked=bool(p.get("locked", True)), hidden=bool(p.get("hidden", False)))
    named = spec.get("named_style")
    if named is not None and (not isinstance(named, str) or named not in ctx.wb.named_styles):
        raise invalid(f"`{what}.named_style` is not a style in the workbook")
    font_keys = [k for k in FONT_ATTRS if isinstance(spec.get("font"), dict) and spec["font"].get(k) is not None]
    align_keys = [k for k in ALIGN_ATTRS if isinstance(spec.get("alignment"), dict) and spec["alignment"].get(k) is not None]
    border_keys = [k for k in ("left", "right", "top", "bottom", "diagonal") if isinstance(spec.get("border"), dict) and k in spec["border"]]
    cache = {}
    from openpyxl.styles.cell_style import StyleArray

    for cell in cells:
        if cell._style is None:
            cell._style = StyleArray()
        key = tuple(cell._style)
        hit = cache.get(key)
        if hit is not None:
            cell._style = copy.copy(hit)
            continue
        if named:
            cell.style = named
        if font is not None:
            f = copy.copy(cell.font)
            for k in font_keys:
                setattr(f, k, getattr(font, k))
            cell.font = f
        if fill is not None:
            cell.fill = fill
        if border is not None:
            b = copy.copy(cell.border)
            for k in border_keys:
                setattr(b, k, getattr(border, k))
            cell.border = b
        if align is not None:
            a = copy.copy(cell.alignment)
            for k in align_keys:
                setattr(a, k, getattr(align, k))
            cell.alignment = a
        if fmt is not None:
            cell.number_format = fmt
        if prot is not None:
            cell.protection = prot
        cache[key] = copy.copy(cell._style)


def cells_in(ctx, ws, bounds):
    c1, r1, c2, r2 = bounds
    ctx.touch((c2 - c1 + 1) * (r2 - r1 + 1))
    for row in ws.iter_rows(min_row=r1, max_row=r2, min_col=c1, max_col=c2):
        for cell in row:
            yield cell


# ------------------------------------------------------------------------------ edit operations

def ws_arg(ctx, e, key="sheet"):
    return sheet_of(ctx, e.get(key), key)


def e_add_sheet(ctx, e):
    check_options(e, {"op", "name", "index", "state", "tab_color"}, ("name",))
    name = valid_title(e["name"], "name")
    if name.lower() in [s.lower() for s in ctx.wb.sheetnames]:
        raise invalid(f"a sheet named `{name}` already exists")
    if len(ctx.wb.worksheets) >= 255:
        raise limit("a workbook holds at most 255 sheets here")
    idx = e.get("index")
    ws = ctx.wb.create_sheet(title=name, index=opt_int(e, "index", minimum=0, maximum=len(ctx.wb.worksheets)))
    e_set_sheet(ctx, {"sheet": name, **{k: e[k] for k in ("state", "tab_color") if k in e}})
    ctx.count("sheets_added")
    return ws


def rewrite_sheet_refs(ctx, old, new):
    """Rewrite references to a renamed sheet in formulas, names, validations and chart series."""
    pat = re.compile(r"(?<![A-Za-z0-9_.])(?:'" + re.escape(old.replace("'", "''")) + r"'|" + re.escape(old) + r")!") if re.fullmatch(r"[A-Za-z_][A-Za-z0-9_.]*", old) else re.compile(r"'" + re.escape(old.replace("'", "''")) + r"'!")
    q = "'" + new.replace("'", "''") + "'!" if not re.fullmatch(r"[A-Za-z_][A-Za-z0-9_.]*", new) else new + "!"
    n = 0

    def fix(s):
        nonlocal n
        if not isinstance(s, str):
            return s
        out, k = pat.subn(lambda m: q, s)
        n += k
        return out
    for ws in ctx.wb.worksheets:
        for row in ws.iter_rows():
            for c in row:
                if isinstance(c.value, str) and (c.data_type == "f" or c.value.startswith("=")):
                    c.value = fix(c.value)
        for dv in ws.data_validations.dataValidation:
            dv.formula1, dv.formula2 = fix(dv.formula1), fix(dv.formula2)
        for rng in ws.conditional_formatting:
            for rule in rng.rules:
                rule.formula = [fix(f) for f in (rule.formula or [])]
        for ch in ws._charts:
            for s in getattr(ch, "series", []) or []:
                for attr in ("val", "cat", "xVal", "yVal"):
                    ref = getattr(s, attr, None)
                    for sub in ("numRef", "strRef"):
                        r = getattr(ref, sub, None) if ref is not None else None
                        if r is not None and r.f:
                            r.f = fix(r.f)
                if s.tx is not None and s.tx.strRef is not None:
                    s.tx.strRef.f = fix(s.tx.strRef.f)
    for dn in list(ctx.wb.defined_names.values()):
        dn.attr_text = fix(dn.attr_text)
    for ws in ctx.wb.worksheets:
        for dn in list(ws.defined_names.values()):
            dn.attr_text = fix(dn.attr_text)
    if n:
        ctx.count("references_rewritten", n)


def e_rename_sheet(ctx, e):
    check_options(e, {"op", "sheet", "new_name"}, ("sheet", "new_name"))
    ws = ws_arg(ctx, e)
    new = valid_title(e["new_name"], "new_name")
    if new.lower() != ws.title.lower() and new.lower() in [s.lower() for s in ctx.wb.sheetnames]:
        raise invalid(f"a sheet named `{new}` already exists")
    old = ws.title
    ws.title = new
    rewrite_sheet_refs(ctx, old, new)
    warn(ctx.warnings, "rename_scope", f"references to `{old}` in formulas, names, validations and chart series were rewritten; other places (pivot sources, external workbooks) were not")


def e_delete_sheet(ctx, e):
    check_options(e, {"op", "sheet"}, ("sheet",))
    ws = ws_arg(ctx, e)
    if len(ctx.wb.worksheets) == 1:
        raise invalid("a workbook must keep at least one sheet")
    refs = any(isinstance(c.value, str) and c.data_type in ("f", "s") and c.value.startswith("=") and ws.title in c.value
               for other in ctx.wb.worksheets if other is not ws for row in other.iter_rows() for c in row)
    ctx.wb.remove(ws)
    ctx.removed.add("sheet")
    ctx.count("sheets_deleted")
    if refs:
        warn(ctx.warnings, "dangling_references", f"formulas in other sheets still refer to the deleted sheet `{ws.title}`")


def e_move_sheet(ctx, e):
    check_options(e, {"op", "sheet", "index", "offset"}, ("sheet",))
    ws = ws_arg(ctx, e)
    pos = ctx.wb.worksheets.index(ws)
    if e.get("index") is not None:
        idx = opt_int(e, "index", minimum=0, maximum=len(ctx.wb.worksheets) - 1)
        off = idx - pos
    else:
        off = opt_int(e, "offset", required=True, minimum=-255, maximum=255)
        if not 0 <= pos + off < len(ctx.wb.worksheets):
            raise invalid("the sheet would move outside the workbook")
    ctx.wb.move_sheet(ws, offset=off)


def e_copy_sheet(ctx, e):
    check_options(e, {"op", "sheet", "new_name"}, ("sheet", "new_name"))
    ws = ws_arg(ctx, e)
    new = valid_title(e["new_name"], "new_name")
    if new.lower() in [s.lower() for s in ctx.wb.sheetnames]:
        raise invalid(f"a sheet named `{new}` already exists")
    ctx.touch(ws.max_row * ws.max_column)
    cp = ctx.wb.copy_worksheet(ws)
    cp.title = new
    if ws._charts or ws._images:
        warn(ctx.warnings, "copy_scope", "charts and images are not copied with a sheet")


def e_set_sheet(ctx, e):
    check_options(e, {"op", "sheet", "state", "tab_color", "zoom", "show_gridlines", "freeze_panes", "auto_filter",
                      "protection", "show_headers", "right_to_left"})
    ws = ws_arg(ctx, e)
    if e.get("state") is not None:
        ws.sheet_state = common.check_choice(e["state"], "state", ("visible", "hidden", "veryHidden"))
    if "tab_color" in e:
        c = st.colour(e["tab_color"], "tab_color")
        ws.sheet_properties.tabColor = None if c is None else "FF" + c
    if e.get("zoom") is not None:
        ws.sheet_view.zoomScale = opt_int(e, "zoom", minimum=10, maximum=400)
    if e.get("show_gridlines") is not None:
        ws.sheet_view.showGridLines = opt_bool(e, "show_gridlines")
    if e.get("show_headers") is not None:
        ws.sheet_view.showRowColHeaders = opt_bool(e, "show_headers")
    if e.get("right_to_left") is not None:
        ws.sheet_view.rightToLeft = opt_bool(e, "right_to_left")
    if "freeze_panes" in e:
        v = e["freeze_panes"]
        ws.freeze_panes = None if v in (None, False) else _cell_name(v, "freeze_panes")
    if "auto_filter" in e:
        v = e["auto_filter"]
        if v in (None, False):
            ws.auto_filter.ref = None
        else:
            ref_bounds(v, "auto_filter")
            ws.auto_filter.ref = v
    if e.get("protection") is not None:
        p = e["protection"]
        check_options(p, {"enabled"})
        ws.protection.sheet = bool(p.get("enabled", True))


def _cell_name(v, what):
    from openpyxl.utils import get_column_letter

    c, r = cell_ref(v, what)
    return f"{get_column_letter(c)}{r}"


def e_set_cells(ctx, e):
    check_options(e, {"op", "sheet", "cells"}, ("cells",))
    ws = ws_arg(ctx, e)
    cells = e["cells"]
    if not isinstance(cells, dict):
        raise invalid("`cells` must be an object mapping cell references to values")
    ctx.touch(len(cells))
    for ref, spec in cells.items():
        c, r = cell_ref(ref, f"cells.{common.clip(ref, 20)}")
        put_cell(ctx, ws, ws.cell(row=r, column=c), spec, f"cells.{ref}")
    ctx.count("cells_set", len(cells))


def e_set_range(ctx, e):
    check_options(e, {"op", "sheet", "start", "values", "style"}, ("values",))
    ws = ws_arg(ctx, e)
    vals = e["values"]
    if not isinstance(vals, list) or any(not isinstance(r, list) for r in vals):
        raise invalid("`values` must be a list of rows, each a list of values")
    c0, r0 = cell_ref(e.get("start", "A1"), "start")
    width = max((len(r) for r in vals), default=0)
    if r0 + len(vals) - 1 > MAX_ROW or c0 + width - 1 > MAX_COL:
        raise invalid("`values` extends outside the worksheet grid")
    ctx.touch(sum(len(r) for r in vals))
    touched = []
    for i, row in enumerate(vals):
        for j, spec in enumerate(row):
            cell = ws.cell(row=r0 + i, column=c0 + j)
            put_cell(ctx, ws, cell, spec, f"values[{i}][{j}]")
            touched.append(cell)
    if e.get("style") is not None:
        apply_style(ctx, touched, e["style"], "style")
    ctx.count("cells_set", len(touched))


def e_append_rows(ctx, e):
    check_options(e, {"op", "sheet", "rows", "style"}, ("rows",))
    ws = ws_arg(ctx, e)
    start = ws.max_row + 1 if ws.max_row > 1 or ws["A1"].value is not None else 1
    e_set_range(ctx, {"sheet": ws.title, "start": f"A{start}", "values": e["rows"], **({"style": e["style"]} if "style" in e else {})})


def e_clear_range(ctx, e):
    from openpyxl.styles.cell_style import StyleArray

    check_options(e, {"op", "sheet", "range", "contents", "styles"}, ("range",))
    ws = ws_arg(ctx, e)
    contents, styles = opt_bool(e, "contents", True), opt_bool(e, "styles", False)
    for cell in cells_in(ctx, ws, ref_bounds(e["range"], "range")):
        if contents:
            cell.value = None
            cell.hyperlink = None
            cell.comment = None
        if styles:
            cell._style = StyleArray()
    ctx.count("cells_cleared")


def e_style_range(ctx, e):
    check_options(e, {"op", "sheet", "range", "style"}, ("range", "style"))
    ws = ws_arg(ctx, e)
    cells = list(cells_in(ctx, ws, ref_bounds(e["range"], "range")))
    apply_style(ctx, cells, e["style"], "style")
    ctx.count("cells_styled", len(cells))


def e_merge(ctx, e):
    check_options(e, {"op", "sheet", "range"}, ("range",))
    ws = ws_arg(ctx, e)
    ref_bounds(e["range"], "range")
    ws.merge_cells(e["range"].replace("$", ""))


def e_unmerge(ctx, e):
    check_options(e, {"op", "sheet", "range"}, ("range",))
    ws = ws_arg(ctx, e)
    ref_bounds(e["range"], "range")
    try:
        ws.unmerge_cells(e["range"].replace("$", ""))
    except Exception:  # noqa: BLE001
        raise invalid("`range` is not a merged range of the sheet")


def e_dimensions(ctx, e):
    from openpyxl.utils import column_index_from_string, get_column_letter

    check_options(e, {"op", "sheet", "columns", "rows", "default_column_width", "default_row_height"})
    ws = ws_arg(ctx, e)
    for key, kind in (("columns", "col"), ("rows", "row")):
        spec = opt_obj(e, key, {})
        for name, dim in spec.items():
            check_options(dim, {"width", "height", "hidden", "outline_level", "best_fit"})
            if kind == "col":
                a, _, b = str(name).partition(":")
                try:
                    lo = column_index_from_string(a.upper())
                    hi = column_index_from_string(b.upper()) if b else lo
                except Exception:  # noqa: BLE001
                    raise invalid(f"`columns.{common.clip(name, 20)}` must be a column letter or a range such as \"A:C\"")
                if hi < lo or hi > MAX_COL:
                    raise invalid(f"`columns.{common.clip(name, 20)}` is not a valid column range")
                for idx in range(lo, hi + 1):
                    d = ws.column_dimensions[get_column_letter(idx)]
                    if dim.get("width") is not None:
                        d.width = common.opt_num(dim, "width", minimum=0, maximum=255)
                    if dim.get("hidden") is not None:
                        d.hidden = opt_bool(dim, "hidden")
                    if dim.get("outline_level") is not None:
                        d.outlineLevel = opt_int(dim, "outline_level", minimum=0, maximum=7)
            else:
                try:
                    idx = int(name)
                except Exception:  # noqa: BLE001
                    raise invalid(f"`rows.{common.clip(name, 20)}` must be a row number")
                if not 1 <= idx <= MAX_ROW:
                    raise invalid("row number outside the worksheet grid")
                d = ws.row_dimensions[idx]
                if dim.get("height") is not None:
                    d.height = common.opt_num(dim, "height", minimum=0, maximum=409)
                if dim.get("hidden") is not None:
                    d.hidden = opt_bool(dim, "hidden")
                if dim.get("outline_level") is not None:
                    d.outlineLevel = opt_int(dim, "outline_level", minimum=0, maximum=7)
    if e.get("default_column_width") is not None:
        ws.sheet_format.defaultColWidth = common.opt_num(e, "default_column_width", minimum=0, maximum=255)
    if e.get("default_row_height") is not None:
        ws.sheet_format.defaultRowHeight = common.opt_num(e, "default_row_height", minimum=0, maximum=409)


def _shift(ctx, e, kind, sign):
    check_options(e, {"op", "sheet", "at", "count"}, ("at",))
    ws = ws_arg(ctx, e)
    at = opt_int(e, "at", required=True, minimum=1, maximum=MAX_ROW if kind == "row" else MAX_COL)
    n = opt_int(e, "count", 1, minimum=1, maximum=10_000)
    ctx.touch(ws.max_row * ws.max_column // 4 + 1)
    fn = {("row", 1): ws.insert_rows, ("row", -1): ws.delete_rows, ("col", 1): ws.insert_cols, ("col", -1): ws.delete_cols}[(kind, sign)]
    fn(at, n)
    adjusted = bool(ws.merged_cells.ranges or ws.tables or ws.data_validations.dataValidation or ws.conditional_formatting
                    or any(c.data_type == "f" or (isinstance(c.value, str) and c.value.startswith("=")) for row in ws.iter_rows() for c in row))
    warn(ctx.warnings, "references_not_adjusted",
         f"{'inserted' if sign > 0 else 'deleted'} {n} {kind}{'s' if n != 1 else ''} at {at} in `{ws.title}`: formulas, merged ranges, tables, "
         "validations, conditional formats, names and charts are not renumbered" + ("; this sheet has some" if adjusted else ""))


def e_insert_rows(ctx, e): _shift(ctx, e, "row", 1)
def e_delete_rows(ctx, e): _shift(ctx, e, "row", -1)
def e_insert_cols(ctx, e): _shift(ctx, e, "col", 1)
def e_delete_cols(ctx, e): _shift(ctx, e, "col", -1)


def e_add_table(ctx, e):
    from openpyxl.worksheet.table import Table, TableStyleInfo

    check_options(e, {"op", "sheet", "name", "range", "style", "headers", "banded_rows", "banded_columns",
                      "first_column", "last_column", "totals_row", "auto_filter"}, ("name", "range"))
    ws = ws_arg(ctx, e)
    name = check_str(e["name"], "name", max_len=255)
    if not NAME_RE.match(name) or re.fullmatch(r"[A-Za-z]{1,3}\d+|[Rr]|[Cc]", name):
        raise invalid("`name` must start with a letter or underscore and hold letters, digits, underscores or dots, and must not look like a cell reference")
    for other in ctx.wb.worksheets:
        if name.lower() in [t.lower() for t in other.tables]:
            raise invalid(f"a table named `{name}` already exists")
    c1, r1, c2, r2 = ref_bounds(e["range"], "range")
    if r2 <= r1 and not e.get("headers"):
        raise invalid("a table needs a header row and at least one data row")
    headers = e.get("headers")
    if headers is not None:
        if not isinstance(headers, list) or len(headers) != c2 - c1 + 1 or not all(isinstance(h, str) and h for h in headers):
            raise invalid("`headers` must list one non-empty string per table column")
        for j, h in enumerate(headers):
            ws.cell(row=r1, column=c1 + j).value = h
    heads = [ws.cell(row=r1, column=c).value for c in range(c1, c2 + 1)]
    if not all(isinstance(h, str) and h for h in heads) or len({h.lower() for h in heads}) != len(heads):
        raise invalid("the table's first row must hold unique, non-empty text headers (or pass `headers`)")
    t = Table(displayName=name, name=name, ref=e["range"].replace("$", ""))
    t.tableStyleInfo = TableStyleInfo(name=opt_str(e, "style", "TableStyleMedium2"),
                                      showRowStripes=opt_bool(e, "banded_rows", True),
                                      showColumnStripes=opt_bool(e, "banded_columns", False),
                                      showFirstColumn=opt_bool(e, "first_column", False),
                                      showLastColumn=opt_bool(e, "last_column", False))
    if e.get("totals_row"):
        t.totalsRowCount = 1
    if e.get("auto_filter") is False:
        t.autoFilter = None
    ws.add_table(t)
    ctx.count("tables_added")


def e_remove_table(ctx, e):
    check_options(e, {"op", "name"}, ("name",))
    for ws in ctx.wb.worksheets:
        if e["name"] in ws.tables:
            del ws.tables[e["name"]]
            return
    raise invalid(f"no table named `{common.clip(e['name'], 60)}`")


def e_define_name(ctx, e):
    from openpyxl.workbook.defined_name import DefinedName

    check_options(e, {"op", "name", "ref", "sheet", "comment", "hidden"}, ("name", "ref"))
    name = check_str(e["name"], "name", max_len=255)
    if not NAME_RE.match(name) or re.fullmatch(r"[A-Za-z]{1,3}\d+|[Rr]|[Cc]", name):
        raise invalid("`name` must start with a letter or underscore, hold letters, digits, underscores or dots, and not look like a cell reference")
    ref = check_str(e["ref"], "ref", max_len=1000)
    if "[" in ref:
        raise invalid("`ref` cannot refer to another workbook")
    dn = DefinedName(name, attr_text=ref.lstrip("="), hidden=bool(e.get("hidden", False)) or None,
                     comment=opt_str(e, "comment", max_len=255))
    if e.get("sheet") is not None:
        ws = ws_arg(ctx, e)
        ws.defined_names[name] = dn
    else:
        ctx.wb.defined_names[name] = dn
    ctx.count("names_defined")


def e_remove_name(ctx, e):
    check_options(e, {"op", "name", "sheet"}, ("name",))
    scope = ws_arg(ctx, e).defined_names if e.get("sheet") is not None else ctx.wb.defined_names
    if e["name"] not in scope:
        raise invalid(f"no defined name `{common.clip(e['name'], 60)}` in that scope")
    del scope[e["name"]]


def e_validation(ctx, e):
    from openpyxl.worksheet.datavalidation import DataValidation

    check_options(e, {"op", "sheet", "range", "type", "operator", "formula1", "formula2", "values", "allow_blank",
                      "show_dropdown", "error_title", "error", "prompt_title", "prompt", "error_style"}, ("range", "type"))
    ws = ws_arg(ctx, e)
    kind = common.check_choice(e["type"], "type", ("list", "whole", "decimal", "date", "time", "textLength", "custom"))
    f1 = e.get("formula1")
    if kind == "list" and e.get("values") is not None:
        vals = opt_list(e, "values", max_items=200, item_type=str)
        if any("," in v or '"' in v for v in vals):
            raise invalid("list `values` cannot contain commas or quotes; use `formula1` with a range instead")
        f1 = '"' + ",".join(vals) + '"'
        if len(f1) > 257:
            raise invalid("an inline list is limited to 255 characters; use `formula1` with a range")
    if f1 is None:
        raise invalid("`formula1` (or `values` for a list) is required")
    kw = {}
    if e.get("operator") is not None:
        kw["operator"] = common.check_choice(e["operator"], "operator", ("between", "notBetween", "equal", "notEqual", "lessThan", "lessThanOrEqual", "greaterThan", "greaterThanOrEqual"))
    dv = DataValidation(type=kind, formula1=str(f1), formula2=(None if e.get("formula2") is None else str(e["formula2"])),
                        allow_blank=opt_bool(e, "allow_blank", True), showDropDown=(False if opt_bool(e, "show_dropdown", True) else True),
                        errorTitle=opt_str(e, "error_title", max_len=32), error=opt_str(e, "error", max_len=255),
                        promptTitle=opt_str(e, "prompt_title", max_len=32), prompt=opt_str(e, "prompt", max_len=255),
                        showErrorMessage=True, showInputMessage=e.get("prompt") is not None, **kw)
    if e.get("error_style") is not None:
        dv.errorStyle = common.check_choice(e["error_style"], "error_style", ("stop", "warning", "information"))
    ref_bounds(e["range"], "range")
    ws.add_data_validation(dv)
    dv.add(e["range"].replace("$", ""))
    ctx.count("validations_added")


def _diff_style(spec, what):
    from openpyxl.styles.differential import DifferentialStyle

    if spec is None:
        return None
    check_options(spec, {"font", "fill", "border"})
    return DifferentialStyle(font=st.xlsx_font(spec["font"], what + ".font") if spec.get("font") else None,
                             fill=_dxf_fill(spec["fill"], what + ".fill") if spec.get("fill") else None,
                             border=st.xlsx_border(spec["border"], what + ".border") if spec.get("border") else None)


def _dxf_fill(spec, what):
    from openpyxl.styles import PatternFill

    c = st.colour(spec.get("color"), what + ".color")
    return PatternFill(start_color="FF" + c, end_color="FF" + c, fill_type="solid") if c else PatternFill(fill_type=None)


def e_conditional_format(ctx, e):
    from openpyxl.formatting.rule import (CellIsRule, ColorScaleRule, DataBarRule, FormulaRule, IconSetRule, Rule)

    check_options(e, {"op", "sheet", "range", "rule"}, ("range", "rule"))
    ws = ws_arg(ctx, e)
    ref_bounds(e["range"], "range")
    r = e["rule"]
    if not isinstance(r, dict):
        raise invalid("`rule` must be an object")
    kind = common.check_choice(r.get("type"), "rule.type", ("cell_is", "expression", "color_scale", "data_bar", "icon_set", "top10", "contains_text"))
    sty = r.get("style")
    stop = opt_bool(r, "stop_if_true", False)
    if kind == "cell_is":
        check_options(r, {"type", "operator", "formula", "style", "stop_if_true"}, ("operator", "formula"))
        d = _diff_style(sty, "rule.style")
        rule = CellIsRule(operator=common.check_choice(r["operator"], "rule.operator", ("between", "notBetween", "equal", "notEqual", "lessThan", "lessThanOrEqual", "greaterThan", "greaterThanOrEqual")),
                          formula=[str(f) for f in opt_list(r, "formula", max_items=2)], stopIfTrue=stop,
                          font=d.font if d else None, fill=d.fill if d else None, border=d.border if d else None)
    elif kind == "expression":
        check_options(r, {"type", "formula", "style", "stop_if_true"}, ("formula",))
        d = _diff_style(sty, "rule.style")
        f = r["formula"]
        rule = FormulaRule(formula=[str(f) if isinstance(f, str) else str(f[0])], stopIfTrue=stop,
                           font=d.font if d else None, fill=d.fill if d else None, border=d.border if d else None)
    elif kind == "color_scale":
        check_options(r, {"type", "colors", "types", "values"}, ("colors",))
        cols = opt_list(r, "colors", max_items=3)
        if len(cols) not in (2, 3):
            raise invalid("`rule.colors` takes two or three colours")
        cols = ["FF" + st.colour(c, "rule.colors") for c in cols]
        types = r.get("types") or (["min", "max"] if len(cols) == 2 else ["min", "percentile", "max"])
        vals = r.get("values") or ([None, None] if len(cols) == 2 else [None, 50, None])
        if len(types) != len(cols) or len(vals) != len(cols):
            raise invalid("`rule.types` and `rule.values` must match `rule.colors` in length")
        if len(cols) == 2:
            rule = ColorScaleRule(start_type=types[0], start_value=vals[0], start_color=cols[0], end_type=types[1], end_value=vals[1], end_color=cols[1])
        else:
            rule = ColorScaleRule(start_type=types[0], start_value=vals[0], start_color=cols[0], mid_type=types[1], mid_value=vals[1], mid_color=cols[1],
                                  end_type=types[2], end_value=vals[2], end_color=cols[2])
    elif kind == "data_bar":
        check_options(r, {"type", "color", "show_value", "min", "max"}, ("color",))
        rule = DataBarRule(start_type="min", end_type="max", color="FF" + st.colour(r["color"], "rule.color"), showValue=opt_bool(r, "show_value", True))
    elif kind == "icon_set":
        check_options(r, {"type", "icon_style", "values", "show_value", "reverse"})
        rule = IconSetRule(r.get("icon_style", "3TrafficLights1"), "percent", r.get("values", [0, 33, 67]), showValue=opt_bool(r, "show_value", True), reverse=opt_bool(r, "reverse", False))
    elif kind == "top10":
        check_options(r, {"type", "rank", "bottom", "percent", "style"}, ("rank",))
        d = _diff_style(sty, "rule.style")
        rule = Rule(type="top10", rank=opt_int(r, "rank", required=True, minimum=1, maximum=1000), bottom=opt_bool(r, "bottom", False), percent=opt_bool(r, "percent", False), dxf=d)
    else:
        check_options(r, {"type", "text", "style"}, ("text",))
        d = _diff_style(sty, "rule.style")
        first = e["range"].replace("$", "").split(":")[0]
        txt = r["text"].replace('"', '""')
        rule = Rule(type="containsText", operator="containsText", text=r["text"], dxf=d, formula=[f'NOT(ISERROR(SEARCH("{txt}",{first})))'])
    ws.conditional_formatting.add(e["range"].replace("$", ""), rule)
    ctx.count("conditional_formats_added")


def e_clear_conditional_formats(ctx, e):
    from openpyxl.formatting.formatting import ConditionalFormattingList

    check_options(e, {"op", "sheet"})
    ws_arg(ctx, e).conditional_formatting = ConditionalFormattingList()


def e_page_setup(ctx, e):
    from openpyxl.worksheet.pagebreak import Break

    check_options(e, {"op", "sheet", "orientation", "paper_size", "scale", "fit_to_width", "fit_to_height", "margins", "print_area",
                      "print_title_rows", "print_title_cols", "header", "footer", "center_horizontally", "center_vertically",
                      "gridlines", "row_breaks", "column_breaks", "black_and_white"})
    ws = ws_arg(ctx, e)
    if e.get("orientation") is not None:
        ws.page_setup.orientation = common.check_choice(e["orientation"], "orientation", ("portrait", "landscape"))
    if e.get("paper_size") is not None:
        names = {"letter": 1, "legal": 5, "a3": 8, "a4": 9, "a5": 11, "tabloid": 3}
        v = e["paper_size"]
        ws.page_setup.paperSize = names[v.lower()] if isinstance(v, str) and v.lower() in names else opt_int(e, "paper_size", minimum=1, maximum=118)
    if e.get("scale") is not None:
        ws.page_setup.scale = opt_int(e, "scale", minimum=10, maximum=400)
    if e.get("fit_to_width") is not None or e.get("fit_to_height") is not None:
        ws.sheet_properties.pageSetUpPr = ws.sheet_properties.pageSetUpPr or __import__("openpyxl").worksheet.properties.PageSetupProperties()
        ws.sheet_properties.pageSetUpPr.fitToPage = True
        ws.page_setup.fitToWidth = opt_int(e, "fit_to_width", 1, minimum=0, maximum=32767)
        ws.page_setup.fitToHeight = opt_int(e, "fit_to_height", 1, minimum=0, maximum=32767)
    if e.get("margins") is not None:
        m = e["margins"]
        check_options(m, {"left", "right", "top", "bottom", "header", "footer"})
        for k, v in m.items():
            setattr(ws.page_margins, k, common.opt_num(m, k, minimum=0, maximum=20))
    if "print_area" in e:
        ws.print_area = None if e["print_area"] in (None, False) else _print_area(e["print_area"])
    if e.get("print_title_rows") is not None:
        ws.print_title_rows = check_str(e["print_title_rows"], "print_title_rows", max_len=20)
    if e.get("print_title_cols") is not None:
        ws.print_title_cols = check_str(e["print_title_cols"], "print_title_cols", max_len=20)
    for key, hf in (("header", ws.oddHeader), ("footer", ws.oddFooter)):
        if e.get(key) is not None:
            spec = e[key]
            check_options(spec, {"left", "center", "right"})
            for pos in ("left", "center", "right"):
                if spec.get(pos) is not None:
                    ctx.text(spec[pos])
                    getattr(hf, pos).text = check_str(spec[pos], f"{key}.{pos}", allow_empty=True, max_len=255)
    if e.get("center_horizontally") is not None:
        ws.print_options.horizontalCentered = opt_bool(e, "center_horizontally")
    if e.get("center_vertically") is not None:
        ws.print_options.verticalCentered = opt_bool(e, "center_vertically")
    if e.get("gridlines") is not None:
        ws.print_options.gridLines = opt_bool(e, "gridlines")
    if e.get("black_and_white") is not None:
        ws.page_setup.blackAndWhite = opt_bool(e, "black_and_white")
    for key, coll in (("row_breaks", ws.row_breaks), ("column_breaks", ws.col_breaks)):
        for n in opt_list(e, key, [], max_items=1000):
            coll.append(Break(id=opt_int({"v": n}, "v", minimum=1, maximum=MAX_ROW)))


def _print_area(v):
    if isinstance(v, list):
        return ",".join(_print_area(x) for x in v)
    ref_bounds(v, "print_area")
    return v.replace("$", "")


def e_properties(ctx, e):
    check_options(e, {"op", "title", "creator", "subject", "description", "keywords", "category", "last_modified_by", "language", "created", "modified", "content_status", "custom"})
    p = ctx.wb.properties
    for k in ("title", "creator", "subject", "description", "keywords", "category", "last_modified_by", "language", "content_status"):
        if k in e:
            v = e[k]
            if v is not None:
                ctx.text(check_str(v, k, allow_empty=True, max_len=2000))
            setattr(p, {"last_modified_by": "lastModifiedBy", "content_status": "contentStatus"}.get(k, k), v)
    for k in ("created", "modified"):
        if e.get(k) is not None:
            try:
                setattr(p, k, dt.datetime.fromisoformat(e[k]))
            except Exception:  # noqa: BLE001
                raise invalid(f"`{k}` must be an ISO 8601 datetime")
    if e.get("custom") is not None:
        from openpyxl.packaging.custom import StringProperty

        c = opt_obj(e, "custom")
        if len(c) > 100:
            raise limit("at most 100 custom properties per call")
        for name, val in c.items():
            check_str(name, "custom name", max_len=255)
            check_str(val, f"custom.{name}", allow_empty=True, max_len=2000)
            p_list = ctx.wb.custom_doc_props
            p_list.append(StringProperty(name=name, value=val)) if name not in [x.name for x in p_list.props] else None


def e_hyperlink(ctx, e):
    check_options(e, {"op", "sheet", "cell", "url", "text"}, ("cell", "url"))
    ws = ws_arg(ctx, e)
    c, r = cell_ref(e["cell"], "cell")
    cell = ws.cell(row=r, column=c)
    if e.get("text") is not None:
        put_value(ctx, cell, e["text"], "text")
    link_cell(cell, e["url"], "url")


def e_comment(ctx, e):
    check_options(e, {"op", "sheet", "cell", "comment", "text", "author"}, ("cell",))
    ws = ws_arg(ctx, e)
    c, r = cell_ref(e["cell"], "cell")
    spec = e.get("comment")
    if spec is None:
        spec = {"text": e.get("text", ""), "author": e.get("author", "Author")} if e.get("text") else False
    comment_cell(ctx, ws.cell(row=r, column=c), spec, "comment")


def _image_obj(ctx, ref, e):
    from openpyxl.drawing.image import Image

    data = ctx.assets.resolve(ref, "image")
    check_image(data, ctx)
    img = Image(io.BytesIO(data))
    if e.get("width") is not None:
        img.width = opt_int(e, "width", minimum=1, maximum=10_000)
    if e.get("height") is not None:
        img.height = opt_int(e, "height", minimum=1, maximum=10_000)
    return img


def check_image(data, ctx):
    from PIL import Image as PILImage

    try:
        PILImage.MAX_IMAGE_PIXELS = 50_000_000
        with PILImage.open(io.BytesIO(data)) as im:
            fmt = im.format
            w, h = im.size
            if w * h > 50_000_000:
                raise limit("an image has more than 50 megapixels")
            im.verify()
    except common.Fail:
        raise
    except Exception:  # noqa: BLE001
        raise invalid("an image asset is not a readable PNG, JPEG, GIF or BMP image")
    if fmt not in ("PNG", "JPEG", "GIF", "BMP"):
        raise invalid(f"an image asset is {fmt}; PNG, JPEG, GIF and BMP are supported")
    return fmt


def e_add_image(ctx, e):
    check_options(e, {"op", "sheet", "anchor", "image", "width", "height", "name"}, ("anchor", "image"))
    ws = ws_arg(ctx, e)
    ctx.images_added += 1
    if ctx.images_added > ctx.max_images or len(ws._images) + 1 > ctx.max_images:
        raise limit(f"at most {ctx.max_images} images may be added")
    img = _image_obj(ctx, e["image"], e)
    ws.add_image(img, _cell_name(e["anchor"], "anchor"))
    ctx.count("images_added")


def e_remove_images(ctx, e):
    check_options(e, {"op", "sheet"}, ("sheet",))
    ws = ws_arg(ctx, e)
    ctx.count("images_removed", len(ws._images))
    ws._images = []
    ctx.removed.add("images")


def e_remove_charts(ctx, e):
    check_options(e, {"op", "sheet", "index"}, ("sheet",))
    ws = ws_arg(ctx, e)
    if e.get("index") is not None:
        i = opt_int(e, "index", minimum=0, maximum=max(len(ws._charts) - 1, 0))
        if i >= len(ws._charts):
            raise invalid("no chart at that index")
        del ws._charts[i]
        ctx.count("charts_removed")
    else:
        ctx.count("charts_removed", len(ws._charts))
        ws._charts = []


def e_add_chart(ctx, e):
    from openpyxl.chart import (AreaChart, BarChart, DoughnutChart, LineChart, PieChart, RadarChart, Reference, ScatterChart, Series)

    check_options(e, {"op", "sheet", "anchor", "type", "grouping", "title", "x_title", "y_title", "series", "categories",
                      "width", "height", "legend", "data_labels", "style", "horizontal"}, ("anchor", "type", "series"))
    ws = ws_arg(ctx, e)
    kind = common.check_choice(e["type"], "type", ("bar", "column", "line", "pie", "doughnut", "area", "scatter", "radar"))
    series = opt_list(e, "series", max_items=50, item_type=dict)
    if not series:
        raise invalid("`series` needs at least one series")
    chart = {"bar": BarChart, "column": BarChart, "line": LineChart, "pie": PieChart, "doughnut": DoughnutChart,
             "area": AreaChart, "scatter": ScatterChart, "radar": RadarChart}[kind]()
    if kind in ("bar", "column"):
        chart.type = "bar" if (kind == "bar" or e.get("horizontal")) else "col"
    if e.get("grouping") is not None and hasattr(chart, "grouping"):
        g = common.check_choice(e["grouping"], "grouping", ("clustered", "stacked", "percentStacked", "standard"))
        chart.grouping = g
        if g in ("stacked", "percentStacked") and hasattr(chart, "overlap"):
            chart.overlap = 100
    if e.get("title") is not None:
        chart.title = check_str(e["title"], "title", max_len=255)
    if kind not in ("pie", "doughnut"):
        if e.get("x_title") is not None:
            chart.x_axis.title = check_str(e["x_title"], "x_title", max_len=255)
        if e.get("y_title") is not None:
            chart.y_axis.title = check_str(e["y_title"], "y_title", max_len=255)
        # openpyxl 3.1 hides axes unless told otherwise
        try:
            chart.x_axis.delete = False
            chart.y_axis.delete = False
        except AttributeError:
            pass
    if e.get("style") is not None:
        chart.style = opt_int(e, "style", minimum=1, maximum=48)
    w = common.opt_num(e, "width", 15, minimum=3, maximum=60)
    h = common.opt_num(e, "height", 7.5, minimum=3, maximum=40)
    chart.width, chart.height = w, h
    legend = e.get("legend", "r")
    if legend in (None, False, "none"):
        chart.legend = None
    else:
        chart.legend.position = common.check_choice(legend, "legend", ("r", "l", "t", "b", "tr"))
    points = 0
    cats = None
    if e.get("categories") is not None:
        cws, (c1, r1, c2, r2) = split_ref(ctx, e["categories"], ws, "categories")
        cats = Reference(cws, min_col=c1, min_row=r1, max_col=c2, max_row=r2)
        points += (c2 - c1 + 1) * (r2 - r1 + 1)
    for i, s in enumerate(series):
        check_options(s, {"title", "values", "categories", "x_values", "color", "smooth", "title_ref"}, ("values",))
        vws, (c1, r1, c2, r2) = split_ref(ctx, s["values"], ws, f"series[{i}].values")
        n = (c2 - c1 + 1) * (r2 - r1 + 1)
        points += n
        if points > ctx.max_points:
            raise limit(f"a chart may plot at most {ctx.max_points} points")
        vals = Reference(vws, min_col=c1, min_row=r1, max_col=c2, max_row=r2)
        if kind == "scatter":
            if s.get("x_values") is None:
                raise invalid(f"series[{i}].x_values is required for a scatter chart")
            xws, (a1, b1, a2, b2) = split_ref(ctx, s["x_values"], ws, f"series[{i}].x_values")
            ser = Series(vals, Reference(xws, min_col=a1, min_row=b1, max_col=a2, max_row=b2), title=s.get("title"))
            ser.marker.symbol = "circle"
            if not s.get("line", False):
                ser.graphicalProperties.line.noFill = True
        else:
            ser = Series(vals, title=s.get("title") if isinstance(s.get("title"), str) else None)
            sc = s.get("categories")
            if sc is not None:
                sws, (a1, b1, a2, b2) = split_ref(ctx, sc, ws, f"series[{i}].categories")
                from openpyxl.chart.data_source import AxDataSource, StrRef
                from openpyxl.utils import quote_sheetname, get_column_letter
                ser.cat = AxDataSource(strRef=StrRef(f=f"{quote_sheetname(sws.title)}!${get_column_letter(a1)}${b1}:${get_column_letter(a2)}${b2}"))
        if s.get("color") is not None and kind not in ("pie", "doughnut"):
            col = st.colour(s["color"], f"series[{i}].color")
            ser.graphicalProperties.solidFill = col
            ser.graphicalProperties.line.solidFill = col
        if s.get("smooth") is not None and hasattr(ser, "smooth"):
            ser.smooth = bool(s["smooth"])
        chart.series.append(ser)
    if cats is not None and kind != "scatter":
        chart.set_categories(cats)
    if e.get("data_labels"):
        from openpyxl.chart.label import DataLabelList

        chart.dataLabels = DataLabelList()
        chart.dataLabels.showVal = True
    ws.add_chart(chart, _cell_name(e["anchor"], "anchor"))
    ctx.count("charts_added")


EDITS = {
    "add_sheet": e_add_sheet, "rename_sheet": e_rename_sheet, "delete_sheet": e_delete_sheet, "move_sheet": e_move_sheet,
    "copy_sheet": e_copy_sheet, "set_sheet": e_set_sheet, "set_cells": e_set_cells, "set_range": e_set_range,
    "append_rows": e_append_rows, "clear_range": e_clear_range, "style_range": e_style_range, "merge": e_merge,
    "unmerge": e_unmerge, "dimensions": e_dimensions, "insert_rows": e_insert_rows, "delete_rows": e_delete_rows,
    "insert_cols": e_insert_cols, "delete_cols": e_delete_cols, "add_table": e_add_table, "remove_table": e_remove_table,
    "define_name": e_define_name, "remove_name": e_remove_name, "validation": e_validation,
    "conditional_format": e_conditional_format, "clear_conditional_formats": e_clear_conditional_formats,
    "page_setup": e_page_setup, "properties": e_properties, "hyperlink": e_hyperlink, "comment": e_comment,
    "add_image": e_add_image, "remove_images": e_remove_images, "add_chart": e_add_chart, "remove_charts": e_remove_charts,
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
        except (ValueError, TypeError, KeyError, AttributeError) as ex:
            raise invalid(f"edits[{i}] ({e['op']}) could not be applied: {common.clip(ex, 160)}")


# ------------------------------------------------------------------------------ create / edit / fill

def create(req):
    import openpyxl

    o = req.options
    check_options(o, {"sheets", "edits", "properties", "assets", "allow_loss"})
    wb = openpyxl.Workbook()
    ctx = Ctx(req, wb)
    sheets = opt_list(o, "sheets", ["Sheet"], max_items=255)
    if not sheets:
        raise invalid("`sheets` needs at least one sheet")
    first = True
    for i, sh in enumerate(sheets):
        spec = {"name": sh} if isinstance(sh, str) else sh
        if not isinstance(spec, dict):
            raise invalid(f"sheets[{i}] must be a name or an object")
        check_options(spec, {"name", "rows", "start", "style", "state", "tab_color", "columns", "freeze_panes", "auto_filter"}, ("name",))
        name = valid_title(spec["name"], f"sheets[{i}].name")
        if name.lower() in [s.lower() for s in wb.sheetnames] and not (first and wb.sheetnames == ["Sheet"]):
            raise invalid(f"sheets[{i}]: duplicate sheet name `{name}`")
        if first:
            wb.active.title = name
            first = False
        else:
            wb.create_sheet(name)
        if spec.get("rows") is not None:
            e_set_range(ctx, {"sheet": name, "values": spec["rows"], "start": spec.get("start", "A1"),
                              **({"style": spec["style"]} if "style" in spec else {})})
        sheet_opts = {k: spec[k] for k in ("state", "tab_color", "freeze_panes", "auto_filter") if k in spec}
        if sheet_opts:
            e_set_sheet(ctx, {"sheet": name, **sheet_opts})
        if spec.get("columns") is not None:
            e_dimensions(ctx, {"sheet": name, "columns": spec["columns"]})
    if o.get("properties") is not None:
        e_properties(ctx, {"op": "properties", **o["properties"]})
    apply_edits(ctx, opt_list(o, "edits", [], max_items=ctx.max_ops))
    if not wb.properties.creator or wb.properties.creator == "openpyxl":
        wb.properties.creator = "Document extension"
    data = save(ctx)
    return common.document_result(data, XLSX, doc_meta(ctx))


def doc_meta(ctx):
    meta = {}
    if ctx.warnings:
        meta["warnings"] = ctx.warnings[:50]
    if ctx.summary:
        meta["summary"] = ctx.summary
    return meta or None


def edit(req):
    o = req.options
    check_options(o, {"edits", "document", "assets", "allow_loss", "properties"})
    data = common.one_document(req, o)
    wb = load(req, data)
    ctx = Ctx(req, wb, data)
    ooxml.check_signature_warning(data, ctx.warnings, "workbook")
    if o.get("properties") is not None:
        e_properties(ctx, {"op": "properties", **o["properties"]})
    apply_edits(ctx, opt_list(o, "edits", [], max_items=ctx.max_ops))
    out = save(ctx)
    return common.document_result(out, XLSX, doc_meta(ctx))


def lookup(values, path, what):
    cur = values
    for part in path.split("."):
        if isinstance(cur, dict) and part in cur:
            cur = cur[part]
        elif isinstance(cur, list) and part.isdigit() and int(part) < len(cur):
            cur = cur[int(part)]
        else:
            raise KeyError(path)
    return cur


def is_typed(v):
    return isinstance(v, dict) and set(v) in ({"formula"}, {"date"}, {"datetime"}, {"time"})


def fill_text(ctx, text, values, missing, miss, what):
    """Substitute `{{key}}` in a string. Returns (new value or text, changed)."""
    ms = list(PLACEHOLDER.finditer(text))
    if not ms:
        return text, False
    whole = len(ms) == 1 and ms[0].group(0) == text.strip()
    out, last, changed = [], 0, False
    for m in ms:
        key = m.group(1).strip()
        try:
            v = lookup(values, key, what)
        except KeyError:
            miss.add(key)
            if missing == "keep":
                continue
            v = None if missing == "empty" else ""
            if missing == "error":
                continue
        if whole and (is_typed(v) or isinstance(v, (int, float, bool))) :
            return v, True
        if isinstance(v, (dict, list)):
            raise invalid(f"placeholder `{key}` is a structure; use a dotted path to a single value")
        if is_typed(v):
            v = next(iter(v.values()))
        s = "" if v is None else (str(v).lower() if isinstance(v, bool) else str(v))
        ctx.text(s)
        out.append(text[last:m.start()])
        out.append(s)
        last = m.end()
        changed = True
    if not changed:
        return text, False
    out.append(text[last:])
    return "".join(out), True


def fill(req):
    o = req.options
    check_options(o, {"values", "missing", "sheets", "repeat", "edits", "document", "assets", "allow_loss", "properties"})
    data = common.one_document(req, o)
    wb = load(req, data)
    ctx = Ctx(req, wb, data)
    ooxml.check_signature_warning(data, ctx.warnings, "workbook")
    values = opt_obj(o, "values", {})
    missing = common.check_choice(o.get("missing", "error"), "missing", ("error", "keep", "empty"))
    only = opt_list(o, "sheets", None, max_items=255, item_type=str)
    scope = [ws for ws in wb.worksheets if only is None or ws.title in only]
    if only is not None:
        for name in only:
            sheet_of(ctx, name, "sheets")
    for i, rep in enumerate(opt_list(o, "repeat", [], max_items=50, item_type=dict)):
        repeat_rows(ctx, rep, i)
    miss = set()
    filled = 0
    for ws in scope:
        for row in ws.iter_rows():
            for cell in row:
                v = cell.value
                if not isinstance(v, str) or "{{" not in v:
                    continue
                if cell.data_type == "f" or (isinstance(v, str) and v.startswith("=")):
                    warn(ctx.warnings, "formula_placeholder", f"{ws.title}!{cell.coordinate}: a placeholder inside a formula is not filled")
                    continue
                new, changed = fill_text(ctx, v, values, missing, miss, ws.title)
                if changed:
                    if is_typed(new):
                        put_value(ctx, cell, new, f"{ws.title}!{cell.coordinate}")
                    else:
                        cell.value = new
                        if isinstance(new, str):
                            cell.data_type = "s"
                    filled += 1
                ctx.touch(0)
        for hf in (ws.oddHeader, ws.oddFooter, ws.evenHeader, ws.evenFooter, ws.firstHeader, ws.firstFooter):
            for pos in ("left", "center", "right"):
                part = getattr(hf, pos)
                if part.text and "{{" in part.text:
                    new, changed = fill_text(ctx, part.text, values, missing, miss, ws.title)
                    if changed and isinstance(new, str):
                        part.text = new
                        filled += 1
    for ws in scope:
        for row in ws.iter_rows():
            for cell in row:
                if cell.comment is not None and "{{" in (cell.comment.text or ""):
                    new, changed = fill_text(ctx, cell.comment.text, values, missing, miss, ws.title)
                    if changed and isinstance(new, str):
                        from openpyxl.comments import Comment

                        cell.comment = Comment(new, cell.comment.author or "Author", height=cell.comment.height, width=cell.comment.width)
                        filled += 1
    if miss and missing == "error":
        raise invalid("no value for placeholder(s): " + ", ".join(sorted(miss)[:20]) + "; supply them in `values` or set `missing` to `keep` or `empty`")
    if miss:
        warn(ctx.warnings, "placeholders_unfilled", f"{len(miss)} placeholder(s) without a value were {'left as written' if missing == 'keep' else 'emptied'}: {', '.join(sorted(miss)[:20])}")
    ctx.count("placeholders_filled", filled)
    if o.get("properties") is not None:
        e_properties(ctx, {"op": "properties", **o["properties"]})
    apply_edits(ctx, opt_list(o, "edits", [], max_items=ctx.max_ops))
    return common.document_result(save(ctx), XLSX, doc_meta(ctx))


def repeat_rows(ctx, rep, i):
    """Clone a template row once per item, filling `{{key.field}}` placeholders in each copy."""
    from openpyxl.utils import get_column_letter

    check_options(rep, {"sheet", "row", "key", "items"}, ("row", "key", "items"))
    ws = sheet_of(ctx, rep.get("sheet"), "sheet")
    row = opt_int(rep, "row", required=True, minimum=1, maximum=MAX_ROW)
    key = check_str(rep["key"], "key", max_len=100)
    items = opt_list(rep, "items", max_items=5000, item_type=dict)
    cols = range(1, ws.max_column + 1)
    ctx.touch(len(items) * len(cols))
    template = [ws.cell(row=row, column=c) for c in cols]
    snap = [(c.value, c.data_type, copy.copy(c._style), c.number_format) for c in template]
    height = ws.row_dimensions[row].height
    if len(items) > 1:
        ws.insert_rows(row + 1, len(items) - 1)
        warn(ctx.warnings, "references_not_adjusted", f"repeat[{i}]: rows below `{ws.title}!{row}` moved down; formulas, merged ranges and tables below were not renumbered")
    for n, item in enumerate(items or [{}]):
        rr = row + n
        for c, (val, dtype, sty, fmt) in zip(cols, snap):
            cell = ws.cell(row=rr, column=c)
            cell._style = copy.copy(sty)
            if height:
                ws.row_dimensions[rr].height = height
            if isinstance(val, str) and dtype != "f" and "{{" in val:
                miss = set()
                new, changed = fill_text(ctx, val, {key: item}, "keep", miss, ws.title)
                real = {m for m in miss if not m.startswith(key + ".")}
                cell.value = new if changed else val
                if isinstance(cell.value, str):
                    cell.data_type = "s"
                elif is_typed(cell.value):
                    put_value(ctx, cell, cell.value, f"repeat[{i}]")
                missing_keys = [m for m in miss if m.startswith(key + ".")]
                if missing_keys:
                    raise invalid(f"repeat[{i}].items[{n}] has no value for `{missing_keys[0]}`")
            else:
                cell.value = val
    ctx.count("rows_repeated", len(items))


# ------------------------------------------------------------------------------ inspection

def jv(v):
    if isinstance(v, (dt.datetime, dt.date, dt.time)):
        return v.isoformat()
    if isinstance(v, (int, float, bool)) or v is None or isinstance(v, str):
        return v
    if isinstance(v, dt.timedelta):
        return v.total_seconds()
    return str(v)


def style_summary(cell):
    f, fl, a, b = cell.font, cell.fill, cell.alignment, cell.border
    out = {}
    font = {}
    if f.name:
        font["name"] = f.name
    if f.sz:
        font["size"] = f.sz
    for k, attr in (("bold", "b"), ("italic", "i"), ("strikethrough", "strike")):
        if getattr(f, attr):
            font[k] = True
    if f.u:
        font["underline"] = f.u
    if f.color is not None and getattr(f.color, "rgb", None) and isinstance(f.color.rgb, str):
        font["color"] = "#" + f.color.rgb[-6:]
    if font:
        out["font"] = font
    if fl.fill_type == "solid" and fl.fgColor is not None and isinstance(fl.fgColor.rgb, str):
        out["fill"] = {"color": "#" + fl.fgColor.rgb[-6:]}
    al = {k: getattr(a, k) for k in ("horizontal", "vertical", "wrap_text", "indent") if getattr(a, k)}
    if al:
        out["alignment"] = al
    bd = {s: getattr(b, s).style for s in ("left", "right", "top", "bottom") if getattr(b, s) is not None and getattr(b, s).style}
    if bd:
        out["border"] = bd
    return out


def anchor_of(obj):
    a = getattr(obj, "anchor", None)
    try:
        m = a._from
        from openpyxl.utils import get_column_letter

        return f"{get_column_letter(m.col + 1)}{m.row + 1}"
    except Exception:  # noqa: BLE001
        return a if isinstance(a, str) else None


def chart_title(ch):
    try:
        t = ch.title
        if t is None:
            return None
        if isinstance(t, str):
            return t
        return "".join(r.t for p in t.tx.rich.p for r in (p.r or []))
    except Exception:  # noqa: BLE001
        return None


def sheet_info(ctx, ws, detail=True):
    info = {"name": ws.title, "index": ctx.wb.worksheets.index(ws) if ws in ctx.wb.worksheets else None,
            "state": ws.sheet_state, "dimensions": ws.dimensions, "max_row": ws.max_row, "max_column": ws.max_column}
    if not detail:
        return info
    formulas = comments = links = 0
    for row in ws.iter_rows():
        for c in row:
            if c.data_type == "f" or (isinstance(c.value, str) and c.value.startswith("=")):
                formulas += 1
            if c.comment is not None:
                comments += 1
            if c.hyperlink is not None:
                links += 1
    info.update({"formulas": formulas, "comments": comments, "hyperlinks": links,
                 "merged_ranges": [str(r) for r in ws.merged_cells.ranges][:500],
                 "freeze_panes": ws.freeze_panes, "auto_filter": ws.auto_filter.ref,
                 "protected": bool(ws.protection.sheet),
                 "tab_color": ("#" + ws.sheet_properties.tabColor.rgb[-6:]) if ws.sheet_properties.tabColor is not None and isinstance(ws.sheet_properties.tabColor.rgb, str) else None,
                 "tables": [{"name": t.displayName, "ref": t.ref, "style": t.tableStyleInfo.name if t.tableStyleInfo else None,
                             "columns": [c.name for c in t.tableColumns], "totals_row": bool(t.totalsRowCount)} for t in ws.tables.values()],
                 "data_validations": [{"range": str(dv.sqref), "type": dv.type, "operator": dv.operator, "formula1": dv.formula1, "formula2": dv.formula2,
                                       "allow_blank": dv.allow_blank} for dv in ws.data_validations.dataValidation][:200],
                 "conditional_formats": [{"range": str(r.sqref), "rules": [x.type for x in r.rules]} for r in ws.conditional_formatting][:200],
                 "charts": [{"type": type(c).__name__, "title": chart_title(c), "anchor": anchor_of(c), "series": len(getattr(c, "series", []) or [])} for c in ws._charts],
                 "images": [{"anchor": anchor_of(i), "width": i.width, "height": i.height, "format": getattr(i, "format", None)} for i in ws._images],
                 "page_setup": {"orientation": ws.page_setup.orientation, "paper_size": ws.page_setup.paperSize, "scale": ws.page_setup.scale,
                                "fit_to_width": ws.page_setup.fitToWidth, "fit_to_height": ws.page_setup.fitToHeight,
                                "fit_to_page": bool(ws.sheet_properties.pageSetUpPr and ws.sheet_properties.pageSetUpPr.fitToPage),
                                "margins": {k: getattr(ws.page_margins, k) for k in ("left", "right", "top", "bottom", "header", "footer")}},
                 "print_area": ws.print_area if ws.print_area else None,
                 "print_title_rows": ws.print_title_rows, "print_title_cols": ws.print_title_cols,
                 "header_footer": {k: v for k, v in {"header": {p: getattr(ws.oddHeader, p).text for p in ("left", "center", "right") if getattr(ws.oddHeader, p).text},
                                                      "footer": {p: getattr(ws.oddFooter, p).text for p in ("left", "center", "right") if getattr(ws.oddFooter, p).text}}.items() if v},
                 "columns": {k: {"width": d.width, "hidden": d.hidden} for k, d in list(ws.column_dimensions.items())[:200] if d.width or d.hidden},
                 })
    return info


def inspect(req):
    o = req.options
    check_options(o, {"detail", "sheet", "document"})
    data = common.one_document(req, o)
    wb = load(req, data)
    ctx = Ctx(req, wb, data)
    warnings = ctx.warnings
    ooxml.check_signature_warning(data, warnings, "workbook")
    only = o.get("sheet")
    sheets = [sheet_of(ctx, only)] if only is not None else wb.worksheets
    detail = opt_bool(o, "detail", True)
    names = []
    for n, dn in wb.defined_names.items():
        names.append({"name": n, "ref": dn.attr_text, "scope": "workbook", "hidden": bool(dn.hidden)})
    for ws in wb.worksheets:
        for n, dn in ws.defined_names.items():
            names.append({"name": n, "ref": dn.attr_text, "scope": ws.title})
    p = wb.properties
    kinds = ooxml.kinds_present(ooxml.read_names(data))
    for label, n in kinds.items():
        if label in ("digital signatures", "chart style parts", "thumbnail"):
            continue
        warn(warnings, "not_preserved_on_edit", f"the workbook contains {label} ({n} part{'s' if n != 1 else ''}) that editing would drop")
    result = {"format": "xlsx", "sheet_count": len(wb.worksheets), "sheets": [sheet_info(ctx, ws, detail) for ws in sheets],
              "defined_names": names[:1000],
              "properties": {k: jv(v) for k, v in {"title": p.title, "creator": p.creator, "subject": p.subject, "description": p.description,
                                                   "keywords": p.keywords, "category": p.category, "last_modified_by": p.lastModifiedBy,
                                                   "created": p.created, "modified": p.modified}.items() if v is not None},
              "named_styles": list(wb.named_styles)[:100],
              "external_links": len(wb._external_links),
              "engine": "openpyxl", "engine_version": __import__("openpyxl").__version__}
    return common.json_result(result, warnings)


def read_cells(req):
    o = req.options
    check_options(o, {"sheet", "range", "include", "cached", "include_empty", "max_cells", "document"})
    data = common.one_document(req, o)
    wb = load(req, data)
    ctx = Ctx(req, wb, data)
    ws = sheet_of(ctx, o.get("sheet"))
    include = set(opt_list(o, "include", ["value"], max_items=8, item_type=str))
    bad = include - {"value", "style", "comment", "hyperlink"}
    if bad:
        raise invalid(f"unknown `include` entry: {sorted(bad)[0]}")
    cap = opt_int(o, "max_cells", 10_000, minimum=1, maximum=ctx.max_cells)
    cached = None
    if opt_bool(o, "cached", False):
        import openpyxl

        cached = openpyxl.load_workbook(io.BytesIO(data), data_only=True, keep_links=False)[ws.title]
    rng = o.get("range") or ws.dimensions
    c1, r1, c2, r2 = ref_bounds(rng, "range")
    r2, c2 = min(r2, max(ws.max_row, 1)), min(c2, max(ws.max_column, 1))
    out, truncated = [], False
    empty = opt_bool(o, "include_empty", False)
    for row in ws.iter_rows(min_row=r1, max_row=r2, min_col=c1, max_col=c2):
        for c in row:
            if c.value is None and not empty and c.comment is None:
                continue
            if len(out) >= cap:
                truncated = True
                break
            item = {"ref": c.coordinate}
            if c.data_type == "f" or (isinstance(c.value, str) and c.value.startswith("=")):
                item.update({"formula": c.value, "type": "formula"})
                if cached is not None:
                    item["cached_value"] = jv(cached[c.coordinate].value)
            else:
                item.update({"value": jv(c.value), "type": {"s": "text", "n": "number", "b": "boolean", "d": "date", "e": "error", "inlineStr": "text"}.get(c.data_type, c.data_type)})
            item["number_format"] = c.number_format
            if "style" in include:
                item["style"] = style_summary(c)
            if "comment" in include and c.comment is not None:
                item["comment"] = {"text": c.comment.text, "author": c.comment.author}
            if "hyperlink" in include and c.hyperlink is not None:
                item["hyperlink"] = c.hyperlink.target or c.hyperlink.location
            out.append(item)
        if truncated:
            break
    result = {"sheet": ws.title, "range": rng, "cells": out, "truncated": truncated}
    return common.json_result(result, ctx.warnings)


def run(req):
    op = req.operation
    if op == "workbook.inspect":
        return inspect(req)
    if op == "cells.read":
        return read_cells(req)
    if op == "workbook.create":
        return create(req)
    if op == "workbook.edit":
        return edit(req)
    if op == "template.fill":
        return fill(req)
    raise common.unsupported("no such operation")
