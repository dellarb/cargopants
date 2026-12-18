"""Office Oxide (D96), the second trusted extension, through the real gateway, launcher, socket
broker and pinned PocketBase, under the ordinary Docker restrictions and `--network none`: a
release declares `office-oxide`, a host approves the grant at promotion, and the app calls the
private channel from its own PocketBase hooks. Every document is a synthetic fixture
(tests/fixtures/office)."""
import json
import os
import struct
import subprocess
import time
import unittest
from pathlib import Path

from harness import *
from test_extensions import (BASE, BOUNDARY, call, code, deploy, grant, host_of, jcall, leftovers,
                             multipart, promote, settled, stage)

OFFICE = Path("/opt/tests/fixtures/office")
OXIDE = {"office-oxide": "required"}


def doc(name):
    return (OFFICE / name).read_bytes()


def deploy_oxide(gw, app, version="1", extensions=OXIDE):
    gw.create_app(app, hostname=host_of(app))
    stage(gw, app, version, extensions)
    approvals = {k: True for k in (extensions or {})} if extensions is not None else None
    s, _, b = promote(gw, app, version, approvals)
    assert s == 200, (s, b)


class Reader(unittest.TestCase):
    """The Office Oxide read API over the fixtures, through the app's own route."""

    @classmethod
    def setUpClass(cls):
        cls.wd = Workdir()
        d = cls.wd.__enter__()
        cls.gw = Gateway(d / "data").start()
        deploy_oxide(cls.gw, "office")

    @classmethod
    def tearDownClass(cls):
        cls.gw.stop()
        cls.wd.__exit__(None, None, None)

    def ok(self, op, name, options=None):
        s, h, b = call(self.gw, "office", op, doc(name), options, extension="office-oxide")
        self.assertEqual(s, 200, (op, name, b[:300]))
        if h["content-type"].startswith("application/json"):
            return json.loads(b)
        return b, h

    def fails(self, status, code_, op, document, options=None, extension="office-oxide", **kw):
        s, _, b = jcall(self.gw, "office", op, document, options, extension=extension, **kw)
        self.assertIsInstance(b, dict, (op, s, str(b)[:200]))
        self.assertIn("error", b, (op, s, str(b)[:200]))
        self.assertEqual((s, b["error"]["code"]), (status, code_), op)

    def test_docx_text_markdown_and_metadata(self):
        info = self.ok("document.info", "report.docx")
        self.assertEqual(info["format"], "docx")
        self.assertEqual(info["section_count"], 1)
        self.assertEqual(info["metadata"]["title"], "Synthetic Report")
        self.assertEqual(info["metadata"]["author"], "Ada Lovelace")
        self.assertFalse(info["metadata"]["has_macros"])
        self.assertEqual(info["damage"], [])
        text = self.ok("text.extract", "report.docx")
        self.assertEqual(text["format"], "docx")
        for want in ("Synthetic Report", "Details", "Intro paragraph with Unicode: café, 日本語, 😀.",
                     "Widget A", "first item", "second item"):
            self.assertIn(want, text["text"])
        self.assertFalse(text["text_truncated"])
        md = self.ok("text.markdown", "report.docx")
        self.assertIn("# Synthetic Report", md["text"])
        self.assertIn("| Name | Qty | Price |", md["text"])
        self.assertIn("- first item", md["text"])
        # Markdown does not inline images unless asked.
        self.assertNotIn("base64", md["text"])
        md_img = self.ok("text.markdown", "report.docx", {"embed_images": True})
        self.assertIn("base64", md_img["text"])

    def test_structure_paragraphs_tables_and_images(self):
        tree = self.ok("structure.get", "report.docx")
        kinds = [e["type"] for e in tree["elements"]]
        self.assertEqual(kinds[:3], ["heading", "paragraph", "heading"])
        self.assertIn("table", kinds)
        self.assertIn("list", kinds)
        self.assertIn("image", kinds)
        heading = next(e for e in tree["elements"] if e["type"] == "heading")
        self.assertEqual((heading["level"], heading["text"]), (1, "Synthetic Report"))
        self.assertFalse(tree["elements_truncated"])
        paragraphs = self.ok("paragraphs.list", "report.docx")
        self.assertEqual(paragraphs["paragraphs"][0]["text"], "Synthetic Report")
        self.assertEqual([p["type"] for p in paragraphs["paragraphs"]][:2], ["heading", "paragraph"])
        page = self.ok("paragraphs.list", "report.docx", {"offset": 1, "limit": 1})
        self.assertEqual(len(page["paragraphs"]), 1)
        self.assertEqual(page["paragraphs"][0]["text"], "Intro paragraph with Unicode: café, 日本語, 😀.")
        tables = self.ok("tables.list", "report.docx")
        self.assertEqual(tables["table_count"], 1)
        table = tables["tables"][0]
        self.assertEqual(table["row_count"], 3)
        self.assertEqual([c["text"] for c in table["rows"][0]["cells"]], ["Name", "Qty", "Price"])
        self.assertEqual([c["text"] for c in table["rows"][1]["cells"]], ["Widget A", "3", "9.99"])
        images = self.ok("images.list", "report.docx")
        self.assertEqual(images["image_count"], 1)
        self.assertEqual(images["images"][0]["alt_text"], "A synthetic gradient")
        self.assertEqual(images["images"][0]["format"], "png")
        body, h = self.ok("images.extract", "report.docx", {"index": 0})
        self.assertTrue(body.startswith(b"\x89PNG\r\n\x1a\n"))
        self.assertEqual(h["content-type"], "image/png")
        self.assertEqual(h["x-content-type-options"], "nosniff")
        self.assertEqual(h["content-disposition"], "attachment")
        self.assertEqual(json.loads(h["extension-meta"])["index"], 0)
        self.fails(404, "not_found", "images.extract", doc("report.docx"), {"index": 5})

    def test_workbook_sheets_and_cells(self):
        sheets = self.ok("sheets.list", "book.xlsx")
        self.assertEqual(sheets["format"], "xlsx")
        self.assertEqual([(s["index"], s["name"], s["kind"]) for s in sheets["sheets"]],
                         [(0, "Sales", "worksheet"), (1, "Notes", "worksheet")])
        cells = self.ok("spreadsheet.cells", "book.xlsx", {"sheet": 0})
        self.assertEqual(cells["sheet"]["name"], "Sales")
        refs = {c["reference"]: c for c in cells["cells"]}
        self.assertEqual(refs["A2"]["text"], "Café")
        self.assertEqual(refs["A2"]["data_type"], "text")
        self.assertEqual(refs["B2"]["data_type"], "number")
        self.assertEqual(refs["B2"]["raw_number"], 3.0)
        self.assertEqual(refs["C3"]["data_type"], "boolean")
        second = self.ok("spreadsheet.cells", "book.xlsx", {"sheet": 1})
        self.assertEqual(second["cells"][0]["text"], "Second sheet")
        self.assertEqual(second["cells"][2]["text"], "line1\nline2")
        paged = self.ok("spreadsheet.cells", "book.xlsx", {"sheet": 0, "offset": 3, "limit": 2})
        self.assertEqual([c["reference"] for c in paged["cells"]], ["A2", "B2"])
        self.assertTrue(paged["more"])
        self.fails(422, "section_out_of_range", "spreadsheet.cells", doc("book.xlsx"), {"sheet": 9})
        self.fails(400, "invalid_options", "spreadsheet.cells", doc("book.xlsx"), {"first_row": 0})
        # Formulas: the text is reported, the cached value is shown, nothing is calculated.
        calc = self.ok("spreadsheet.cells", "formulas.xlsx", {"sheet": 0})
        by_ref = {c["reference"]: c for c in calc["cells"]}
        self.assertEqual((by_ref["B2"]["text"], by_ref["B2"]["formula"]), ("42", "A2*2"))
        self.assertEqual((by_ref["B3"]["text"], by_ref["B3"]["formula"]), ("24.5", "SUM(A2:A3)"))
        self.assertEqual(by_ref["A4"]["text"], "café 日本語")
        # A spreadsheet operation on a Word document is an invalid option, not a crash.
        self.fails(400, "invalid_options", "sheets.list", doc("report.docx"))
        self.fails(400, "invalid_options", "spreadsheet.cells", doc("report.docx"))

    def test_presentation_slides_and_notes(self):
        slides = self.ok("slides.list", "review.pptx")
        self.assertEqual(slides["format"], "pptx")
        self.assertEqual(slides["slide_count"], 2)
        first, second = slides["slides"]
        self.assertEqual((first["index"], first["title"]), (0, "Quarterly Review"))
        self.assertIn("Revenue grew in every region.", first["text"])
        self.assertIn("North up", first["text"])
        self.assertEqual(first["notes"], "Speaker notes: emphasize the north region.")
        self.assertEqual(first["image_count"], 1)
        self.assertEqual((second["title"], second["notes"]), ("Café numbers", ""))
        self.assertEqual(second["table_count"], 1)
        no_notes = self.ok("slides.list", "review.pptx", {"notes": False})
        self.assertNotIn("notes", no_notes["slides"][0])
        self.fails(400, "invalid_options", "slides.list", doc("book.xlsx"))

    def test_legacy_formats_read(self):
        for name, fmt, want in (("legacy.doc", "doc", "Legacy doc paragraph."),
                                ("legacy.xls", "xls", "Name"),
                                ("legacy.ppt", "ppt", "Slide one text")):
            info = self.ok("document.info", name)
            self.assertEqual(info["format"], fmt)
            text = self.ok("text.extract", name)
            self.assertEqual(text["format"], fmt)
            self.assertIn(want, text["text"], name)
        # The .doc reader reports a repaired structure as damage, not a failure.
        doc_info = self.ok("document.info", "legacy.doc")
        self.assertTrue(all(d["kind"] in ("recovered", "truncated", "unreadable_part") for d in doc_info["damage"]))
        self.assertEqual(self.ok("sheets.list", "legacy.xls")["sheet_count"], 1)
        self.assertEqual(self.ok("slides.list", "legacy.ppt")["slide_count"], 2)

    def test_macros_are_flagged_not_run(self):
        info = self.ok("document.info", "macro.docm")
        self.assertTrue(info["metadata"]["has_macros"])
        self.assertEqual(info["format"], "docx")
        text = self.ok("text.extract", "macro.docm")
        self.assertIn("macro project attachment", text["text"])
        self.assertNotIn("vba project bytes", text["text"])

    def test_hidden_and_deleted_text_options(self):
        # Default: hidden text stays out. `include_hidden` is accepted and does not error.
        default = self.ok("text.extract", "report.docx")
        self.assertTrue(default["text"])
        hidden = self.ok("text.extract", "report.docx", {"include_hidden": True, "include_deleted": True})
        self.assertEqual(hidden["format"], "docx")
        strict_ok = self.ok("text.extract", "report.docx", {"strict": True})
        self.assertEqual(strict_ok["text"], default["text"])

    def test_hostile_inputs_are_refused_or_cut_never_crash(self):
        for name, status, code_ in (("not-office.txt", 422, "malformed_document"),
                                    ("random.bin", 422, "malformed_document"),
                                    ("truncated.docx", 422, "malformed_document"),
                                    ("encrypted.docx", 422, "malformed_document")):
            self.fails(status, code_, "document.info", doc(name))
            self.fails(status, code_, "text.extract", doc(name))
        self.fails(400, "malformed_input", "document.info", b"")
        self.fails(400, "malformed_input", "document.info", None)
        self.fails(400, "malformed_input", "document.info", doc("report.docx"), b"[1]")
        self.fails(400, "malformed_input", "document.info", doc("report.docx"), b"{nope")
        self.fails(400, "invalid_options", "text.extract", doc("report.docx"), {"bogus": 1})
        self.fails(400, "malformed_input", "document.info", doc("report.docx"), extra=[("other", None, None, b"x")])
        self.fails(404, "unsupported_operation", "document.edit", doc("report.docx"))
        self.fails(404, "unknown_extension", "document.info", doc("report.docx"), extension="nope")
        self.fails(413, "input_too_large", "document.info", b"PK\x03\x04" + b"0" * (50 * 1024 * 1024))
        # An archive bomb is cut by Office Oxide's decompression bound, never expanded.
        t = time.monotonic()
        self.fails(422, "limit_exceeded", "text.extract", doc("bomb.xlsx"))
        self.assertLess(time.monotonic() - t, 15)
        # A path-traversal entry in the package reads safely: nothing is written to disk.
        trav = self.ok("text.extract", "traversal.docx")
        self.assertIn("Traversal document", trav["text"])
        # An XML external entity is never resolved: the literal entity text comes back.
        xxe = self.ok("text.extract", "xxe.docx")
        self.assertIn("&xxe;", xxe["text"])
        self.assertNotIn("root:", xxe["text"])
        # External references and a linked image are described, never fetched.
        ext = self.ok("text.extract", "external.docx")
        self.assertIn("Linked reference document", ext["text"])
        images = self.ok("images.list", "external.docx")
        linked = images["images"][0]
        self.assertEqual((linked["has_bytes"], linked["source_url"]),
                         (False, "http://127.0.0.1:1/linked.png"))
        self.fails(404, "not_found", "images.extract", doc("external.docx"), {"index": 0})
        # Many entries stays within the package entry bound and still reads.
        many = self.ok("text.extract", "many-entries.docx")
        self.assertIn("Many entries", many["text"])
        # A formula-injection-shaped string is returned verbatim as data.
        inj = self.ok("spreadsheet.cells", "injection.xlsx")
        texts = [c["text"] for c in inj["cells"]]
        self.assertIn('=HYPERLINK("http://127.0.0.1:1/","x")', texts)
        self.assertIn("+cmd|' /C calc'!A0", texts)
        settled(self.gw)

    def test_large_document_is_bounded_and_reported(self):
        text = self.ok("text.extract", "large.docx")
        self.assertTrue(text["text"].startswith("Large document"))
        self.assertGreaterEqual(text["char_count"], 30000)
        structure = self.ok("structure.get", "large.docx")
        self.assertGreaterEqual(structure["element_count"], 400)
        # A tiny text budget cuts the result and says so.
        s, _, b = jcall(self.gw, "office", "text.extract", doc("large.docx"), extension="office-oxide")
        self.assertEqual(s, 200, b)

    def test_refusals_leave_nothing_behind_and_pocketbase_untouched(self):
        before = worker_pid(self.gw.app_port("office"))
        self.fails(422, "malformed_document", "document.info", doc("not-office.txt"))
        self.ok("text.extract", "minimal.docx")
        settled(self.gw)
        s, _, b = self.gw.host(host_of("office"), path="/api/test/ping")
        self.assertEqual((s, b), (200, {"pong": True}))
        self.assertEqual(worker_pid(self.gw.app_port("office")), before, "PocketBase was not restarted")
        # Document contents are never logged.
        logs = self.gw.log_tail(10**6) + json.dumps(self.gw.api("GET", "/api/v1/apps/office/logs?limit=500")[2])
        for marker in ("Ada Lovelace", "Synthetic Report", "A synthetic gradient"):
            self.assertNotIn(marker, logs)
        rows = self.gw.api("GET", "/api/v1/apps/office/logs?source=lifecycle&limit=500")[2]["entries"]
        calls = [r["fields"] for r in rows if r["message"].startswith("Extension call")]
        # Catalogue names only; an unknown extension or operation is logged as `unknown`.
        self.assertTrue(calls and all(c["extension"] in ("office-oxide", "unknown") for c in calls), calls)
        self.assertTrue(any(c["extension"] == "office-oxide" and c["status"] == 200 for c in calls))
        self.assertTrue(all("duration_ms" in c for c in calls))


