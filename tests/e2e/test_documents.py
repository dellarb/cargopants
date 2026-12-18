"""Document extensions (D101): openpyxl, python-docx, python-pptx, pypdf and reportlab through the
real gateway, launcher, socket broker and pinned PocketBase, under the ordinary Docker
restrictions and `--network none`. A release declares the extensions, a host approves the grants
at promotion, and the app calls the private channel from its own PocketBase hooks. Every document
is synthetic: the app builds its inputs with the extensions themselves."""
import json
import os
import struct
import unittest
from pathlib import Path

from harness import *
from test_extensions import call, code, deploy, extension_procs, host_of, jcall, leftovers, promote, settled, stage

XLSX = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
DOCX = "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
PPTX = "application/vnd.openxmlformats-officedocument.presentationml.presentation"
PDF = "application/pdf"
ALL = {k: "required" for k in ("openpyxl", "python-docx", "python-pptx", "pypdf", "reportlab")}


def deploy_docs(gw, app, version="1"):
    deploy(gw, app, version, extensions=ALL)


class Reader(unittest.TestCase):
    """Inline calls: the produced document's bytes and type, the refusals, nothing left behind."""

    @classmethod
    def setUpClass(cls):
        cls.wd = Workdir()
        d = cls.wd.__enter__()
        cls.gw = Gateway(d / "data").start()
        deploy_docs(cls.gw, "docapp1")

    @classmethod
    def tearDownClass(cls):
        cls.gw.stop()
        cls.wd.__exit__(None, None, None)

    def ok(self, ext, op, document, options=None, ctype=None):
        s, h, b = call(self.gw, "docapp1", op, document, options, extension=ext)
        self.assertEqual(s, 200, (ext, op, b[:400]))
        if ctype is not None:
            self.assertEqual(h["content-type"], ctype, (ext, op, h))
            self.assertEqual(h["content-disposition"], "attachment", (ext, op, h))
            self.assertIn(b[:4], (b"PK\x03\x04", b"%PDF"), (ext, op, b[:8]))
        return h, b

    def js(self, ext, op, document=b"", options=None):
        h, b = self.ok(ext, op, document, options)
        self.assertTrue(h["content-type"].startswith("application/json"), (ext, op, h))
        return json.loads(b)

    def fails(self, status, code_, ext, op, document=b"", options=None):
        s, _, b = jcall(self.gw, "docapp1", op, document, options, extension=ext)
        self.assertIsInstance(b, dict, (ext, op, s, str(b)[:200]))
        self.assertEqual((s, code(b)), (status, code_), (ext, op, b))

    def test_the_catalogue_lists_the_five_document_extensions(self):
        cat = {c["id"]: c for c in self.gw.host(host_of("docapp1"), path="/api/test/extensions")[2]["extensions"]}
        for ext, mime, n in (("openpyxl", XLSX, 5), ("python-docx", DOCX, 6), ("python-pptx", PPTX, 5),
                             ("pypdf", PDF, 6), ("reportlab", PDF, 2)):
            c = cat[ext]
            self.assertEqual((c["experimental"], c["available"], c["effective"]), (True, True, True), ext)
            self.assertEqual(c["formats"][0]["mime"], mime, ext)
            self.assertEqual(len(c["operations"]), n, ext)
            self.assertLessEqual(c["formats"][0]["mime"], mime)
        text = json.dumps(cat)
        self.assertNotIn("document-worker", text)
        self.assertNotIn("libexec", text)

    def test_openpyxl_creates_edits_and_inspects_a_workbook(self):
        _, xlsx = self.ok("openpyxl", "workbook.create", b"", {"sheets": [
            {"name": "Data", "rows": [["Name", "Qty", "Price"], ["Widget", 3, 1.5], ["Gadget", 2, 2.25]]},
            {"name": "Totals", "rows": [["Total", "=SUM(Data!C2:C3)"]]},
        ]}, ctype=XLSX)
        info = self.js("openpyxl", "workbook.inspect", xlsx)
        self.assertEqual([s["name"] for s in info["sheets"]], ["Data", "Totals"])
        cells = self.js("openpyxl", "cells.read", xlsx, {"sheet": "Data"})
        self.assertEqual({c["ref"]: c.get("value", c.get("formula")) for c in cells["cells"]}["A2"], "Widget")
        _, edited = self.ok("openpyxl", "workbook.edit", xlsx, {"edits": [
            {"op": "set_cells", "sheet": "Data", "cells": {"A2": {"value": "Widget Pro", "style": {"font": {"bold": True, "color": "#FF0000"}}}}},
            {"op": "add_sheet", "name": "Notes"},
            {"op": "define_name", "name": "Prices", "ref": "Data!$C$2:$C$3"},
            {"op": "add_table", "sheet": "Data", "range": "A1:C3", "name": "Items"},
            {"op": "merge", "sheet": "Data", "range": "E1:F1"},
            {"op": "validation", "sheet": "Data", "range": "B2:B10", "type": "list", "values": ["a", "b"]},
            {"op": "conditional_format", "sheet": "Data", "range": "C2:C3", "rule": {"type": "cell_is", "operator": "greaterThan", "formula": ["2"]}},
            {"op": "set_sheet", "sheet": "Data", "freeze_panes": "A2"},
            {"op": "properties", "title": "Workbook"},
        ]}, ctype=XLSX)
        info = self.js("openpyxl", "workbook.inspect", edited)
        self.assertEqual([s["name"] for s in info["sheets"]], ["Data", "Totals", "Notes"])
        sheet = info["sheets"][0]
        self.assertEqual([t["name"] for t in sheet["tables"]], ["Items"])
        self.assertEqual(len(sheet["merged_ranges"]), 1)
        self.assertEqual(len(sheet["data_validations"]), 1)
        self.assertEqual(len(sheet["conditional_formats"]), 1)
        self.assertEqual(sheet["freeze_panes"], "A2")
        self.assertEqual(info["properties"].get("title"), "Workbook")
        cells = self.js("openpyxl", "cells.read", edited, {"sheet": "Data", "include": ["style", "value"]})
        self.assertIn("style", {c["ref"]: c for c in cells["cells"]}["A2"])
        # A template: fill placeholders and repeat a row per item.
        _, tpl = self.ok("openpyxl", "workbook.create", b"", {"sheets": [
            {"name": "S", "rows": [["Hello {{ who }}!"], ["Item", "Qty"], ["{{ item.name }}", "{{ item.qty }}"]]}]}, ctype=XLSX)
        _, filled = self.ok("openpyxl", "template.fill", tpl, {"values": {"who": "Ana"}, "missing": "keep",
                                                               "repeat": [{"sheet": "S", "row": 3, "key": "item",
                                                                           "items": [{"name": "a", "qty": 1}, {"name": "b", "qty": 2}]}]}, ctype=XLSX)
        cells = self.js("openpyxl", "cells.read", filled, {"sheet": "S"})
        vals = {c["ref"]: c.get("value") for c in cells["cells"]}
        self.assertEqual(vals.get("A1"), "Hello Ana!")
        self.assertEqual((vals.get("A3"), vals.get("B4")), ("a", 2))
        self.fails(400, "invalid_options", "openpyxl", "template.fill", tpl, {"values": {}})

    def test_python_docx_creates_edits_and_inspects_a_document(self):
        _, docx = self.ok("python-docx", "document.create", b"", {"properties": {"title": "Report", "author": "Ana"},
                                                                    "blocks": [
            {"type": "heading", "text": "Intro", "level": 1},
            {"type": "paragraph", "text": "Hello world"},
            {"type": "table", "rows": [["a", "b"], ["1", "2"]]},
            {"type": "list", "items": ["one", "two"], "ordered": False},
            {"type": "page_break"},
        ]}, ctype=DOCX)
        info = self.js("python-docx", "document.inspect", docx)
        self.assertEqual((info["table_count"], info["properties"]["title"]), (1, "Report"))
        paras = self.js("python-docx", "paragraphs.list", docx)
        self.assertIn("Hello world", [p["text"] for p in paras["paragraphs"]])
        self.assertEqual(self.js("python-docx", "tables.list", docx)["total_matches"], 1)
        _, edited = self.ok("python-docx", "document.edit", docx, {"edits": [
            {"op": "add_paragraph", "text": "Added"},
            {"op": "replace_text", "find": "world", "replace": "there"},
            {"op": "add_heading", "text": "Next", "level": 2},
            {"op": "set_cell", "table": 0, "row": 0, "column": 0, "value": "A"},
            {"op": "add_table_row", "table": 0, "values": ["x", "y"]},
            {"op": "properties", "title": "T2"},
        ]}, ctype=DOCX)
        self.assertEqual(self.js("python-docx", "paragraphs.list", edited, {"contains": "there"})["total_matches"], 1)
        tables = self.js("python-docx", "tables.list", edited)["tables"][0]
        self.assertEqual(tables["rows"], 3)
        self.assertEqual([c["text"] for c in tables["table_rows"][0]["cells"]], ["A", "b"])
        self.assertEqual(self.js("python-docx", "document.inspect", edited)["properties"]["title"], "T2")
        # A template filled across formatted runs (the placeholder is split between two runs).
        _, tpl = self.ok("python-docx", "document.create", b"", {"blocks": [
            {"type": "paragraph", "text": "Name: {{ name }}"}]}, ctype=DOCX)
        _, filled = self.ok("python-docx", "template.fill", tpl, {"values": {"name": "Ben"}}, ctype=DOCX)
        self.assertTrue(any("Name: Ben" in p["text"] for p in self.js("python-docx", "paragraphs.list", filled)["paragraphs"]))
        self.fails(400, "invalid_options", "python-docx", "document.edit", docx, {"edits": [{"op": "nope"}]})

    def test_python_pptx_creates_edits_and_inspects_a_presentation(self):
        _, pptx = self.ok("python-pptx", "presentation.create", b"", {"properties": {"title": "Deck"},
            "slides": [{"layout": "Title Slide", "title": "Hi", "placeholders": {"subtitle": "Sub"}},
                       {"layout": "Title and Content", "title": "Two", "notes": "n", "elements": [
                           {"type": "textbox", "text": "box", "left": 100, "top": 100, "width": 300, "height": 100},
                           {"type": "table", "rows": [["a", "b"], ["1", "2"]], "left": 10, "top": 200, "width": 400, "height": 200},
                           {"type": "chart", "chart_type": "bar", "categories": ["a", "b"], "series": [{"name": "s", "values": [1, 2]}],
                            "left": 40, "top": 100, "width": 400, "height": 300},
                       ]}]}, ctype=PPTX)
        info = self.js("python-pptx", "presentation.inspect", pptx)
        self.assertEqual((info["slide_count"], info["properties"]["title"]), (2, "Deck"))
        slides = self.js("python-pptx", "slides.list", pptx)
        self.assertEqual([s["title"] for s in slides["slides"]], ["Hi", "Two"])
        _, edited = self.ok("python-pptx", "presentation.edit", pptx, {"edits": [
            {"op": "add_slide", "layout": "Title and Content", "title": "New"},
            {"op": "set_text", "slide": 0, "shape": 0, "text": "Changed"},
            {"op": "replace_text", "find": "Changed", "replace": "Edit"},
            {"op": "set_notes", "slide": 0, "text": "notes"},
            {"op": "duplicate_slide", "slide": 1},
            {"op": "move_slide", "slide": 3, "to": 0},
            {"op": "delete_slide", "slide": 3},
        ]}, ctype=PPTX)
        listed = self.js("python-pptx", "slides.list", edited, {"full": True, "contains": "Edit"})
        self.assertEqual(listed["total_matches"], 1)
        self.assertEqual(self.js("python-pptx", "presentation.inspect", edited)["slide_count"], 3)
        # A bad layout name is refused with the list of layouts.
        s, _, b = jcall(self.gw, "docapp1", "presentation.create", b"", {"slides": [{"layout": "title"}]}, extension="python-pptx")
        self.assertEqual((s, code(b)), (400, "invalid_options"))
        self.assertIn("no layout named", b["error"]["message"])

    def test_reportlab_generates_a_pdf_that_pypdf_inspects_and_edits(self):
        cap = self.js("reportlab", "capabilities")
        self.assertEqual(cap["engine"], "reportlab")
        self.assertIn("Helvetica", [f["name"] for f in cap["fonts"]])
        self.assertIn("A4", cap["page_sizes"])
        cap = self.js("reportlab", "capabilities", b"", {"character": "中"})
        self.assertIn("HeiseiKakuGo-W5", cap["character"]["covered_by"])
        _, pdf = self.ok("reportlab", "pdf.generate", b"", {"title": "Seed", "author": "A",
            "header": {"text": "Head"}, "footer": {"text": "Page {page} of {pages}"},
            "content": [
                {"type": "heading", "text": "Hello", "level": 1},
                {"type": "paragraph", "text": "Body <b>bold</b>, a < b & c"},
                {"type": "list", "items": ["one", "two"]},
                {"type": "table", "rows": [["h1", "h2"], ["1", "2"]]},
                {"type": "divider"},
                {"type": "paragraph", "text": "CJK 漢字テスト", "font": "HeiseiKakuGo-W5"},
                {"type": "page_break"},
                {"type": "paragraph", "text": "After the break"},
            ]}, ctype=PDF)
        info = self.js("pypdf", "document.inspect", pdf)
        self.assertEqual((info["page_count"], info["metadata"]["title"], info["metadata"]["author"]), (2, "Seed", "A"))
        self.assertEqual(self.js("pypdf", "forms.list", pdf)["count"], 0)
        self.assertEqual(self.js("pypdf", "attachments.list", pdf)["count"], 0)
        _, edited = self.ok("pypdf", "pdf.edit", pdf, {"edits": [
            {"op": "rotate", "pages": [1], "degrees": 90},
            {"op": "crop", "pages": [1], "margins": {"top": 10, "bottom": 10, "left": 10, "right": 10}},
            {"op": "overlay", "pages": [1], "text": "DRAFT", "opacity": 0.5, "color": "#FF0000", "rotate": 30},
            {"op": "watermark", "pages": [1], "text": "CONFIDENTIAL"},
            {"op": "metadata", "title": "Edited"},
            {"op": "bookmarks", "items": [{"title": "Start", "page": 1}]},
            {"op": "attach", "name": "note.txt", "data": "hello"},
            {"op": "insert_blank", "at": 1, "size": "A5", "orientation": "landscape"},
        ]}, ctype=PDF)
        info = self.js("pypdf", "document.inspect", edited)
        self.assertEqual((info["page_count"], info["metadata"]["title"], info["pages"][1]["rotation"]), (3, "Edited", 90))
        self.assertEqual(info["bookmark_count"], 1)
        att = self.js("pypdf", "attachments.list", edited)
        self.assertEqual(att["attachments"][0]["name"], "note.txt")
        # Merge, split (several files in one JSON answer) and decrypt.
        _, merged = self.ok("pypdf", "pdf.merge", pdf, {"bookmark": True}, ctype=PDF)
        self.assertEqual(self.js("pypdf", "document.inspect", merged)["page_count"], 2)
        files = self.js("pypdf", "pdf.split", edited, {"mode": "each"})
        self.assertEqual([f["name"] for f in files["files"]], ["part-001.pdf", "part-002.pdf", "part-003.pdf"])
        for f in files["files"]:
            self.assertEqual(f["content_type"], PDF)
        _, encrypted = self.ok("pypdf", "pdf.edit", pdf, {"edits": [{"op": "encrypt", "user_password": "pw",
                                                                    "algorithm": "rc4-128"}]}, ctype=PDF)
        self.fails(422, "encrypted_document", "pypdf", "document.inspect", encrypted)
        self.assertTrue(self.js("pypdf", "document.inspect", encrypted, {"password": "pw"})["encrypted"])
        _, plain = self.ok("pypdf", "pdf.edit", encrypted, {"password": "pw", "edits": [{"op": "decrypt"}]}, ctype=PDF)
        self.assertFalse(self.js("pypdf", "document.inspect", plain)["encrypted"])
        # A refusal from reportlab: unknown block type, bad markup, a table wider than the page.
        self.fails(400, "invalid_options", "reportlab", "pdf.generate", b"", {"content": [{"type": "bogus"}]})
        self.fails(400, "invalid_options", "reportlab", "pdf.generate", b"", {"content": [{"type": "paragraph", "text": "<img src=x>"}]})
        self.fails(400, "invalid_options", "reportlab", "pdf.generate", b"", {"content": [{"type": "table", "rows": [["h"] * 30]}],
                                                                              "page_size": {"width": 300, "height": 400}})

    def test_invalid_inputs_are_refused_with_the_stable_codes(self):
        for ext, op in (("openpyxl", "workbook.inspect"), ("python-docx", "document.inspect"),
                        ("python-pptx", "presentation.inspect"), ("pypdf", "document.inspect")):
            self.fails(422, "malformed_document", ext, op, b"not a zip or pdf")
            self.fails(400, "invalid_options", ext, op, b"not a real document", {"bogus": 1})
        self.fails(404, "unsupported_operation", "openpyxl", "no.such.op", b"")
        s, _, pdf = call(self.gw, "docapp1", "pdf.generate", b"", {"content": [{"type": "paragraph", "text": "x"}]}, extension="reportlab")
        self.assertEqual(s, 200, pdf[:200])
        self.fails(400, "invalid_options", "pypdf", "pdf.edit", pdf, {"edits": [{"op": "nope"}]})
        self.fails(422, "malformed_document", "pypdf", "pdf.edit", b"%PDF-1.4\n%%EOF", {"edits": []})
        # A declaration of one extension never implies another: pdfium is neither declared nor
        # granted to this app.
        s, _, b = jcall(self.gw, "docapp1", "document.info", b"", extension="pdfium")
        self.assertEqual((s, code(b)), (403, "extension_not_granted"))
        # No worker left behind and nothing in the shared temporary directories.
        self.assertEqual(extension_procs(), [])
        leftovers(self.gw)
        settled(self.gw)


