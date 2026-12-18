"""Trusted extensions (D95) through the real gateway, launcher, socket broker and pinned PocketBase,
under the ordinary Docker restrictions and `--network none`: releases declare the bundled PDFium
extension, a host approves the grant at promotion, and the app calls it through the private
channel from its own PocketBase hooks. Every document is a synthetic fixture (tests/fixtures/pdf,
tests/fixtures/pdf/generate.py)."""
import hashlib
import io
import json
import os
import struct
import subprocess
import time
import unittest
import zlib
from pathlib import Path

from harness import *

BASE = "apps.example.test"
PDFS = Path("/opt/tests/fixtures/pdf")
BOUNDARY = "----synthetic-boundary-7d2c"
REQUIRED = {"pdfium": "required"}


def host_of(app):
    return f"{app}.{BASE}"


def pdf(name):
    return (PDFS / name).read_bytes()


def multipart(document=None, options=None, extra=()):
    """A multipart/form-data body like the one PocketBase's FormData sends."""
    out = io.BytesIO()
    parts = []
    if document is not None:
        parts.append(("document", "document.pdf", "application/octet-stream", document))
    if options is not None:
        parts.append(("options", None, None, options if isinstance(options, bytes) else json.dumps(options).encode()))
    parts.extend(extra)
    for name, filename, ctype, data in parts:
        out.write(f"--{BOUNDARY}\r\n".encode())
        disposition = f'form-data; name="{name}"' + (f'; filename="{filename}"' if filename else "")
        out.write(f"Content-Disposition: {disposition}\r\n".encode())
        if ctype:
            out.write(f"Content-Type: {ctype}\r\n".encode())
        out.write(b"\r\n" + data + b"\r\n")
    out.write(f"--{BOUNDARY}--\r\n".encode())
    return out.getvalue(), {"Content-Type": f"multipart/form-data; boundary={BOUNDARY}"}


def stage(gw, app, version, extensions=None, key=BOOTSTRAP):
    """Upload a release of the fixture app declaring `extensions`; returns the stored release."""
    manifest = {"version": version, "pocketbase": "0.43.1"}
    if extensions is not None:
        manifest["extensions"] = extensions
    s, _, b = gw.upload(app, zip_release("extensions", {"manifest.json": json.dumps(manifest)}), key=key)
    assert s == 201, (s, b)
    return b["release"]


def promote(gw, app, version, approvals=None, key=BOOTSTRAP, content_hash=None):
    body = {"version": version}
    if approvals is not None:
        body["extension_approvals"] = approvals
    if content_hash:
        body["content_hash"] = content_hash
    return http(gw.mgmt_port or gw.port, "PUT", f"/api/v1/apps/{app}/active", gw.mgmt_host, body, key, timeout=70)


def deploy(gw, app, version="1", extensions=REQUIRED, approve=True):
    """Create the app and promote one release; a host approves every declared grant."""
    gw.create_app(app, hostname=host_of(app))
    stage(gw, app, version, extensions)
    approvals = {k: True for k in (extensions or {})} if approve else None
    s, _, b = promote(gw, app, version, approvals)
    assert s == 200, (s, b)


def grant(gw, app, on=True, key=BOOTSTRAP, extension="pdfium"):
    s, _, b = gw.api("PUT" if on else "DELETE", f"/api/v1/apps/{app}/extensions/{extension}", key=key)
    assert s == 200, (s, b)
    return b


def code(b):
    return b.get("error", {}).get("code") if isinstance(b, dict) else None


def call(gw, app, op, document=None, options=None, extension="pdfium", timeout=120, extra=(), path_query=""):
    """One extension call made by the app's own PocketBase route. Returns (status, headers, body bytes)."""
    body, headers = multipart(document, options, extra)
    return http(gw.port, "POST", f"/api/test/extensions/{extension}/{op}{path_query}", host_of(app), body, headers=headers,
                timeout=timeout, raw=True)


def jcall(gw, app, op, document=None, options=None, **kw):
    s, h, b = call(gw, app, op, document, options, **kw)
    try:
        return s, h, json.loads(b)
    except ValueError:
        return s, h, b