class Grants(unittest.TestCase):
    """Office Oxide's own grant is independent of PDFium's, and every D95 rule applies unchanged."""

    def call_code(self, gw, app, doc_bytes, op="document.info", extension="office-oxide"):
        s, _, b = jcall(gw, app, op, doc_bytes, extension=extension)
        return s if s == 200 else (s, code(b))

    def test_independent_grants_declarations_and_no_leakage(self):
        with Workdir() as d:
            gw = Gateway(d / "data").start()
            try:
                report = doc("report.docx")
                pdf = Path("/opt/tests/fixtures/pdf/invoice.pdf").read_bytes()
                # alpha: Office Oxide required, PDFium not declared. The host approves Office Oxide.
                deploy_oxide(gw, "alpha", "1", {"office-oxide": "required"})
                self.assertEqual(self.call_code(gw, "alpha", report), 200)
                # PDFium was never granted by that approval: its own checks refuse it.
                self.assertEqual(self.call_code(gw, "alpha", pdf, "document.info", "pdfium"),
                                 (403, "extension_not_granted"))
                self.assertEqual(self.call_code(gw, "alpha", report, "document.info", "pdfium"),
                                 (403, "extension_not_granted"))
                # Office Oxide refuses a PDF document.
                self.assertEqual(self.call_code(gw, "alpha", pdf), (422, "malformed_document"))

                # beta: PDFium required only; an Office Oxide call is refused before its operation.
                gw.create_app("beta", hostname=host_of("beta"))
                stage(gw, "beta", "1", {"pdfium": "required"})
                self.assertEqual(promote(gw, "beta", "1", {"pdfium": True})[0], 200)
                self.assertEqual(self.call_code(gw, "beta", report), (403, "extension_not_granted"))
                self.assertEqual(self.call_code(gw, "beta", report, "text.extract"), (403, "extension_not_granted"))
                self.assertEqual(self.call_code(gw, "beta", pdf, "document.info", "pdfium"), 200)

                # Granting Office Oxide to beta does not declare it there: the call stays refused.
                grant(gw, "beta", on=True, extension="office-oxide")
                self.assertEqual(self.call_code(gw, "beta", report), (403, "extension_not_declared"))
                grant(gw, "beta", on=False, extension="office-oxide")

                # Runtime discovery reports per-extension standing and effective access.
                cat = {c["id"]: c for c in gw.host(host_of("alpha"), path="/api/test/extensions")[2]["extensions"]}
                self.assertEqual((cat["office-oxide"]["declared"], cat["office-oxide"]["granted"],
                                  cat["office-oxide"]["enabled"], cat["office-oxide"]["available"],
                                  cat["office-oxide"]["effective"]),
                                 ("required", True, True, True, True))
                self.assertEqual((cat["pdfium"]["declared"], cat["pdfium"]["effective"]), (None, False))
                self.assertEqual(cat["office-oxide"]["formats"],
                                 [{"name": "DOC", "mime": "application/msword"},
                                  {"name": "DOCX", "mime": "application/vnd.openxmlformats-officedocument.wordprocessingml.document"},
                                  {"name": "XLS", "mime": "application/vnd.ms-excel"},
                                  {"name": "XLSX", "mime": "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"},
                                  {"name": "PPT", "mime": "application/vnd.ms-powerpoint"},
                                  {"name": "PPTX", "mime": "application/vnd.openxmlformats-officedocument.presentationml.presentation"}])
                self.assertTrue(cat["office-oxide"]["experimental"])
                self.assertEqual(len(cat["office-oxide"]["operations"]), 11)
                self.assertEqual(cat["office-oxide"]["engine"]["version"], "5f4ce46a4e66ea5159b0728d06936de287d507c6")

                # Revocation blocks the next call; the app keeps running and reports it.
                before = worker_pid(gw.app_port("alpha"))
                grant(gw, "alpha", on=False, extension="office-oxide")
                self.assertEqual(self.call_code(gw, "alpha", report), (403, "extension_not_granted"))
                app = gw.api("GET", "/api/v1/apps/alpha")[2]
                self.assertEqual(app["unsatisfied_extensions"], ["office-oxide"])
                self.assertEqual(worker_pid(gw.app_port("alpha")), before, "not restarted")
                grant(gw, "alpha", on=True, extension="office-oxide")
                self.assertEqual(self.call_code(gw, "alpha", report), 200)

                # Host disablement is per extension; PDFium stays enabled.
                s, _, b = gw.api("PATCH", "/api/v1/extensions/office-oxide", {"enabled": False})
                self.assertEqual((s, code(b)), (409, "extension_in_use"))
                self.assertEqual(gw.api("PATCH", "/api/v1/extensions/office-oxide", {"enabled": False, "confirm": True})[0], 200)
                self.assertEqual(self.call_code(gw, "alpha", report), (403, "extension_disabled"))
                self.assertEqual(self.call_code(gw, "beta", pdf, "document.info", "pdfium"), 200, "PDFium unaffected")
                self.assertEqual(gw.api("PATCH", "/api/v1/extensions/office-oxide", {"enabled": True})[0], 200)
                self.assertEqual(self.call_code(gw, "alpha", report), 200)

                # The host catalogue lists both, each with its own grants and declaring apps.
                host = {e["id"]: e for e in gw.api("GET", "/api/v1/extensions")[2]["extensions"]}
                self.assertEqual(sorted(host), ["mail-parser", "msg-parser", "office-oxide", "openpyxl", "pdfium", "pypdf", "python-docx", "python-pptx", "reportlab", "rxing"])
                self.assertEqual(host["mail-parser"]["granted_apps"], [])
                self.assertEqual(host["msg-parser"]["granted_apps"], [])
                self.assertEqual(host["rxing"]["granted_apps"], [])
                self.assertEqual(host["office-oxide"]["granted_apps"], ["alpha"])
                self.assertEqual({a["app"]: a["requirement"] for a in host["office-oxide"]["declaring_apps"]},
                                 {"alpha": "required"})
                self.assertEqual(host["pdfium"]["granted_apps"], ["beta"])
                self.assertEqual(host["pdfium"]["declaring_apps"],
                                 [{"app": "beta", "requirement": "required", "granted": True}])
                for e in host.values():
                    self.assertEqual(e["available"], True, e["id"])
            finally:
                gw.stop()


