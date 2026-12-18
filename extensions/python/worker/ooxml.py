"""Office Open XML package guards shared by the three Office engines (D101).

The worker is passive: a package is opened from bytes, never executed. Macro-enabled packages
are refused for editing (the macros would be silently dropped or, worse, kept), and anything an
engine cannot round-trip is reported — `unsupported_content` unless the caller passes
`allow_loss: true`, then a warning that names what was lost."""

import io
import re
import zipfile

from . import common
from .common import lossy, warn

MACRO_TYPES = ("macroenabled", "vbaproject", "ms-office.vbaproject")


def read_names(data):
    with zipfile.ZipFile(io.BytesIO(data)) as zf:
        return [i.filename for i in zf.infolist()]


def content_types(data):
    """{part name or '.ext': content type} from [Content_Types].xml."""
    with zipfile.ZipFile(io.BytesIO(data)) as zf:
        try:
            raw = zf.read("[Content_Types].xml")
        except KeyError:
            raise common.malformed("the package has no [Content_Types].xml")
    out = {}
    for m in re.finditer(rb"<(Default|Override)\b([^>]*)>", raw):
        attrs = dict(re.findall(rb'(\w+)="([^"]*)"', m.group(2)))
        ct = attrs.get(b"ContentType", b"").decode("utf-8", "replace")
        key = attrs.get(b"PartName") or (b"." + attrs.get(b"Extension", b""))
        out[key.decode("utf-8", "replace")] = ct
    return out


def refuse_macros(data, what):
    names = [n.lower() for n in read_names(data)]
    if any("vbaproject" in n or n.endswith("vbadata.xml") for n in names):
        raise lossy(f"the {what} contains macros (VBA); macro-enabled documents are not supported and macros are never kept or run")
    for ct in content_types(data).values():
        low = ct.lower()
        if any(m in low for m in MACRO_TYPES):
            raise lossy(f"the {what} is a macro-enabled document; macro-enabled documents are not supported")


def signatures(data):
    return [n for n in read_names(data) if n.startswith("_xmlsignatures/") and n.endswith(".xml") and not n.endswith(".rels")]


# part-name patterns -> a short label, for what a round trip drops
KINDS = [
    ("activeX controls", r"/activeX/"),
    ("embedded objects", r"/embeddings/"),
    ("printer settings", r"printerSettings"),
    ("custom XML", r"^customXml/"),
    ("pivot tables", r"/pivot(Tables|Cache)/"),
    ("slicers", r"/slicer(s|Caches)/"),
    ("timelines", r"/timeline(s|Caches)/"),
    ("data model", r"^xl/model/"),
    ("connections", r"^xl/(connections\.xml|queryTables/)"),
    ("form controls", r"/ctrlProps/"),
    ("SmartArt diagrams", r"/diagrams/"),
    ("web extensions", r"^(xl|ppt|word)?/?webextensions/|^\[trash\]"),
    ("digital signatures", r"^_xmlsignatures/"),
    ("VML drawings", r"/vmlDrawing"),
    ("OLE objects", r"\.bin$"),
    ("chart style parts", r"/charts/(style|colors)\d*\.xml$"),
    ("thumbnail", r"^docProps/thumbnail"),
]


def kinds_present(names):
    found = {}
    for label, pat in KINDS:
        rx = re.compile(pat, re.I)
        hits = [n for n in names if rx.search(n)]
        if hits:
            found[label] = len(hits)
    return found


def lost_kinds(before_names, after_names, ignore=(), ignore_parts=()):
    """Kinds of content in the original package with fewer parts (or none) in the result.
    `ignore_parts` lists part names the call deliberately removed (a deleted slide's chart and
    its embedded workbook): they are not damage from the save."""
    drop = set(ignore_parts)
    before_names = [n for n in before_names if n not in drop]
    a, b = kinds_present(before_names), kinds_present(after_names)
    lost = []
    for label, n in a.items():
        if label in ignore:
            continue
        if b.get(label, 0) < n:
            lost.append((label, n - b.get(label, 0)))
    return lost


def enforce_fidelity(before, after, options, warnings, *, ignore=(), what="document", ignore_parts=()):
    """Refuse (or, with `allow_loss`, warn about) content the engine dropped on save."""
    allow = bool(options.get("allow_loss", False))
    lost = lost_kinds(read_names(before), read_names(after), ignore, ignore_parts)
    sigs = signatures(before)
    if sigs:
        if not allow:
            raise lossy(
                f"the {what} carries a digital signature, which any edit invalidates; "
                "pass `allow_loss: true` to produce an unsigned copy"
            )
        warn(warnings, "signature_invalidated", "the original digital signature is no longer valid on the edited document")
    if lost:
        parts = ", ".join(f"{label} ({n} part{'s' if n != 1 else ''})" for label, n in lost)
        if not allow:
            raise lossy(
                f"saving would drop content this engine cannot keep: {parts}; "
                "pass `allow_loss: true` to accept the loss"
            )
        warn(warnings, "content_dropped", f"the saved {what} no longer contains: {parts}")
    return lost


def check_signature_warning(data, warnings, what="document"):
    if signatures(data):
        warn(warnings, "signature_present", f"the {what} is digitally signed; editing invalidates the signature")
