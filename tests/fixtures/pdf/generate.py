#!/usr/bin/env python3
"""Deterministic synthetic PDF fixtures for the PDF Reader add-on tests (stdlib only).

Run `python3 tests/fixtures/pdf/generate.py` to rewrite the *.pdf files next to this script.
Everything here is invented data: no real person, company or document.
"""
import hashlib
import struct
import sys
import zlib
from pathlib import Path

OUT = Path(__file__).resolve().parent


class Pdf:
    def __init__(self, version="1.7"):
        self.version = version
        self.objs = {}
        self.next = 1

    def reserve(self):
        n = self.next
        self.next += 1
        return n

    def put(self, n, body):
        if isinstance(body, str):
            body = body.encode("latin-1")
        self.objs[n] = body
        return n

    def add(self, body):
        return self.put(self.reserve(), body)

    def stream(self, dictionary, data, compress=False, n=None):
        if compress:
            data = zlib.compress(data, 9)
            dictionary += " /Filter /FlateDecode"
        head = f"<< {dictionary} /Length {len(data)} >>\nstream\n".encode("latin-1")
        body = head + data + b"\nendstream"
        return self.put(n, body) if n else self.add(body)

    def build(self, root, info=None, trailer_extra=""):
        out = bytearray(f"%PDF-{self.version}\n%\xe2\xe3\xcf\xd3\n".encode("latin-1"))
        offsets = {}
        for n in sorted(self.objs):
            offsets[n] = len(out)
            out += f"{n} 0 obj\n".encode() + self.objs[n] + b"\nendobj\n"
        xref = len(out)
        size = max(self.objs) + 1
        out += f"xref\n0 {size}\n".encode()
        out += b"0000000000 65535 f \n"
        for n in range(1, size):
            if n in offsets:
                out += f"{offsets[n]:010d} 00000 n \n".encode()
            else:
                out += b"0000000000 65535 f \n"
        trailer = f"<< /Size {size} /Root {root} 0 R"
        if info:
            trailer += f" /Info {info} 0 R"
        trailer += f" {trailer_extra} >>"
        out += f"trailer\n{trailer}\nstartxref\n{xref}\n%%EOF\n".encode()
        return bytes(out)


def text_stream(lines, size=12, x=72, y=720, leading=18, mcid_start=None):
    """Helvetica text lines; with mcid_start each line is marked content for the struct tree."""
    parts = []
    for i, line in enumerate(lines):
        esc = line.replace("\\", "\\\\").replace("(", "\\(").replace(")", "\\)")
        body = f"BT /F1 {size} Tf {x} {y - i * leading} Td ({esc}) Tj ET\n"
        if mcid_start is not None:
            body = f"/P <</MCID {mcid_start + i}>> BDC\n" + body + "EMC\n"
        parts.append(body)
    return "".join(parts).encode("latin-1")


def font(pdf):
    return pdf.add("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>")


