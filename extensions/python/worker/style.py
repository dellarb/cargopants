"""Style values shared by the document engines (D101): colours, fonts, fills, borders,
alignment, number formats and measurement values, translated from the request's JSON to each
library's own objects. Every translation is strict: a wrong type or an unknown colour name is
`invalid_options`, and every limit is re-checked here."""

import re

from .common import check_options, invalid, is_int, is_number

# A colour: "#RRGGBB", "#AARRGGBB" (alpha first, Excel style), or one of the named colours.
NAMED = {
    "black": "000000", "white": "FFFFFF", "red": "FF0000", "green": "008000",
    "blue": "0000FF", "yellow": "FFFF00", "orange": "FFA500", "purple": "800080",
    "gray": "808080", "grey": "808080", "lightgray": "D3D3D3", "lightgrey": "D3D3D3",
    "darkgray": "A9A9A9", "darkgrey": "A9A9A9", "silver": "C0C0C0", "navy": "000080",
    "teal": "008080", "maroon": "800000", "olive": "808000", "lime": "00FF00",
    "aqua": "00FFFF", "cyan": "00FFFF", "fuchsia": "FF00FF", "magenta": "FF00FF",
    "pink": "FFC0CB", "brown": "A52A2A", "gold": "FFD700", "indigo": "4B0082",
    "violet": "EE82EE", "transparent": None,
}
_HEX = re.compile(r"^#?([0-9a-fA-F]{6}|[0-9a-fA-F]{8})$")


def colour(value, what="colour", *, allow_none=True):
    """'#RRGGBB' or a colour name -> 'RRGGBB' (upper case, no '#'). None for 'none'."""
    if value is None:
        if allow_none:
            return None
        raise invalid(f"`{what}` is required")
    if not isinstance(value, str):
        raise invalid(f"`{what}` must be a colour string such as \"#1F4E78\"")
    low = value.strip().lower()
    if low in ("none", "auto", ""):
        return None
    if low in NAMED:
        return NAMED[low]
    m = _HEX.match(value.strip())
    if not m:
        raise invalid(f"`{what}` is not a colour: use \"#RRGGBB\" or a colour name")
    h = m.group(1).upper()
    if len(h) == 8:
        # "#AARRGGBB": alpha first. Transparent is none; anything else drops alpha.
        if h[:2] == "00":
            return None
        return h[2:]
    return h


def argb(value, what="colour"):
    """'RRGGBB' (or None) -> 'AARRGGBB' for openpyxl."""
    c = colour(value, what)
    return None if c is None else "FF" + c


def hex6(value, what="colour"):
    """'RRGGBB' (or None) -> '#RRGGBB' for python-docx/python-pptx."""
    c = colour(value, what)
    return None if c is None else "#" + c


# ---------------------------------------------------------------- openpyxl style objects

def xlsx_side(spec, what):
    from openpyxl.styles import Side

    if not isinstance(spec, dict):
        raise invalid(f"`{what}` must be an object with style, color")
    check_options(spec, {"style", "color"})
    style = spec.get("style", "thin")
    if style not in ("thin", "medium", "thick", "double", "dotted", "dashed", "hair",
                     "mediumDashed", "dashDot", "mediumDashDot", "dashDotDot",
                     "mediumDashDotDot", "slantDashDot", "none"):
        raise invalid(f"`{what}.style` is not a border style")
    return Side(style=style, color=argb(spec.get("color", "#000000"), f"{what}.color"))


def xlsx_side_or_none(spec, what):
    if spec is None or spec is False:
        return None
    if spec is True:
        spec = {"style": "thin", "color": "#000000"}
    return xlsx_side(spec, what)


def xlsx_border(spec, what="border"):
    from openpyxl.styles import Border

    if not isinstance(spec, dict):
        raise invalid(f"`{what}` must be an object with left, right, top, bottom or diagonal")
    check_options(spec, {"left", "right", "top", "bottom", "diagonal", "diagonalUp", "diagonalDown"})
    kw = {k: xlsx_side_or_none(spec.get(k), f"{what}.{k}") for k in ("left", "right", "top", "bottom", "diagonal")}
    if spec.get("diagonalUp") is not None and not isinstance(spec["diagonalUp"], bool):
        raise invalid(f"`{what}.diagonalUp` must be true or false")
    if spec.get("diagonalDown") is not None and not isinstance(spec["diagonalDown"], bool):
        raise invalid(f"`{what}.diagonalDown` must be true or false")
    kw["diagonalUp"] = bool(spec.get("diagonalUp", False))
    kw["diagonalDown"] = bool(spec.get("diagonalDown", False))
    return Border(**kw)


def xlsx_fill(spec, what="fill"):
    from openpyxl.styles import PatternFill

    if not isinstance(spec, dict):
        raise invalid(f"`{what}` must be an object with color/pattern")
    check_options(spec, {"color", "pattern", "bg_color", "patternType"})
    fg = colour(spec.get("color"), f"{what}.color")
    pattern = spec.get("pattern") or spec.get("patternType") or "solid"
    if pattern not in ("solid", "gray125", "darkGray", "mediumGray", "lightGray", "gray0625",
                       "darkHorizontal", "darkVertical", "darkDown", "darkUp", "darkGrid",
                       "darkTrellis", "lightHorizontal", "lightVertical", "lightDown",
                       "lightUp", "lightGrid", "lightTrellis", "none"):
        raise invalid(f"`{what}.pattern` is not a fill pattern")
    if fg is None and pattern == "solid":
        return PatternFill(fill_type=None)
    bg = colour(spec.get("bg_color"), f"{what}.bg_color")
    kw = {"fill_type": None if pattern == "none" else pattern}
    if fg is not None:
        kw["fgColor"] = "FF" + fg
    if bg is not None:
        kw["bgColor"] = "FF" + bg
    return PatternFill(**kw)