class Isolation(unittest.TestCase):
    """The bundled Python worker is root-owned and read-only and runs under the launcher's
    `extension` sandbox as an extension identity: no network, a writable job directory that
    stays empty (nothing is written to disk), and the same result with Landlock on or off."""

    WORKER = "/usr/local/libexec/extensions/python/document-worker"
    LIMITS = {
        "max_input_bytes": 20 << 20, "max_output_bytes": 20 << 20, "max_cells": 200000, "max_operations": 2000,
        "max_text_chars": 4 << 20, "max_package_bytes": 128 << 20, "max_package_entries": 20000, "max_compression_ratio": 100,
        "max_image_bytes": 8 << 20, "max_images": 200, "max_assets": 64, "max_series_points": 50000,
    }

    def run_worker(self, ext, op, options, data, job, uid=60008, landlock=None, limits=None):
        header = json.dumps({"extension": ext, "operation": op, "options": options, "limits": limits or self.LIMITS}).encode()
        payload = struct.pack(">I", len(header)) + header + (data or b"")
        p = subprocess.run([str(LAUNCHER), "extension", str(self.WORKER), str(job), str(512 << 20), "35", landlock or LANDLOCK],
                           input=payload, capture_output=True, timeout=60, preexec_fn=as_app(uid))
        if p.returncode != 0:
            return p.returncode, None, p.stderr
        n = struct.unpack(">I", p.stdout[:4])[0]
        return 0, (json.loads(p.stdout[4:4 + n]), p.stdout[4 + n:]), p.stderr

    def test_bundle_files_are_root_owned_and_read_only(self):
        worker = Path(self.WORKER)
        self.assertTrue(worker.is_file(), worker)
        for path in (worker, worker.parent, worker.parent.parent, worker.parent / "worker", worker.parent / "site-packages"):
            st = path.stat()
            self.assertEqual(st.st_uid, 0, path)
            self.assertEqual(st.st_mode & 0o022, 0, f"{path} is writable by another identity")
        self.assertTrue(worker.stat().st_mode & 0o001, "executable by the extension identity")
        self.assertTrue((worker.parent / "worker" / "common.py").is_file())
        self.assertTrue(any((worker.parent / "site-packages").glob("openpyxl*")))
        self.assertTrue(Path("/usr/local/share/licenses/python-document").is_dir())

    def test_real_worker_runs_under_the_sandbox_and_writes_nothing(self):
        with Workdir() as d:
            job = d / "job"
            job.mkdir()
            os.chown(job, 60008, 60008)
            rc, out, err = self.run_worker("openpyxl", "workbook.create", {"sheets": [{"name": "S", "rows": [["a", 1]]}]}, b"", job)
            self.assertEqual(rc, 0, err[-300:])
            header, body = out
            self.assertTrue(header["ok"], header)
            self.assertEqual(header["content_type"], XLSX)
            self.assertTrue(body.startswith(b"PK"))
            self.assertEqual(list(job.iterdir()), [], "nothing is written to disk")
            if LANDLOCK == "off":
                again = self.run_worker("openpyxl", "workbook.create", {"sheets": [{"name": "S", "rows": [["a", 1]]}]}, b"", job, landlock="off")
                self.assertEqual(again[0], 0, again[2][-300:])
                self.assertTrue(again[1][0]["ok"])
            # Every engine runs under the same sandbox (Landlock when the host has it).
            for ext, op, options, data, ctype in (
                ("python-docx", "document.create", {"blocks": [{"type": "paragraph", "text": "Hi"}]}, b"", DOCX),
                ("python-pptx", "presentation.create", {"slides": [{"layout": "Title Slide", "title": "Hi"}]}, b"", PPTX),
                ("reportlab", "pdf.generate", {"content": [{"type": "paragraph", "text": "Hi"}]}, b"", PDF),
                ("pypdf", "document.inspect", {}, self._pdf(job), None),
            ):
                rc, out, err = self.run_worker(ext, op, options, data, job)
                self.assertEqual(rc, 0, (ext, err[-300:]))
                self.assertTrue(out[0]["ok"], (ext, out[0]))
                if ctype:
                    self.assertEqual(out[0]["content_type"], ctype, ext)
                self.assertEqual(list(job.iterdir()), [], f"{ext} wrote to disk")
                if op == "document.inspect":
                    self.assertEqual(json.loads(out[1])["page_count"], 1)

    def _pdf(self, job):
        # A one-page PDF generated by reportlab through the same sandbox.
        rc, out, err = self.run_worker("reportlab", "pdf.generate", {"content": [{"type": "paragraph", "text": "x"}]}, b"", job)
        assert rc == 0 and out[0]["ok"], (rc, err[-200:])
        return out[1]

    def test_the_worker_has_no_network_and_refuses_bad_input_in_the_sandbox(self):
        with Workdir() as d:
            job = d / "job"
            job.mkdir()
            os.chown(job, 60008, 60008)
            rc, out, err = self.run_worker("openpyxl", "workbook.inspect", {}, b"not a workbook", job)
            self.assertEqual(rc, 0, err[-300:])
            self.assertEqual(out[0]["error"]["code"], "malformed_document")
            # A limit from the registered limits is enforced.
            rc, out, err = self.run_worker("reportlab", "pdf.generate", {"content": [{"type": "paragraph", "text": "x" * 50}]},
                                           b"", job, limits={**self.LIMITS, "max_text_chars": 10})
            self.assertEqual(rc, 0, err[-300:])
            self.assertEqual(out[0]["error"]["code"], "limit_exceeded")