def invoice():
    """Digital two-page invoice: metadata, outline, links, annotations, tagged structure, rotation."""
    p = Pdf()
    f = font(p)
    c1 = p.stream("", text_stream([
        "Invoice INV-2026-0042",
        "Bill to: Example Trading B.V.",
        "Item: Consulting hours x 10",
        "Total due: 1,234.50 EUR",
        "Caf\xe9 \x80 pay online",
    ], mcid_start=0))
    c2 = p.stream("", text_stream([
        "Terms and conditions",
        "Payment within 30 days of the invoice date.",
    ], mcid_start=0))
    pages = p.reserve()
    page1 = p.reserve()
    page2 = p.reserve()
    link_uri = p.add(
        "<< /Type /Annot /Subtype /Link /Rect [72 520 220 540] /Border [0 0 0] "
        "/A << /S /URI /URI (https://example.invalid/pay) >> >>")
    link_goto = p.add(
        f"<< /Type /Annot /Subtype /Link /Rect [72 480 220 500] /Border [0 0 0] /Dest [{page2} 0 R /XYZ 72 700 0] >>")
    note = p.add(
        "<< /Type /Annot /Subtype /Text /Rect [300 700 320 720] /Contents (Check the PO number) "
        "/T (Reviewer One) /M (D:20260102030405Z) /Name /Comment /F 4 /C [1 1 0] >>")
    hl = p.add(
        "<< /Type /Annot /Subtype /Highlight /Rect [72 614 250 632] /QuadPoints [72 632 250 632 72 614 250 614] "
        "/Contents (Amount to confirm) /T (Reviewer Two) /C [1 0.9 0] /F 4 >>")
    # Structure tree: Document > (H1, P, P) on page 1; Document > H1 > P on page 2 (single tree).
    root = p.reserve()
    doc_el = p.reserve()
    els = [p.reserve() for _ in range(6)]
    p.put(root, f"<< /Type /StructTreeRoot /K {doc_el} 0 R /ParentTree << /Nums [0 [{els[0]} 0 R {els[1]} 0 R {els[2]} 0 R {els[3]} 0 R {els[4]} 0 R] 1 [{els[5]} 0 R {els[5]} 0 R]] >> >>")
    kids = " ".join(f"{e} 0 R" for e in els)
    p.put(doc_el, f"<< /Type /StructElem /S /Document /P {root} 0 R /K [{kids}] /Lang (en-GB) >>")
    kinds = [("H1", 0, "Invoice heading"), ("P", 1, None), ("P", 2, None), ("P", 3, None), ("P", 4, None), ("H1", 0, "Terms heading")]
    pages_of = [page1, page1, page1, page1, page1, page2]
    for e, (kind, mcid, title), pg in zip(els, kinds, pages_of):
        extra = f" /T ({title})" if title else ""
        alt = " /Alt (Invoice number heading)" if e == els[0] else ""
        p.put(e, f"<< /Type /StructElem /S /{kind} /P {doc_el} 0 R /Pg {pg} 0 R /K {mcid}{extra}{alt} >>")
    p.put(page1, f"<< /Type /Page /Parent {pages} 0 R /MediaBox [0 0 612 792] /Contents {c1} 0 R "
          f"/Resources << /Font << /F1 {f} 0 R >> >> /Annots [{link_uri} 0 R {link_goto} 0 R {note} 0 R {hl} 0 R] "
          f"/StructParents 0 >>")
    p.put(page2, f"<< /Type /Page /Parent {pages} 0 R /MediaBox [0 0 612 792] /Rotate 90 /Contents {c2} 0 R "
          f"/Resources << /Font << /F1 {f} 0 R >> >> /StructParents 1 >>")
    p.put(pages, f"<< /Type /Pages /Kids [{page1} 0 R {page2} 0 R] /Count 2 >>")
    o_root = p.reserve()
    o1 = p.reserve()
    o2 = p.reserve()
    o2a = p.reserve()
    p.put(o_root, f"<< /Type /Outlines /First {o1} 0 R /Last {o2} 0 R /Count 3 >>")
    p.put(o1, f"<< /Title (Invoice) /Parent {o_root} 0 R /Next {o2} 0 R /Dest [{page1} 0 R /XYZ 72 750 0] >>")
    p.put(o2, f"<< /Title (Terms) /Parent {o_root} 0 R /Prev {o1} 0 R /First {o2a} 0 R /Last {o2a} 0 R /Count 1 "
          f"/Dest [{page2} 0 R /Fit] >>")
    p.put(o2a, f"<< /Title (Payment) /Parent {o2} 0 R /A << /S /URI /URI (https://example.invalid/terms) >> >>")
    labels = "<< /Nums [0 << /S /D >> 1 << /S /r >>] >>"
    cat = p.add(f"<< /Type /Catalog /Pages {pages} 0 R /Outlines {o_root} 0 R /StructTreeRoot {root} 0 R "
                f"/MarkInfo << /Marked true >> /Lang (en-GB) /PageLabels {labels} >>")
    info = p.add("<< /Title (Synthetic Invoice INV-2026-0042) /Author (Example Trading B.V.) /Subject (Invoice) "
                 "/Keywords (invoice, synthetic, fixture) /Creator (fixture generator) /Producer (fixture suite) "
                 "/CreationDate (D:20260101000000Z) /ModDate (D:20260102000000Z) >>")
    return p.build(cat, info)