def xlsx_font(spec, what="font"):
    from openpyxl.styles import Font

    if not isinstance(spec, dict):
        raise invalid(f"`{what}` must be an object")
    check_options(spec, {"name", "size", "bold", "italic", "underline", "strikethrough",
                         "color", "vertAlign", "family", "scheme", "charset", "outline", "shadow"})
    kw = {}
    for k in ("bold", "italic", "strikethrough", "outline", "shadow"):
        if k in spec and spec[k] is not None:
            if not isinstance(spec[k], bool):
                raise invalid(f"`{what}.{k}` must be true or false")
            kw[k] = spec[k]
    if spec.get("underline") is not None:
        u = spec["underline"]
        if u not in (True, False, "single", "double", "singleAccounting", "doubleAccounting", None):
            raise invalid(f"`{what}.underline` is not an underline style")
        kw["underline"] = "single" if u is True else ("none" if u is False else u)
    if spec.get("name") is not None:
        if not isinstance(spec["name"], str) or not spec["name"]:
            raise invalid(f"`{what}.name` must be a font name")
        kw["name"] = spec["name"][:64]
    if spec.get("size") is not None:
        size = spec["size"]
        if not is_number(size) or size <= 0 or size > 400:
            raise invalid(f"`{what}.size` must be a number of points (0–400)")
        kw["size"] = float(size)
    if spec.get("color") is not None:
        c = colour(spec["color"], f"{what}.color")
        if c is not None:
            kw["color"] = "FF" + c
    if spec.get("vertAlign") is not None:
        if spec["vertAlign"] not in ("baseline", "superscript", "subscript"):
            raise invalid(f"`{what}.vertAlign` must be baseline, superscript or subscript")
        kw["vertAlign"] = spec["vertAlign"]
    return Font(**kw)


ALIGN_H = ("left", "center", "right", "fill", "justify", "centerContinuous", "distributed", "general")
ALIGN_V = ("top", "center", "bottom", "justify", "distributed")


def xlsx_alignment(spec, what="alignment"):
    from openpyxl.styles import Alignment

    if not isinstance(spec, dict):
        raise invalid(f"`{what}` must be an object")
    check_options(spec, {"horizontal", "vertical", "wrap_text", "shrink_to_fit", "text_rotation",
                         "indent", "relativeIndent", "readingOrder", "justifyLastLine"})
    kw = {}
    if spec.get("horizontal") is not None:
        kw["horizontal"] = spec["horizontal"] if spec["horizontal"] in ALIGN_H else _bad(f"{what}.horizontal")
    if spec.get("vertical") is not None:
        kw["vertical"] = spec["vertical"] if spec["vertical"] in ALIGN_V else _bad(f"{what}.vertical")
    for k in ("wrap_text", "shrink_to_fit", "justifyLastLine"):
        if spec.get(k) is not None:
            if not isinstance(spec[k], bool):
                raise invalid(f"`{what}.{k}` must be true or false")
            kw[k] = spec[k]
    for k, lo, hi in (("text_rotation", 0, 180), ("indent", 0, 250), ("relativeIndent", -15, 15),
                      ("readingOrder", 0, 2)):
        if spec.get(k) is not None:
            v = spec[k]
            if not is_int(v) or v < lo or v > hi:
                raise invalid(f"`{what}.{k}` must be an integer between {lo} and {hi}")
            kw[k] = v
    return Alignment(**kw)


def _bad(what):
    raise invalid(f"`{what}` is not a supported value")


# ---------------------------------------------------------------- python-docx / pptx helpers

def docx_length(value, what, *, default=None, unit="pt"):
    """A measurement: a number (points by default) or {"value": n, "unit": "pt"|"cm"|"mm"|"in"|"emu"}."""
    from docx.shared import Cm, Emu, Inches, Mm, Pt

    if value is None:
        return default
    if is_number(value):
        v, u = float(value), unit
    elif isinstance(value, dict):
        check_options(value, {"value", "unit"})
        v = value.get("value")
        u = value.get("unit", unit)
        if not is_number(v):
            raise invalid(f"`{what}.value` must be a number")
        v = float(v)
    else:
        raise invalid(f"`{what}` must be a number of points or {{\"value\": n, \"unit\": \"pt\"|\"cm\"|\"mm\"|\"in\"|\"emu\"}}")
    conv = {"pt": Pt, "cm": Cm, "mm": Mm, "in": Inches, "emu": Emu}
    if u not in conv:
        raise invalid(f"`{what}` unit must be one of pt, cm, mm, in, emu")
    if abs(v) > 100000:
        raise invalid(f"`{what}` is out of range")
    return conv[u](v)


def pptx_length(value, what, *, default=None):
    """A measurement for python-pptx: numbers are points unless a unit object is given."""
    return docx_length(value, what, default=default, unit="pt")