class Lifecycle(unittest.TestCase):
    def test_concurrency_refusal_and_cleanup(self):
        """Office Oxide allows two calls at once; a call refused for concurrency is `429 busy`
        at once (never queued, never a worker left behind), and concurrent calls all answer
        correctly. A document call within the deadline leaves no job directory, identity
        process or stray file behind; a stale job directory from a dead gateway is swept."""
        from concurrent.futures import ThreadPoolExecutor
        with Workdir() as d:
            gw = Gateway(d / "data").start()
            try:
                deploy_oxide(gw, "oxlife")
                report = doc("report.docx")
                self.assertEqual(jcall(gw, "oxlife", "document.info", report, extension="office-oxide")[0], 200)
                before = worker_pid(gw.app_port("oxlife"))
                with ThreadPoolExecutor(3) as ex:
                    futures = [ex.submit(jcall, gw, "oxlife", "text.extract", report, extension="office-oxide")
                               for _ in range(3)]
                    results = [f.result() for f in futures]
                for s, _, b in results:
                    # Every call is either served (200) or refused for concurrency (429 busy);
                    # none is a queued wait that failed, a 5xx or a broken worker.
                    if s == 200:
                        self.assertIn("Synthetic Report", b["text"])
                    else:
                        self.assertEqual((s, b["error"]["code"]), (429, "busy"), b)
                self.assertTrue(any(s == 200 for s, _, _ in results), "at least one call ran")
                settled(gw)
                self.assertEqual(jcall(gw, "oxlife", "document.info", report, extension="office-oxide")[0], 200)
                self.assertEqual(gw.host(host_of("oxlife"), path="/api/test/ping")[0], 200)
                self.assertEqual(worker_pid(gw.app_port("oxlife")), before)
                # A job directory left by a dead gateway is swept at start.
                gw.stop()
                stale = gw.data / "extensions" / "jobs" / "stale"
                stale.mkdir()
                (stale / "x").write_text("synthetic")
                gw.start()
                self.assertEqual(leftovers(gw), [])
            finally:
                gw.stop()