def png_info(data):
    """Decode a PNG with the standard library only; returns (width, height, color type, rows)."""
    assert data[:8] == b"\x89PNG\r\n\x1a\n", data[:16]
    pos, chunks, idat = 8, {}, b""
    while pos < len(data):
        n, kind = struct.unpack(">I4s", data[pos:pos + 8])
        payload = data[pos + 8:pos + 8 + n]
        crc = struct.unpack(">I", data[pos + 8 + n:pos + 12 + n])[0]
        assert zlib.crc32(kind + payload) & 0xFFFFFFFF == crc, f"bad CRC in {kind}"
        if kind == b"IDAT":
            idat += payload
        chunks[kind] = payload
        pos += 12 + n
    w, h, depth, ctype = struct.unpack(">IIBB", chunks[b"IHDR"][:10])
    channels = {0: 1, 2: 3, 4: 2, 6: 4}[ctype]
    raw = zlib.decompress(idat)
    stride = w * channels * depth // 8
    assert len(raw) == h * (stride + 1), (len(raw), h, stride)
    return w, h, ctype, raw, stride


def dark_pixels(png):
    """How many pixels of an opaque PNG are clearly not white (a real render has text)."""
    w, h, ctype, raw, stride = png_info(png)
    channels = {0: 1, 2: 3, 6: 4}[ctype]
    prev = bytearray(stride)
    dark = 0
    for y in range(h):
        row = bytearray(raw[y * (stride + 1) + 1:(y + 1) * (stride + 1)])
        f = raw[y * (stride + 1)]
        for i in range(stride):
            a = row[i - channels] if i >= channels else 0
            b = prev[i]
            c = prev[i - channels] if i >= channels else 0
            if f == 1:
                row[i] = (row[i] + a) & 255
            elif f == 2:
                row[i] = (row[i] + b) & 255
            elif f == 3:
                row[i] = (row[i] + (a + b) // 2) & 255
            elif f == 4:
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                pred = a if pa <= pb and pa <= pc else (b if pb <= pc else c)
                row[i] = (row[i] + pred) & 255
        for x in range(w):
            px = row[x * channels:x * channels + min(channels, 3)]
            if max(px) < 128:
                dark += 1
        prev = row
    return dark


PROBE = BIN / "extension-probe"
TIMINGS = []


def extension_procs():
    out = []
    for p in Path("/proc").iterdir():
        if p.name.isdigit():
            try:
                if 60000 <= p.stat().st_uid <= 60999:
                    out.append(int(p.name))
            except OSError:
                pass
    return out


def leftovers(gw):
    """Everything a finished call must not leave: job dirs, processes, files in shared tmp dirs."""
    found = [str(p) for p in (gw.data / "extensions" / "jobs").iterdir()]
    found += [f"proc {pid}" for pid in extension_procs()]
    for d in ("/tmp", "/dev/shm"):
        for p in Path(d).iterdir():
            if 60000 <= p.lstat().st_uid <= 60999:
                found.append(str(p))
    return found


def settled(gw, seconds=8):
    wait_for(lambda: not leftovers(gw), seconds, "extension scratch to be cleaned")


class Reader(unittest.TestCase):
    """The read API over the fixtures, through the app's own route (shared gateway)."""

    @classmethod
    def setUpClass(cls):
        cls.wd = Workdir()
        d = cls.wd.__enter__()
        cls.gw = Gateway(d / "data").start()
        deploy(cls.gw, "reader")

    @classmethod
    def tearDownClass(cls):
        cls.gw.stop()
        cls.wd.__exit__(None, None, None)

    def ok(self, op, name, options=None):
        t = time.perf_counter()
        s, h, b = call(self.gw, "reader", op, pdf(name), options)
        TIMINGS.append((op, round(time.perf_counter() - t, 3)))
        self.assertEqual(s, 200, b[:300])
        if h["content-type"].startswith("application/json"):
            return json.loads(b)
        return b, h

    def fails(self, status, code, op, document, options=None, **kw):
        s, _, b = jcall(self.gw, "reader", op, document, options, **kw)
        self.assertIsInstance(b, dict, (op, s, str(b)[:200]))
        self.assertIn("error", b, (op, s, str(b)[:200]))
        self.assertEqual((s, b["error"]["code"]), (status, code), op)

    def test_checkpoint_pdf_to_png_through_the_private_call(self):
        png, h = self.ok("render.page", "invoice.pdf", {"page": 1, "scale": 1})
        self.assertEqual(h["content-type"], "image/png")
        w, hh, _, _, _ = png_info(png)
        self.assertEqual((w, hh), (612, 792))
        self.assertGreater(dark_pixels(png), 500, "the page has text")
        print("CHECKPOINT png", w, hh, hashlib.sha256(png).hexdigest(), "landlock", LANDLOCK)
        again, _ = self.ok("render.page", "invoice.pdf", {"page": 1, "scale": 1})
        self.assertEqual(again, png, "a fresh worker renders the same pixels")

    def test_info_pages_text_search(self):
        info = self.ok("document.info", "invoice.pdf")
        self.assertEqual((info["page_count"], info["pdf_version"], info["tagged"], info["has_outline"]), (2, "1.7", True, True))
        self.assertEqual(info["metadata"]["title"], "Synthetic Invoice INV-2026-0042")
        self.assertEqual(info["metadata"]["creation_date"], "2026-01-01T00:00:00Z")
        pages = self.ok("pages.info", "invoice.pdf")["pages"]
        self.assertEqual([(p["width"], p["height"], p["rotation"], p["label"]) for p in pages], [(612, 792, 0, "1"), (792, 612, 90, "i")])
        text = self.ok("text.extract", "invoice.pdf", {"pages": 1})["pages"][0]["text"]
        for want in ("Invoice INV-2026-0042", "Total due: 1,234.50 EUR", "Caf\u00e9 \u20ac pay online"):
            self.assertIn(want, text)
        self.assertIn("Terms and conditions", self.ok("text.extract", "invoice.pdf", {"pages": "1-2"})["pages"][1]["text"])
        region = self.ok("text.extract", "invoice.pdf", {"pages": 1, "region": {"left": 70, "top": 95, "right": 300, "bottom": 112}})
        self.assertEqual(region["pages"][0]["text"], "Item: Consulting hours x 10")
        words = self.ok("text.extract", "invoice.pdf", {"pages": 1, "coordinates": "words"})["pages"][0]["words"]
        first = words[0]
        self.assertEqual(first["text"], "Invoice")
        self.assertTrue(70 < first["box"][0] < 76 and 60 < first["box"][1] < 66, first)
        hit = self.ok("text.search", "invoice.pdf", {"query": "total"})["matches"]
        self.assertEqual([(m["page"], m["text"]) for m in hit], [(1, "Total")])
        self.assertEqual(self.ok("text.search", "invoice.pdf", {"query": "total", "case_sensitive": True})["matches"], [])

    def test_rendering_thumbnails_images(self):
        png, h = self.ok("render.page", "invoice.pdf", {"page": 1, "region": {"left": 70, "top": 60, "right": 250, "bottom": 100}, "scale": 3})
        self.assertEqual(png_info(png)[:2], (540, 120))
        self.assertEqual(json.loads(h["extension-meta"])["region"], [70.0, 60.0, 250.0, 100.0])
        blank, _ = self.ok("render.page", "invoice.pdf", {"page": 1, "region": {"left": 20, "top": 700, "right": 200, "bottom": 780}})
        self.assertEqual(dark_pixels(blank), 0)
        self.assertEqual(png_info(self.ok("render.page", "invoice.pdf", {"page": 2, "dpi": 72})[0])[:2], (792, 612))
        self.assertEqual(png_info(self.ok("render.page", "invoice.pdf", {"page": 1, "background": "transparent"})[0])[2], 6)
        thumb, _ = self.ok("render.thumbnail", "invoice.pdf", {"page": 1, "max_size": 128})
        self.assertEqual(png_info(thumb)[:2], (99, 128))
        images = self.ok("images.list", "scan.pdf")["images"]
        self.assertEqual([(i["width"], i["height"], i["filters"]) for i in images], [(120, 160, ["FlateDecode"])])
        self.assertEqual(png_info(self.ok("images.extract", "scan.pdf", {"page": 1, "index": 0})[0])[:2], (120, 160))
        raw, _ = self.ok("images.extract", "scan.pdf", {"page": 1, "index": 0, "format": "original"})
        self.assertEqual(len(zlib.decompress(raw)), 120 * 160)
        self.assertEqual(self.ok("text.extract", "scan.pdf")["pages"][0]["char_count"], 0, "a scan has no text layer")

    def test_structure_navigation_annotations_forms(self):
        titles = [i["title"] for i in self.ok("outline.list", "invoice.pdf")["items"]]
        self.assertEqual(titles, ["Invoice", "Terms"])
        links = self.ok("links.list", "invoice.pdf")["pages"][0]["links"]
        self.assertEqual(links[0]["action"], {"type": "uri", "uri": "https://example.invalid/pay"})
        self.assertEqual(links[1]["destination"]["page"], 2)
        tree = self.ok("structure.get", "invoice.pdf")
        self.assertTrue(tree["tagged"])
        h1 = tree["pages"][0]["elements"][0]["children"][0]
        self.assertEqual((h1["type"], h1["title"], h1["alt_text"]), ("H1", "Invoice heading", "Invoice number heading"))
        notes = {a["subtype"]: a for a in self.ok("annotations.list", "invoice.pdf")["pages"][0]["annotations"]}
        self.assertEqual((notes["text"]["contents"], notes["text"]["author"]), ("Check the PO number", "Reviewer One"))
        self.assertIn("highlight", notes)
        fields = {f["name"]: f for f in self.ok("forms.get", "form.pdf")["fields"]}
        self.assertEqual(fields["full_name"]["value"], "Ada Lovelace")
        self.assertTrue(fields["agree"]["checked"])
        self.assertEqual([o["label"] for o in fields["country"]["options"] if o["selected"]], ["NL"])

    def test_attachments_and_signatures_are_inert_data(self):
        listed = self.ok("attachments.list", "attachment.pdf")["attachments"]
        self.assertEqual([(a["name"], a["size"]) for a in listed], [("notes.txt", 46), ("data.csv", 26)])
        body, h = self.ok("attachments.extract", "attachment.pdf", {"index": 0})
        self.assertEqual(body, b"Synthetic attachment: hello from the fixture.\n")
        self.assertEqual((h["content-type"], h["x-content-type-options"], h["content-disposition"]), ("application/octet-stream", "nosniff", "attachment"))
        self.fails(404, "not_found", "attachments.extract", pdf("attachment.pdf"), {"index": 9})
        sigs = self.ok("signatures.list", "signed.pdf")
        self.assertEqual(sigs["verification"], "not_performed")
        self.assertEqual((sigs["signatures"][0]["sub_filter"], sigs["signatures"][0]["reason"]), ("adbe.pkcs7.detached", "Synthetic approval"))

    def test_refusals_leave_nothing_behind_and_pocketbase_untouched(self):
        before = worker_pid(self.gw.app_port("reader"))
        for name, status, code in (("malformed.pdf", 422, "malformed_document"), ("not-a-pdf.txt", 422, "malformed_document"),
                                   ("encrypted.pdf", 422, "encrypted_document")):
            self.fails(status, code, "document.info", pdf(name))
        self.fails(400, "malformed_input", "document.info", b"")
        self.fails(400, "malformed_input", "document.info", None)
        self.fails(400, "malformed_input", "document.info", pdf("invoice.pdf"), b"[1]")
        self.fails(400, "malformed_input", "document.info", pdf("invoice.pdf"), b"{nope")
        self.fails(400, "invalid_options", "text.extract", pdf("invoice.pdf"), {"bogus": 1})
        self.fails(400, "invalid_options", "render.page", pdf("invoice.pdf"), {"page": "x"})
        self.fails(404, "unsupported_operation", "pdf.write", pdf("invoice.pdf"))
        self.fails(404, "unknown_extension", "document.info", pdf("invoice.pdf"), extension="nope")
        self.fails(422, "page_out_of_range", "render.page", pdf("invoice.pdf"), {"page": 3})
        self.fails(422, "page_out_of_range", "render.page", pdf("invoice.pdf"), {"page": 4294967295})
        self.fails(422, "page_out_of_range", "text.extract", pdf("invoice.pdf"), {"pages": 2147483648})
        self.fails(422, "limit_exceeded", "render.page", pdf("huge-page.pdf"), {"page": 1, "scale": 1})
        self.fails(422, "limit_exceeded", "text.extract", pdf("many-pages.pdf"))
        self.ok("text.extract", "many-pages.pdf", {"pages": "1-100"})
        self.fails(400, "malformed_input", "document.info", pdf("invoice.pdf"), extra=[("other", None, None, b"x")])
        self.fails(413, "input_too_large", "document.info", b"%PDF-1.7\n" + b"0" * (32 * 1024 * 1024))
        settled(self.gw)
        s, _, b = self.gw.host(host_of("reader"), path="/api/test/ping")
        self.assertEqual((s, b), (200, {"pong": True}))
        self.assertEqual(worker_pid(self.gw.app_port("reader")), before, "PocketBase was not restarted")
        # Document contents are never logged.
        logs = self.gw.log_tail(10**6) + json.dumps(self.gw.api("GET", "/api/v1/apps/reader/logs?limit=500")[2])
        for marker in ("INV-2026-0042", "Ada Lovelace", "hello from the fixture"):
            self.assertNotIn(marker, logs)


class Grants(unittest.TestCase):
    """Catalogue, grants, declarations, promotion approval, revocation, rollback and host
    enablement, decided by the gateway on every call (D95)."""

    def call_code(self, gw, app, doc):
        s, _, b = jcall(gw, app, "document.info", doc)
        return s if s == 200 else (s, code(b))

    def test_promotion_approval_declarations_and_revocation(self):
        with Workdir() as d:
            gw = Gateway(d / "data").start()
            try:
                doc = pdf("invoice.pdf")
                deploy_key = None
                # alpha requires PDFium. Staging grants nothing, and promotion needs a host approval.
                gw.create_app("alpha", hostname=host_of("alpha"))
                r1 = stage(gw, "alpha", "1", REQUIRED)
                self.assertEqual(r1["extensions"]["status"], "approval_required", r1["extensions"])
                self.assertEqual(gw.api("GET", "/api/v1/apps/alpha/extensions")[2]["extensions"][0]["granted"], False)
                s, _, b = promote(gw, "alpha", "1")
                self.assertEqual((s, code(b)), (409, "extension_approval_required"), b)
                self.assertEqual(b["error"]["details"]["required"], ["pdfium"])
                s, _, k = gw.api("POST", "/api/v1/keys", {"name": "ci", "scope": {"type": "app", "app": "alpha"}})
                self.assertEqual(s, 201, k)
                deploy_key = k["token"]
                s, _, b = promote(gw, "alpha", "1", {"pdfium": True}, key=deploy_key)
                self.assertEqual((s, code(b)), (403, "forbidden_scope"), "an app key never approves")
                stale = "sha256:" + "0" * 64
                s, _, b = promote(gw, "alpha", "1", {"pdfium": True}, content_hash=stale)
                self.assertEqual((s, code(b)), (409, "release_mismatch"))
                s, _, b = promote(gw, "alpha", "1", {"pdfium": True}, content_hash=r1["content_hash"])
                self.assertEqual(s, 200, b)
                self.assertEqual(self.call_code(gw, "alpha", doc), 200)
                rows = gw.api("GET", "/api/v1/apps/alpha/logs?source=lifecycle&limit=500")[2]["entries"]
                self.assertTrue([r for r in rows if r["message"] == "Extension granted" and r["fields"].get("approved_with") == "1"], rows)

                # beta declares nothing: an ungranted call is refused, and so is a granted but undeclared one.
                deploy(gw, "beta", extensions=None)
                for upload in (doc, doc.ljust(1024 * 1024, b" ")):
                    # A refusal must reach the hook even while it is still writing
                    # a multipart upload larger than the channel's socket buffer.
                    self.assertEqual(self.call_code(gw, "beta", upload), (403, "extension_not_granted"))
                grant(gw, "beta")
                self.assertEqual(self.call_code(gw, "beta", doc), (403, "extension_not_declared"))
                grant(gw, "beta", on=False)

                # Runtime discovery reports effective access only when every condition holds.
                cat = gw.host(host_of("alpha"), path="/api/test/extensions")[2]["extensions"][0]
                self.assertEqual((cat["id"], cat["declared"], cat["granted"], cat["enabled"], cat["available"], cat["effective"]),
                                 ("pdfium", "required", True, True, True, True))
                self.assertEqual(len(cat["operations"]), 16)
                self.assertEqual(cat["formats"], [{"name": "PDF", "mime": "application/pdf"}])
                self.assertNotIn("setting", cat)
                beta = gw.host(host_of("beta"), path="/api/test/extensions")[2]["extensions"][0]
                self.assertEqual((beta["effective"], beta["declared"]), (False, None))

                # Calls are lifecycle entries, without content.
                rows = gw.api("GET", "/api/v1/apps/alpha/logs?source=lifecycle&limit=500")[2]["entries"]
                calls = [r["fields"] for r in rows if r["message"].startswith("Extension call")]
                self.assertTrue(all(c["extension"] == "pdfium" and c["operation"] == "document.info" for c in calls), calls)
                self.assertTrue(all("duration_ms" in c for c in calls))
                self.assertEqual([c["output_bytes"] > 0 for c in calls if c["status"] == 200], [True])
                beta_rows = gw.api("GET", "/api/v1/apps/beta/logs?source=lifecycle&limit=500")[2]["entries"]
                self.assertEqual(sorted(r["fields"].get("code") for r in beta_rows if r["message"].startswith("Extension call")),
                                 ["extension_not_declared", "extension_not_granted", "extension_not_granted"])
                self.assertNotIn("INV-2026-0042", json.dumps(rows))

                # Revocation blocks the next call; the app keeps running and reports it.
                before = worker_pid(gw.app_port("alpha"))
                grant(gw, "alpha", on=False)
                self.assertEqual(self.call_code(gw, "alpha", doc), (403, "extension_not_granted"))
                app = gw.api("GET", "/api/v1/apps/alpha")[2]
                self.assertEqual(app["unsatisfied_extensions"], ["pdfium"])
                self.assertEqual(worker_pid(gw.app_port("alpha")), before, "not restarted")
                grant(gw, "alpha")
                self.assertEqual(self.call_code(gw, "alpha", doc), 200)

                # Host disablement needs confirmation while a release requires it, and wins over the grant.
                s, _, b = gw.api("PATCH", "/api/v1/extensions/pdfium", {"enabled": False})
                self.assertEqual((s, code(b)), (409, "extension_in_use"))
                self.assertEqual(gw.api("PATCH", "/api/v1/extensions/pdfium", {"enabled": False, "confirm": True})[0], 200)
                self.assertEqual(self.call_code(gw, "alpha", doc), (403, "extension_disabled"))
                cat = gw.host(host_of("alpha"), path="/api/test/extensions")[2]["extensions"][0]
                self.assertEqual((cat["enabled"], cat["effective"]), (False, False))
                self.assertEqual(gw.api("PATCH", "/api/v1/extensions/pdfium", {"enabled": True})[0], 200)
                self.assertEqual(self.call_code(gw, "alpha", doc), 200)

                # Release 2 removes the declaration: an app key promotes it, access goes, the grant stays.
                stage(gw, "alpha", "2", None)
                s, _, b = promote(gw, "alpha", "2", key=deploy_key)
                self.assertEqual(s, 200, b)
                self.assertEqual(self.call_code(gw, "alpha", doc), (403, "extension_not_declared"))
                ext = gw.api("GET", "/api/v1/apps/alpha/extensions")[2]["extensions"][0]
                self.assertEqual(ext["state"], "granted_not_declared")
                # Release 3 reintroduces it: the existing grant is reused without approval.
                r3 = stage(gw, "alpha", "3", {"pdfium": "optional"})
                self.assertEqual(r3["extensions"]["items"][0]["change"], "new")
                self.assertEqual(promote(gw, "alpha", "3", key=deploy_key)[0], 200)
                self.assertEqual(self.call_code(gw, "alpha", doc), 200)
                # Rollback to release 1 after a revocation: the grant is not restored automatically.
                grant(gw, "alpha", on=False)
                s, _, b = promote(gw, "alpha", "1", key=deploy_key)
                self.assertEqual((s, code(b)), (409, "extension_approval_required"), b)
                self.assertEqual(gw.api("GET", "/api/v1/apps/alpha/active")[2]["active_version"], "3")
                self.assertEqual(promote(gw, "alpha", "1", {"pdfium": True})[0], 200)
                self.assertEqual(self.call_code(gw, "alpha", doc), 200)

                # An optional extension declined by an automated deploy: promoted, not granted.
                gw.create_app("gamma", hostname=host_of("gamma"))
                stage(gw, "gamma", "1", {"pdfium": "optional", "office-oxide": "optional"})
                s, _, k = gw.api("POST", "/api/v1/keys", {"name": "ci", "scope": {"type": "app", "app": "gamma"}})
                s, _, b = promote(gw, "gamma", "1", {"pdfium": False}, key=k["token"])
                self.assertEqual(s, 200, b)
                self.assertEqual(self.call_code(gw, "gamma", doc), (403, "extension_not_granted"))
                cat = gw.host(host_of("gamma"), path="/api/test/extensions")[2]["extensions"]
                self.assertEqual([(c["id"], c["declared"], c["effective"]) for c in cat],
                                 [("pdfium", "optional", False), ("office-oxide", "optional", False),
                                  ("mail-parser", None, False), ("msg-parser", None, False),
                                  ("rxing", None, False), ("openpyxl", None, False), ("python-docx", None, False),
                                  ("python-pptx", None, False), ("pypdf", None, False), ("reportlab", None, False)])
                # Office Oxide is registered, experimental and available next to PDFium; its own
                # grants are independent.
                oxide = cat[1]
                self.assertEqual((oxide["experimental"], oxide["available"], oxide["granted"]),
                                 (True, True, False))

                # The host catalogue sees all of it.
                host = gw.api("GET", "/api/v1/extensions")[2]["extensions"][0]
                self.assertEqual((host["available"], host["enabled"], host["granted_apps"]), (True, True, ["alpha"]))
                self.assertEqual({a["app"]: a["requirement"] for a in host["declaring_apps"]}, {"alpha": "required", "gamma": "optional"})

                # The channel is the only new destination: every other connect stays refused.
                for url in ("http://127.255.255.254:8080/v1/extensions", "http://127.0.0.1:1/", "http://127.255.255.253/"):
                    err = gw.host(host_of("alpha"), path="/api/test/channel?url=" + url)[2]
                    self.assertIn("permission denied", err.get("error", ""), url)
                self.assertEqual(gw.host(host_of("alpha"), path="/api/test/env")[2]["url"], "http://127.255.255.254")
                self.assertNotIn("INV-2026-0042", gw.log_tail(10**6))
            finally:
                gw.stop()


class Isolation(unittest.TestCase):
    """The launcher's `extension` mode under an extension identity, probed from inside (D95)."""

    def run_probe(self, commands, uid=60005, memory=512 << 20, cpu=20, landlock=None, job=None, expect=0):
        with Workdir() as d:
            job = job or d / "job"
            job.mkdir(exist_ok=True)
            os.chown(job, uid, uid)
            p = subprocess.run([str(LAUNCHER), "extension", str(PROBE), str(job), str(memory), str(cpu), landlock or LANDLOCK],
                               input="\n".join(commands) + "\n", capture_output=True, text=True, timeout=60, preexec_fn=as_app(uid))
            if expect is not None:
                self.assertEqual(p.returncode, expect, p.stderr)
            return dict(l.split("=", 1) for l in p.stdout.splitlines() if "=" in l and not l.startswith("env=")), p

    def test_worker_identity_privileges_and_limits(self):
        r, p = self.run_probe(["id", "caps", "env", "cwd", "fds", "rlimits", "fork", "net", "fill /tmp/x"])
        self.assertIn("uid=60005 euid=60005 gid=60005 egid=60005 groups=0", p.stdout)
        for cap in ("CapInh", "CapPrm", "CapEff", "CapAmb"):
            self.assertEqual(int(r[cap], 16), 0, cap)
        self.assertEqual((r["NoNewPrivs"], r["Seccomp"]), ("1", "2"))
        self.assertEqual(r["env_count"], "4", p.stdout)
        self.assertCountEqual(
            [line[4:] for line in p.stdout.splitlines() if line.startswith("env=")],
            ["HOME=" + r["cwd"], "TMPDIR=" + r["cwd"], "TZ=UTC", "LC_ALL=C"],
        )
        self.assertEqual(r["fds"], "3")
        self.assertEqual((r["rlimit_as"], r["rlimit_fsize"], r["rlimit_nproc"], r["rlimit_nofile"]), (str(512 << 20), "0", "8", "16"))
        self.assertIn("not permitted", r["fork"])
        for k in ("socket_inet", "socket_unix", "socketpair", "socket_udp"):
            self.assertNotEqual(r[k], "ok", k)
        self.assertNotEqual(r["fill"], "ok", "no file data can be written")

    def test_filesystem_view(self):
        """No app data, platform file, other job or gateway process is reachable. Without Landlock
        the boundary is identity and modes (D49): world-readable image files stay readable."""
        with Workdir() as d:
            (d / "platform.db").write_text("synthetic")
            os.chmod(d / "platform.db", 0o600)
            app = d / "apps" / "other"
            (app / "pb_data").mkdir(parents=True)
            (app / "pb_data" / "data.db").write_text("synthetic")
            os.chown(app, GATEWAY_UID, APP_ID_MIN + 1)
            os.chmod(app, 0o710)
            os.chown(app / "pb_data", APP_ID_MIN + 1, APP_ID_MIN + 1)
            os.chmod(app / "pb_data", 0o700)
            os.chown(app / "pb_data" / "data.db", APP_ID_MIN + 1, APP_ID_MIN + 1)
            os.chmod(app / "pb_data" / "data.db", 0o600)
            other = d / "job-other"
            other.mkdir()
            os.chown(other, 60006, 60006)
            os.chmod(other, 0o700)
            (other / "page.bin").write_text("synthetic")
            os.chown(other / "page.bin", 60006, 60006)
            (d / "world.txt").write_text("synthetic world-readable sentinel")
            os.chmod(d / "world.txt", 0o644)
            job = d / "job"
            r, p = self.run_probe(["cwd", f"open {d}/platform.db", f"open {app}/pb_data/data.db", f"list {app}/pb_data",
                                   f"open {other}/page.bin", f"list {other}", f"write {job}/own", f"open {d}/world.txt", "proc 1"], job=job)
            self.assertEqual(r["cwd"], str(job))
            self.assertEqual(r["write"], "ok", "its own job directory is writable")
            opens = [l for l in p.stdout.splitlines() if l.startswith("open=")]
            lists = [l for l in p.stdout.splitlines() if l.startswith("list=")]
            # platform file, other app's data, other job's file: refused; as are both directory listings.
            self.assertTrue(all("denied" in l for l in opens[:3] + lists), p.stdout)
            if LANDLOCK == "on":
                self.assertNotEqual(opens[3], "open=ok", "Landlock hides even world-readable files")
            else:
                self.assertEqual(opens[3], "open=ok", "known residual without Landlock: world-readable files stay readable (D49)")
            self.assertNotEqual(r["proc_environ"], "ok")

    def test_limits_hold(self):
        r, _ = self.run_probe(["alloc 600"], memory=512 << 20)
        self.assertEqual(r["alloc"], "ENOMEM")
        _, p = self.run_probe(["spin"], cpu=1, expect=None)
        self.assertEqual(p.returncode, -24, "SIGXCPU from the CPU limit")

    def test_fail_closed_before_anything_runs(self):
        def refused(args, uid=60005, landlock=LANDLOCK):
            with Workdir() as d:
                (d / "job").mkdir()
                os.chown(d / "job", uid, uid)
                p = subprocess.run([str(LAUNCHER), "extension", str(PROBE), str(d / "job"), *args], input="id\n", capture_output=True,
                                   text=True, timeout=30, preexec_fn=as_app(uid))
                self.assertEqual((p.returncode, p.stdout), (125, ""), p.stderr)
        refused(["536870912", "20", "off"], uid=APP_ID_MIN + 3)  # an app identity is not an extension identity
        refused(["536870912", "20", "off"], uid=59999)
        refused(["1000", "20", "off"])
        refused(["536870912", "0", "off"])
        refused(["536870912", "20", "maybe"])
        if LANDLOCK_ABI == 0:
            refused(["536870912", "20", "on"])  # asked for Landlock, none available: no fallback
        p = subprocess.run([str(LAUNCHER), "extension", "relative", "/tmp", "536870912", "20", "off"], capture_output=True, text=True, preexec_fn=as_app(60005))
        self.assertEqual(p.returncode, 125)


class Lifecycle(unittest.TestCase):
    def test_timeout_cancellation_concurrency_and_cleanup(self):
        with Workdir() as d:
            gw = Gateway(d / "data", env={env_name("EXTENSION_TIMEOUT_SECONDS"): "3"}).start()
            try:
                deploy(gw, "life")
                self.assertEqual(jcall(gw, "life", "document.info", pdf("invoice.pdf"))[0], 200)
                before = worker_pid(gw.app_port("life"))
                slow = pdf("slow.pdf")
                t = time.monotonic()
                s, _, b = jcall(gw, "life", "render.page", slow, {"page": 1, "scale": 1})
                self.assertEqual((s, b["error"]["code"]), (504, "timeout"), b)
                self.assertLess(time.monotonic() - t, 12)
                settled(gw)
                # The caller gives up after one second: the worker is stopped and cleaned up.
                s, _, b = jcall(gw, "life", "render.page", slow, {"page": 1, "scale": 1}, path_query="?timeout=1")
                self.assertEqual(s, 599, b)
                settled(gw)
                # Two calls fill the extension's concurrency; a third is refused at once, never queued.
                from concurrent.futures import ThreadPoolExecutor
                with ThreadPoolExecutor(3) as ex:
                    futures = []
                    for _ in range(3):
                        futures.append(ex.submit(jcall, gw, "life", "render.page", slow, {"page": 1, "scale": 1}))
                        time.sleep(0.4)
                    codes = sorted(f.result()[2]["error"]["code"] for f in futures)
                self.assertEqual(codes, ["busy", "timeout", "timeout"])
                settled(gw)
                self.assertEqual(jcall(gw, "life", "document.info", pdf("invoice.pdf"))[0], 200)
                self.assertEqual(gw.host(host_of("life"), path="/api/test/ping")[0], 200)
                self.assertEqual(worker_pid(gw.app_port("life")), before)
                # A job directory left by a dead gateway is swept at start.
                gw.stop()
                stale = gw.data / "extensions" / "jobs" / "stale"
                stale.mkdir()
                (stale / "x").write_text("synthetic")
                gw.start()
                self.assertEqual(leftovers(gw), [])
            finally:
                gw.stop()


def tearDownModule():
    by_op = {}
    for op, secs in TIMINGS:
        by_op.setdefault(op, []).append(secs)
    print("TIMINGS (seconds per call through the app, wall)", {k: max(v) for k, v in sorted(by_op.items())})


if __name__ == "__main__":
    unittest.main()