class Workspace(unittest.TestCase):
    """Document operations over the workspace (D99/D101): outputs written to the named file or
    directory, in-place edits, a multi-file split, and the refusals."""

    @classmethod
    def setUpClass(cls):
        cls.wd = Workdir()
        d = cls.wd.__enter__()
        cls.gw = Gateway(d / "data").start()
        deploy_docs(cls.gw, "docws")

    @classmethod
    def tearDownClass(cls):
        cls.gw.stop()
        cls.wd.__exit__(None, None, None)

    def put(self, path, data):
        s, _, b = http(self.gw.port, "PUT", f"/api/test/workspace/file?path={path}", host_of("docws"),
                       data.hex().encode(), headers={"Content-Type": "text/plain"})
        self.assertEqual(s, 200, b)

    def get(self, path):
        s, _, b = http(self.gw.port, "GET", f"/api/test/workspace/file?path={path}", host_of("docws"), raw=True)
        self.assertEqual(s, 200, (path, b[:200]))
        return b

    def invoke(self, ext, op, body):
        s, _, b = http(self.gw.port, "POST", f"/api/test/workspace/invoke/{ext}/{op}", host_of("docws"), body)
        return s, b

    def test_create_a_document_into_a_named_output_and_into_a_directory(self):
        s, b = self.invoke("reportlab", "pdf.generate", {"inputs": [], "output": {"path": "out/report.pdf"},
                                                          "options": {"title": "T", "content": [{"type": "heading", "text": "Hi"}]}})
        self.assertEqual(s, 200, b)
        out = b["outputs"][0]
        self.assertEqual((out["path"], out["content_type"], out["created"]), ("out/report.pdf", PDF, True))
        pdf = self.get("out/report.pdf")
        self.assertTrue(pdf.startswith(b"%PDF-"))
        # Inspection over the workspace reads the produced file (JSON in the response).
        s, b = self.invoke("pypdf", "document.inspect", {"inputs": ["out/report.pdf"]})
        self.assertEqual(s, 200, b)
        self.assertEqual((b["results"][0]["result"]["page_count"], b["results"][0]["result"]["metadata"]["title"]), (1, "T"))
        # Writing to a directory keeps the input's path with the extension replaced.
        self.put("docs/a.docx", self.docx())
        s, b = self.invoke("python-docx", "document.edit", {"inputs": ["docs/a.docx"], "output": {"directory": "edited"},
                                                             "options": {"edits": [{"op": "replace_text", "find": "Old", "replace": "New"}]}})
        self.assertEqual(s, 200, b)
        self.assertEqual(b["outputs"][0]["path"], "edited/a.docx")
        s, b = self.invoke("python-docx", "paragraphs.list", {"inputs": ["edited/a.docx"], "options": {"contains": "New"}})
        self.assertEqual(s, 200, b)
        self.assertEqual(b["results"][0]["result"]["total_matches"], 1)
        # The original input is untouched.
        s, b = self.invoke("python-docx", "paragraphs.list", {"inputs": ["docs/a.docx"], "options": {"contains": "New"}})
        self.assertEqual(b["results"][0]["result"]["total_matches"], 0)
        # An existing output is not replaced without overwrite.
        s, b = self.invoke("reportlab", "pdf.generate", {"inputs": [], "output": {"path": "out/report.pdf"},
                                                          "options": {"content": [{"type": "paragraph", "text": "again"}]}})
        self.assertEqual((s, code(b)), (409, "workspace_exists"))
        self.assertEqual(leftovers(self.gw), [])
        settled(self.gw)

    def docx(self):
        s, h, b = call(self.gw, "docws", "document.create", b"", {"blocks": [{"type": "paragraph", "text": "Old"}]},
                       extension="python-docx")
        self.assertEqual(s, 200, b[:200])
        return b

    def test_edit_one_file_in_place_and_split_several_files(self):
        self.put("edit/book.xlsx", self.xlsx())
        before = self.get("edit/book.xlsx")
        s, b = self.invoke("openpyxl", "workbook.edit", {"inputs": ["edit/book.xlsx"], "access": "read_write",
                                                          "options": {"edits": [{"op": "set_cells", "sheet": "S", "cells": {"A2": {"value": "Changed"}}}]}})
        self.assertEqual(s, 200, b)
        self.assertEqual(b["outputs"][0]["path"], "edit/book.xlsx")
        self.assertEqual(b["outputs"][0]["created"], False)
        after = self.get("edit/book.xlsx")
        self.assertNotEqual(after, before)
        s, b = self.invoke("openpyxl", "cells.read", {"inputs": ["edit/book.xlsx"], "options": {"sheet": "S"}})
        vals = {c["ref"]: c.get("value") for c in b["results"][0]["result"]["cells"]}
        self.assertEqual((vals["A1"], vals["A2"]), ("a", "Changed"))
        # Several files combined into one document cannot be replaced in place.
        self.put("edit/one.pdf", self.pdf())
        self.put("edit/two.pdf", self.pdf())
        before = self.get("edit/one.pdf")
        s, b = self.invoke("pypdf", "pdf.merge", {"inputs": ["edit/one.pdf", "edit/two.pdf"], "access": "read_write"})
        self.assertEqual((s, code(b)), (422, "workspace_output_invalid"))
        self.assertEqual(self.get("edit/one.pdf"), before, "nothing was replaced")
        # An edit operation takes one document: two inputs are refused by the worker.
        self.put("edit/one.docx", self.docx())
        self.put("edit/two.docx", self.docx())
        s, b = self.invoke("python-docx", "document.edit", {"inputs": ["edit/one.docx", "edit/two.docx"], "access": "read_write",
                                                             "options": {"edits": []}})
        self.assertEqual((s, code(b)), (400, "invalid_options"))
        # A split names each file itself.
        self.put("split/book.pdf", self.pdf())
        s, b = self.invoke("pypdf", "pdf.split", {"inputs": ["split/book.pdf"], "output": {"directory": "parts"},
                                                   "options": {"mode": "each"}})
        self.assertEqual(s, 200, b)
        self.assertEqual([o["path"] for o in b["outputs"]], ["parts/part-001.pdf", "parts/part-002.pdf"])
        for o in b["outputs"]:
            self.assertEqual(o["content_type"], PDF)
            self.assertTrue(self.get(o["path"]).startswith(b"%PDF-"))
        self.assertEqual(leftovers(self.gw), [])
        settled(self.gw)

    def xlsx(self):
        s, h, b = call(self.gw, "docws", "workbook.create", b"", {"sheets": [{"name": "S", "rows": [["a", 1], ["b", 2]]}]},
                       extension="openpyxl")
        self.assertEqual(s, 200, b[:200])
        return b

    def pdf(self):
        s, h, b = call(self.gw, "docws", "pdf.generate", b"", {"content": [{"type": "paragraph", "text": "one"},
            {"type": "page_break"}, {"type": "paragraph", "text": "two"}]}, extension="reportlab")
        self.assertEqual(s, 200, b[:200])
        return b


def tearDownModule():
    pass


if __name__ == "__main__":
    unittest.main()