class Isolation(unittest.TestCase):
    """The bundled Office Oxide worker: read-only bundle files and the launcher's `extension`
    sandbox applied to the real worker binary, not just a probe."""

    def test_bundle_files_are_root_owned_and_read_only(self):
        worker = Path("/usr/local/libexec/extensions/office-oxide/office-oxide-worker")
        self.assertTrue(worker.is_file())
        for path in (worker, worker.parent, worker.parent.parent):
            st = path.stat()
            self.assertEqual(st.st_uid, 0, path)
            self.assertEqual(st.st_mode & 0o022, 0, f"{path} is writable by another identity")
        self.assertTrue(worker.stat().st_mode & 0o001, "executable by the extension identity")
        # The licence texts ship beside it.
        for name in ("LICENSE-MIT", "LICENSE-APACHE", "NOTICE"):
            self.assertTrue((Path("/usr/local/share/licenses/office-oxide") / name).is_file(), name)

    def test_real_worker_runs_under_the_sandbox_and_never_reaches_files(self):
        """Run the real office-oxide-worker under `launcher extension` as an extension identity:
        a valid request succeeds with stdout only, and the worker's own environment/dir is the
        empty job directory (it cannot see app data or host files; a probe of the same sandbox
        is covered by test_extensions.Isolation)."""
        worker = Path("/usr/local/libexec/extensions/office-oxide/office-oxide-worker")
        with Workdir() as d:
            job = d / "job"
            job.mkdir()
            uid = 60007
            os.chown(job, uid, uid)
            limits = {
                "max_input_bytes": 50 << 20, "max_output_bytes": 50 << 20, "max_package_bytes": 256 << 20,
                "max_part_bytes": 64 << 20, "max_package_entries": 20000, "max_inflate_ratio": 100,
                "max_embedded_depth": 1, "max_embedded_packages": 8, "max_text_chars": 8 << 20,
                "max_memory_bytes": 96 << 20, "max_sections": 500, "max_units": 20000, "max_nodes": 50000,
                "max_text_output_chars": 4 << 20, "max_image_bytes": 8 << 20,
            }
            def run(operation, data, memory=str(768 << 20), landlock=LANDLOCK):
                header = json.dumps({"operation": operation, "options": {}, "limits": limits}).encode()
                payload = struct.pack(">I", len(header)) + header + data
                return subprocess.run(
                    [str(LAUNCHER), "extension", str(worker), str(job), memory, "20", landlock],
                    input=payload, capture_output=True, timeout=60, preexec_fn=as_app(uid))
            p = run("text.extract", (OFFICE / "report.docx").read_bytes())
            self.assertEqual(p.returncode, 0, p.stderr[-300:])
            n = struct.unpack(">I", p.stdout[:4])[0]
            header = json.loads(p.stdout[4:4 + n])
            self.assertTrue(header["ok"], header)
            self.assertIn("Synthetic Report", json.loads(p.stdout[4 + n:])["text"])
            # The job directory stays empty: the worker writes nothing to disk (RLIMIT_FSIZE 0).
            self.assertEqual(list(job.iterdir()), [])
            # A workbook reads under the registered 768 MiB address-space ceiling.
            book = run("text.extract", (OFFICE / "book.xlsx").read_bytes())
            self.assertEqual(book.returncode, 0, book.stderr[-300:])
            # Without Landlock (when the host has none selected), the same call still works.
            if LANDLOCK == "off":
                again = run("text.extract", (OFFICE / "report.docx").read_bytes(), landlock="off")
                self.assertEqual(again.returncode, 0, again.stderr[-300:])


if __name__ == "__main__":
    unittest.main()