def scan():
    """One page that is a single full-page Flate-compressed grayscale image (no text layer)."""
    w, h = 120, 160
    rows = bytearray()
    for y in range(h):
        for x in range(w):
            border = x < 4 or y < 4 or x >= w - 4 or y >= h - 4
            bars = 40 <= y < 120 and (y // 8) % 2 == 0 and 16 <= x < 104
            rows.append(0 if border or bars else 235)
    p = Pdf()
    img = p.stream(f"/Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceGray /BitsPerComponent 8",
                   bytes(rows), compress=True)
    content = p.stream("", b"q 595 0 0 842 0 0 cm /Im0 Do Q\n")
    pages = p.reserve()
    page = p.add(f"<< /Type /Page /Parent {pages} 0 R /MediaBox [0 0 595 842] /Contents {content} 0 R "
                 f"/Resources << /XObject << /Im0 {img} 0 R >> >> >>")
    p.put(pages, f"<< /Type /Pages /Kids [{page} 0 R] /Count 1 >>")
    cat = p.add(f"<< /Type /Catalog /Pages {pages} 0 R >>")
    return p.build(cat)


def form():
    """AcroForm with a text field, a checkbox, a combo box and a list box."""
    p = Pdf()
    f = font(p)
    content = p.stream("", text_stream(["Synthetic registration form"], size=14))
    pages = p.reserve()
    page = p.reserve()
    ap_text = p.stream("/Type /XObject /Subtype /Form /BBox [0 0 200 20] /Resources << /Font << /Helv " + f"{f} 0 R >> >>",
                       b"/Tx BMC BT /Helv 12 Tf 2 5 Td (Ada Lovelace) Tj ET EMC")
    name = p.add(f"<< /Type /Annot /Subtype /Widget /FT /Tx /T (full_name) /TU (Full name) /V (Ada Lovelace) "
                 f"/DA (/Helv 12 Tf 0 g) /Rect [72 650 272 670] /F 4 /P {page} 0 R /AP << /N {ap_text} 0 R >> >>")
    on = p.stream("/Type /XObject /Subtype /Form /BBox [0 0 14 14]", b"0 0 14 14 re S 2 2 10 10 re f")
    off = p.stream("/Type /XObject /Subtype /Form /BBox [0 0 14 14]", b"0 0 14 14 re S")
    check = p.add(f"<< /Type /Annot /Subtype /Widget /FT /Btn /T (agree) /V /Yes /AS /Yes /Rect [72 610 86 624] /F 4 "
                  f"/P {page} 0 R /AP << /N << /Yes {on} 0 R /Off {off} 0 R >> >> /MK << /CA (4) >> >>")
    combo = p.add(f"<< /Type /Annot /Subtype /Widget /FT /Ch /Ff 131072 /T (country) /V (NL) /DV (NL) "
                  f"/Opt [(NL) (DE) (FR)] /Rect [72 570 172 590] /F 4 /P {page} 0 R /DA (/Helv 12 Tf 0 g) >>")
    listbox = p.add(f"<< /Type /Annot /Subtype /Widget /FT /Ch /T (topics) /V (Maths) /Opt [(Maths) (Poetry)] "
                    f"/Rect [72 500 172 560] /F 4 /P {page} 0 R /DA (/Helv 12 Tf 0 g) >>")
    p.put(page, f"<< /Type /Page /Parent {pages} 0 R /MediaBox [0 0 612 792] /Contents {content} 0 R "
          f"/Resources << /Font << /F1 {f} 0 R >> >> /Annots [{name} 0 R {check} 0 R {combo} 0 R {listbox} 0 R] >>")
    p.put(pages, f"<< /Type /Pages /Kids [{page} 0 R] /Count 1 >>")
    cat = p.add(f"<< /Type /Catalog /Pages {pages} 0 R /AcroForm << /Fields [{name} 0 R {check} 0 R {combo} 0 R {listbox} 0 R] "
                f"/DA (/Helv 12 Tf 0 g) /DR << /Font << /Helv {f} 0 R >> >> >> >>")
    return p.build(cat)


ATTACHMENT_NOTES = b"Synthetic attachment: hello from the fixture.\n"
ATTACHMENT_CSV = b"id,amount\n1,10.00\n2,20.50\n"


def attachment():
    """A page with two embedded files (a text note and a CSV)."""
    p = Pdf()
    f = font(p)
    content = p.stream("", text_stream(["Document with attachments"]))
    pages = p.reserve()
    page = p.add(f"<< /Type /Page /Parent {pages} 0 R /MediaBox [0 0 612 792] /Contents {content} 0 R "
                 f"/Resources << /Font << /F1 {f} 0 R >> >> >>")
    p.put(pages, f"<< /Type /Pages /Kids [{page} 0 R] /Count 1 >>")
    specs = []
    for fname, data, subtype in (("notes.txt", ATTACHMENT_NOTES, "text/plain"), ("data.csv", ATTACHMENT_CSV, "text/csv")):
        md5 = hashlib.md5(data).hexdigest()
        ef = p.stream(f"/Type /EmbeddedFile /Subtype /{subtype.replace('/', '#2F')} "
                      f"/Params << /Size {len(data)} /CheckSum <{md5}> /CreationDate (D:20260103000000Z) >>", data)
        specs.append((fname, p.add(f"<< /Type /Filespec /F ({fname}) /UF ({fname}) /Desc (fixture {fname}) /EF << /F {ef} 0 R >> >>")))
    names = " ".join(f"({n}) {s} 0 R" for n, s in specs)
    cat = p.add(f"<< /Type /Catalog /Pages {pages} 0 R /Names << /EmbeddedFiles << /Names [{names}] >> >> >>")
    return p.build(cat)


def signed():
    """A signature field with a /Sig dictionary. The contents are NOT a valid signature."""
    p = Pdf()
    f = font(p)
    content = p.stream("", text_stream(["Signed by a synthetic key"]))
    pages = p.reserve()
    page = p.reserve()
    sig = p.add("<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached /ByteRange [0 100 300 50] "
                "/Contents <" + "ab" * 64 + "> /Reason (Synthetic approval) /M (D:20260104050607Z) /Name (Synthetic Signer) >>")
    field = p.add(f"<< /Type /Annot /Subtype /Widget /FT /Sig /T (Signature1) /V {sig} 0 R /Rect [72 100 272 160] /F 4 /P {page} 0 R >>")
    p.put(page, f"<< /Type /Page /Parent {pages} 0 R /MediaBox [0 0 612 792] /Contents {content} 0 R "
          f"/Resources << /Font << /F1 {f} 0 R >> >> /Annots [{field} 0 R] >>")
    p.put(pages, f"<< /Type /Pages /Kids [{page} 0 R] /Count 1 >>")
    cat = p.add(f"<< /Type /Catalog /Pages {pages} 0 R /AcroForm << /Fields [{field} 0 R] /SigFlags 3 >> >>")
    return p.build(cat)


def encrypted():
    """A syntactically valid standard-handler document whose user password is not empty."""
    p = Pdf()
    content = p.stream("", b"")
    pages = p.reserve()
    page = p.add(f"<< /Type /Page /Parent {pages} 0 R /MediaBox [0 0 100 100] /Contents {content} 0 R >>")
    p.put(pages, f"<< /Type /Pages /Kids [{page} 0 R] /Count 1 >>")
    cat = p.add(f"<< /Type /Catalog /Pages {pages} 0 R >>")
    o = "<" + "11" * 32 + ">"
    u = "<" + "22" * 32 + ">"
    enc = p.add(f"<< /Filter /Standard /V 1 /R 2 /Length 40 /P -4 /O {o} /U {u} >>")
    return p.build(cat, trailer_extra=f"/Encrypt {enc} 0 R /ID [<{'33' * 16}> <{'33' * 16}>]")


def huge():
    """One enormous page (14400 x 14400 pt) for the pixel-limit tests."""
    p = Pdf()
    content = p.stream("", b"0.8 g 0 0 14400 14400 re f\n")
    pages = p.reserve()
    page = p.add(f"<< /Type /Page /Parent {pages} 0 R /MediaBox [0 0 14400 14400] /Contents {content} 0 R >>")
    p.put(pages, f"<< /Type /Pages /Kids [{page} 0 R] /Count 1 >>")
    cat = p.add(f"<< /Type /Catalog /Pages {pages} 0 R >>")
    return p.build(cat)


def many_pages(n=130):
    """A document with more pages than one call may process."""
    p = Pdf()
    f = font(p)
    pages = p.reserve()
    kids = []
    for i in range(n):
        c = p.stream("", text_stream([f"Page number {i + 1}"]))
        kids.append(p.add(f"<< /Type /Page /Parent {pages} 0 R /MediaBox [0 0 200 200] /Contents {c} 0 R "
                          f"/Resources << /Font << /F1 {f} 0 R >> >> >>"))
    p.put(pages, f"<< /Type /Pages /Kids [{' '.join(f'{k} 0 R' for k in kids)}] /Count {n} >>")
    cat = p.add(f"<< /Type /Catalog /Pages {pages} 0 R >>")
    return p.build(cat)


def slow(depth=9, fan=10):
    """A page whose forms draw each other `fan` times per level: rendering it takes effectively
    unbounded time, which the worker's wall-clock limit (and the CPU backstop) must stop."""
    p = Pdf()
    pages = p.reserve()
    page = p.reserve()
    forms = [p.reserve() for _ in range(depth)]
    leaf = "0 0 1 rg 0 0 1 1 re f\n"
    for level, n in enumerate(forms):
        if level == depth - 1:
            body = leaf
            res = ""
        else:
            body = "".join(f"/F{level + 1} Do\n" for _ in range(fan))
            res = f"/Resources << /XObject << /F{level + 1} {forms[level + 1]} 0 R >> >>"
        p.stream(f"/Type /XObject /Subtype /Form /BBox [0 0 100 100] {res}", body.encode(), n=n)
    content = p.stream("", b"/F0 Do\n")
    p.put(page, f"<< /Type /Page /Parent {pages} 0 R /MediaBox [0 0 100 100] /Contents {content} 0 R "
          f"/Resources << /XObject << /F0 {forms[0]} 0 R >> >> >>")
    p.put(pages, f"<< /Type /Pages /Kids [{page} 0 R] /Count 1 >>")
    cat = p.add(f"<< /Type /Catalog /Pages {pages} 0 R >>")
    return p.build(cat)


FILES = {
    "invoice.pdf": invoice,
    "scan.pdf": scan,
    "form.pdf": form,
    "attachment.pdf": attachment,
    "signed.pdf": signed,
    "encrypted.pdf": encrypted,
    "huge-page.pdf": huge,
    "many-pages.pdf": many_pages,
    "slow.pdf": slow,
}

if __name__ == "__main__":
    for name, fn in FILES.items():
        data = fn()
        (OUT / name).write_bytes(data)
        print(f"{name}: {len(data)} bytes sha256 {hashlib.sha256(data).hexdigest()[:16]}")
    (OUT / "malformed.pdf").write_bytes(b"%PDF-1.7\n1 0 obj\n<< /Type /Catalog /Pages 9 0 R >>\nendobj\ntrailer\n<< /Root 1 0 R >>\n%%EOF\n")
    (OUT / "not-a-pdf.txt").write_bytes(b"This is plain text, not a PDF document.\n")
    sys.exit(0)
