"""Assertion tests for the document extension worker (D101) and its Python engines.

Run with the pinned dev environment:

    python3 -m venv /tmp/dwenv && /tmp/dwenv/bin/pip install --require-hashes --only-binary=:all: \\
        -r extensions/python/requirements.txt
    DOCUMENT_WORKER_PYTHON=/tmp/dwenv/bin/python /tmp/dwenv/bin/python tests/python/test_documents.py

Every test drives the real worker entrypoint (extensions/python/document-worker) through the
same stdin/stdout protocol the gateway uses (tests/python/harness.py), so what is tested is what
ships. Synthetic data only."""

import base64
import io
import json
import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import harness as h  # noqa: E402

try:
    from PIL import Image
except Exception:  # pragma: no cover - the pinned environment always has Pillow
    Image = None

XLSX = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
DOCX = "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
PPTX = "application/vnd.openxmlformats-officedocument.presentationml.presentation"
PDF = "application/pdf"


def image_bytes(fmt="PNG", colour=(200, 10, 10), size=(60, 40)):
    buf = io.BytesIO()
    Image.new("RGB", size, colour).save(buf, fmt)
    return buf.getvalue()


def b64(data):
    return {"base64": base64.b64encode(data).decode("ascii")}


class Base(unittest.TestCase):
    def ok(self, reply):
        self.assertTrue(reply.ok, f"refused: {reply.error}")
        return reply

    def refused(self, reply, code=None):
        self.assertFalse(reply.ok, "expected a refusal")
        if code is not None:
            self.assertEqual(reply.error.get("code"), code, reply.error)
        return reply.error

    def js(self, reply):
        self.ok(reply)
        self.assertEqual(reply.content_type, "application/json")
        return reply.json


# ---------------------------------------------------------------------------- openpyxl

class OpenpyxlTests(Base):
    def create(self):
        r = self.ok(h.call("openpyxl", "workbook.create", {"sheets": [
            {"name": "Data", "rows": [["Name", "Qty", "Price"], ["Widget", 3, 1.5], ["Gadget", 2, 2.25]]},
            {"name": "Totals", "rows": [["Total", "=SUM(Data!C2:C3)"]]},
        ]}, [b""]))
        self.assertEqual(r.content_type, XLSX)
        self.assertTrue(r.body.startswith(b"PK"))
        return r.body

    def test_create_inspect_read_and_roundtrip(self):
        data = self.create()
        info = self.js(h.call("openpyxl", "workbook.inspect", {}, [data]))
        self.assertEqual(info["format"], "xlsx")
        self.assertEqual([s["name"] for s in info["sheets"]], ["Data", "Totals"])
        self.assertEqual(info["sheet_count"], 2)
        cells = self.js(h.call("openpyxl", "cells.read", {"sheet": "Totals"}, [data]))
        kinds = {c["ref"]: c for c in cells["cells"]}
        self.assertEqual(kinds["A1"]["value"], "Total")
        self.assertEqual(kinds["B1"].get("formula") or kinds["B1"].get("value"), "=SUM(Data!C2:C3)")
        styled = self.js(h.call("openpyxl", "cells.read", {"sheet": "Data", "include": ["style", "value"]}, [data]))
        self.assertIn("style", styled["cells"][0])
        self.assertFalse(styled["truncated"])

    def test_every_edit_operation(self):
        data = self.create()
        edits = [
            {"op": "merge", "sheet": "Data", "range": "E1:F1"},
            {"op": "unmerge", "sheet": "Data", "range": "E1:F1"},
            {"op": "set_cells", "sheet": "Data", "cells": {"A2": {"value": "Widget Pro", "style": {"font": {"bold": True, "color": "#FF0000"}}}}},
            {"op": "set_range", "sheet": "Data", "start": "E1", "values": [["k", "v"], ["x", 1]]},
            {"op": "append_rows", "sheet": "Data", "rows": [["Extra", 1, 2]]},
            {"op": "clear_range", "sheet": "Data", "range": "E2:E2"},
            {"op": "style_range", "sheet": "Data", "range": "A1:C1", "style": {"font": {"bold": True}, "fill": {"color": "#EEEEEE"}}},
            {"op": "dimensions", "sheet": "Data", "columns": {"A": {"width": 20}}, "rows": {"1": {"height": 30}}},
            {"op": "insert_rows", "sheet": "Data", "at": 2, "count": 1},
            {"op": "delete_rows", "sheet": "Data", "at": 2, "count": 1},
            {"op": "insert_cols", "sheet": "Data", "at": 4, "count": 1},
            {"op": "delete_cols", "sheet": "Data", "at": 4, "count": 1},
            {"op": "add_table", "sheet": "Data", "range": "A1:C3", "name": "Items"},
            {"op": "remove_table", "name": "Items"},
            {"op": "define_name", "name": "Prices", "ref": "Data!$C$2:$C$3"},
            {"op": "remove_name", "name": "Prices"},
            {"op": "validation", "sheet": "Data", "range": "B2:B10", "type": "list", "values": ["a", "b"]},
            {"op": "conditional_format", "sheet": "Data", "range": "C2:C3", "rule": {"type": "cell_is", "operator": "greaterThan", "formula": ["2"], "style": {"fill": {"color": "#FFCCCC"}}}},
            {"op": "clear_conditional_formats", "sheet": "Data"},
            {"op": "page_setup", "sheet": "Data", "orientation": "landscape", "fit_to_width": 1},
            {"op": "add_chart", "sheet": "Data", "type": "bar", "anchor": "H2", "title": "Prices", "categories": "A2:A3", "series": [{"title": "Price", "values": "C2:C3"}]},
            {"op": "remove_charts", "sheet": "Data"},
            {"op": "add_image", "sheet": "Data", "image": b64(image_bytes()), "anchor": "K2"},
            {"op": "remove_images", "sheet": "Data"},
            {"op": "hyperlink", "sheet": "Data", "cell": "A1", "url": "https://example.com/x"},
            {"op": "comment", "sheet": "Data", "cell": "B1", "text": "note"},
            {"op": "add_sheet", "name": "Notes"},
            {"op": "copy_sheet", "sheet": "Data", "new_name": "Copy"},
            {"op": "rename_sheet", "sheet": "Copy", "new_name": "Copy2"},
            {"op": "move_sheet", "sheet": "Copy2", "index": 0},
            {"op": "set_sheet", "sheet": "Notes", "state": "hidden", "tab_color": "#00FF00"},
            {"op": "delete_sheet", "sheet": "Copy2"},
            {"op": "properties", "title": "Workbook", "creator": "Ana"},
        ]
        for e in edits:
            reply = h.call("openpyxl", "workbook.edit", {"edits": [e]}, [data])
            self.assertTrue(reply.ok, f"{e['op']}: {reply.error}")
            self.assertEqual(reply.content_type, XLSX)
            self.assertTrue(reply.body.startswith(b"PK"), e["op"])
            data = reply.body
        # The result reopens and shows what the edits changed.
        final = h.call("openpyxl", "workbook.edit", {"edits": [
            {"op": "define_name", "name": "Prices", "ref": "Data!$C$2:$C$3"},
            {"op": "add_table", "sheet": "Data", "range": "A1:C3", "name": "Items"},
            {"op": "add_image", "sheet": "Data", "image": b64(image_bytes()), "anchor": "K2"},
            {"op": "add_chart", "sheet": "Data", "type": "bar", "anchor": "H2", "series": [{"title": "P", "values": "C2:C3"}]},
            {"op": "validation", "sheet": "Data", "range": "B2:B10", "type": "list", "values": ["a", "b"]},
            {"op": "conditional_format", "sheet": "Data", "range": "C2:C3", "rule": {"type": "cell_is", "operator": "greaterThan", "formula": ["2"]}},
            {"op": "set_sheet", "sheet": "Data", "freeze_panes": "A2", "auto_filter": "A1:C3", "zoom": 120},
            {"op": "comment", "sheet": "Data", "cell": "B1", "text": "note"},
            {"op": "hyperlink", "sheet": "Data", "cell": "A1", "url": "https://example.com/x"},
            {"op": "properties", "title": "Workbook", "creator": "Ana"},
        ]}, [data])
        out = self.ok(final).body
        info = self.js(h.call("openpyxl", "workbook.inspect", {}, [out]))
        data_sheet = next(s for s in info["sheets"] if s["name"] == "Data")
        self.assertEqual([t["name"] for t in data_sheet["tables"]], ["Items"])
        self.assertEqual(len(data_sheet["images"]), 1)
        self.assertEqual(len(data_sheet["charts"]), 1)
        self.assertGreaterEqual(len(data_sheet["data_validations"]), 1)
        self.assertEqual(len(data_sheet["conditional_formats"]), 1)
        self.assertEqual(data_sheet["freeze_panes"], "A2")
        self.assertEqual(data_sheet["auto_filter"], "A1:C3")
        self.assertEqual(data_sheet["comments"], 1)
        self.assertEqual(data_sheet["hyperlinks"], 1)
        self.assertEqual(info["properties"].get("title"), "Workbook")
        self.assertIn("Prices", json.dumps(info))
        cells = self.js(h.call("openpyxl", "cells.read", {"sheet": "Data", "include": ["comment", "hyperlink", "style"]}, [out]))
        by = {c["ref"]: c for c in cells["cells"]}
        self.assertEqual(by["A1"]["hyperlink"], "https://example.com/x")
        self.assertEqual(by["B1"]["comment"]["text"], "note")
        self.assertIn("style", by["A1"])

    def test_unknown_edit_and_bad_options_are_refused(self):
        data = self.create()
        e = self.refused(h.call("openpyxl", "workbook.edit", {"edits": [{"op": "freeze"}]}, [data]), "invalid_options")
        self.assertIn("unknown op", e["message"])
        self.refused(h.call("openpyxl", "workbook.edit", {"edits": [], "bogus": 1}, [data]), "invalid_options")
        self.refused(h.call("openpyxl", "workbook.inspect", {"bogus": 1}, [data]), "invalid_options")
        self.refused(h.call("openpyxl", "workbook.inspect", {}, [b"not a zip"]), "malformed_document")
        self.refused(h.call("openpyxl", "workbook.inspect", {}, [b""]), "malformed_document")
        self.refused(h.call("openpyxl", "workbook.create", {"sheets": []}, [b""]), "invalid_options")
        self.refused(h.call("openpyxl", "no.such.op", {}, [data]), "unsupported_operation")
        self.refused(h.call("openpyxl", "workbook.edit", {"edits": [{"op": "add_sheet", "name": "Data"}]}, [data]), "invalid_options")
        self.refused(h.call("openpyxl", "workbook.edit", {"edits": [{"op": "delete_sheet", "sheet": "Bogus"}]}, [data]), "invalid_options")
        self.refused(h.call("openpyxl", "workbook.edit", {"edits": [{"op": "set_cells", "sheet": "Data", "cells": {"ZZZZ": 1}}]}, [data]), "invalid_options")

    def test_macro_workbook_is_refused_and_lossy_features_need_allow_loss(self):
        import zipfile

        base = self.create()
        buf = io.BytesIO()
        with zipfile.ZipFile(io.BytesIO(base)) as src, zipfile.ZipFile(buf, "w") as dst:
            for info in src.infolist():
                data = src.read(info)
                if info.filename == "[Content_Types].xml":
                    data = data.replace(b"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml",
                                        b"application/vnd.ms-excel.sheet.macroEnabled.main+xml")
                dst.writestr(info.filename, data)
            dst.writestr("xl/vbaProject.bin", b"macro")
        macro = buf.getvalue()
        self.refused(h.call("openpyxl", "workbook.inspect", {}, [macro]), "unsupported_content")
        self.refused(h.call("openpyxl", "workbook.edit", {"edits": []}, [macro]), "unsupported_content")
        # A feature openpyxl cannot keep on a round trip: a cell comment author/thread or a chart
        # style part. Dropping the chart style part is the simplest: remove [Content_Types] entry
        # and add an unknown part the fidelity guard does not know.
        buf = io.BytesIO()
        with zipfile.ZipFile(io.BytesIO(base)) as src, zipfile.ZipFile(buf, "w") as dst:
            for info in src.infolist():
                dst.writestr(info.filename, src.read(info))
            dst.writestr("xl/slicers/slicer1.xml", b"<slicer/>")
        lossy = buf.getvalue()
        e = self.refused(h.call("openpyxl", "workbook.edit", {"edits": []}, [lossy]), "unsupported_content")
        self.assertTrue(e["message"])
        r = self.ok(h.call("openpyxl", "workbook.edit", {"edits": [], "allow_loss": True}, [lossy]))
        self.assertTrue(r.body.startswith(b"PK"))

    def test_template_fill_and_repeat(self):
        tpl = self.ok(h.call("openpyxl", "workbook.create", {"sheets": [
            {"name": "S", "rows": [["Hello {{ who }}!"], ["{{ price }}"], ["Item", "Qty"], ["{{ item.name }}", "{{ item.qty }}"]]}]}, [b""])).body
        r = self.ok(h.call("openpyxl", "template.fill", {"values": {"who": "Ana", "price": 12}, "repeat": [], "missing": "keep"}, [tpl]))
        cells = self.js(h.call("openpyxl", "cells.read", {"sheet": "S", "include_empty": True}, [r.body]))
        vals = {c["ref"]: c["value"] for c in cells["cells"]}
        self.assertEqual(vals.get("A1"), "Hello Ana!")
        self.assertEqual(vals.get("A2"), 12)
        r = self.ok(h.call("openpyxl", "template.fill", {"values": {}, "missing": "keep", "repeat": [
            {"sheet": "S", "row": 4, "key": "item", "items": [{"name": "a", "qty": 1}, {"name": "b", "qty": 2}]}]}, [tpl]))
        cells = self.js(h.call("openpyxl", "cells.read", {"sheet": "S"}, [r.body]))
        vals = {c["ref"]: c["value"] for c in cells["cells"]}
        self.assertEqual(vals.get("A4"), "a")
        self.assertEqual(vals.get("B5"), 2)
        e = self.refused(h.call("openpyxl", "template.fill", {"values": {"who": "Ana"}}, [tpl]), "invalid_options")
        self.assertIn("price", e["message"])
        e = self.refused(h.call("openpyxl", "template.fill", {"values": {}, "missing": "keep", "repeat": [
            {"sheet": "S", "row": 4, "key": "item", "items": [{"name": "a"}]}]}, [tpl]), "invalid_options")
        self.assertIn("item.qty", e["message"])

    def test_fidelity_guard_reports_what_was_lost(self):
        # Removing a sheet another sheet's formula refers to (Data, referenced by Totals) warns.
        data = self.create()
        r = h.call("openpyxl", "workbook.edit", {"edits": [{"op": "delete_sheet", "sheet": "Data"}]}, [data])
        self.assertTrue(r.ok, r.error)
        warnings = r.meta.get("warnings") or []
        self.assertTrue(any(w["code"] == "dangling_references" for w in warnings), warnings)
        # A part openpyxl cannot keep (a slicer) is refused unless the caller accepts the loss.
        self.refused(h.call("openpyxl", "workbook.edit", {"edits": []}, [self.with_part(data, "xl/slicers/slicer1.xml", b"<slicer/>")]), "unsupported_content")
        r = self.ok(h.call("openpyxl", "workbook.edit", {"edits": [], "allow_loss": True}, [self.with_part(data, "xl/slicers/slicer1.xml", b"<slicer/>")]))
        self.assertTrue(any(w["code"] == "content_dropped" for w in (r.meta.get("warnings") or [])), r.meta)

    @staticmethod
    def with_part(data, name, blob):
        import zipfile

        buf = io.BytesIO()
        with zipfile.ZipFile(io.BytesIO(data)) as src, zipfile.ZipFile(buf, "w") as dst:
            for info in src.infolist():
                dst.writestr(info.filename, src.read(info))
            dst.writestr(name, blob)
        return buf.getvalue()


# ---------------------------------------------------------------------------- python-docx

class DocxTests(Base):
    def create(self):
        spec = {
            "properties": {"title": "Report", "author": "Ana"},
            "header": {"text": "Head"},
            "footer": {"text": "Foot"},
            "blocks": [
                {"type": "heading", "text": "Intro", "level": 1},
                {"type": "paragraph", "text": "Hello world"},
                {"type": "table", "rows": [["a", "b"], ["1", "2"]]},
                {"type": "list", "items": ["one", "two"], "ordered": False},
                {"type": "image", "image": b64(image_bytes()), "width": 40, "height": 30},
                {"type": "page_break"},
            ],
        }
        r = self.ok(h.call("python-docx", "document.create", spec, [b""]))
        self.assertEqual(r.content_type, DOCX)
        self.assertTrue(r.body.startswith(b"PK"))
        return r.body

    def test_create_inspect_lists(self):
        data = self.create()
        info = self.js(h.call("python-docx", "document.inspect", {}, [data]))
        self.assertEqual(info["format"], "docx")
        self.assertEqual(info["table_count"], 1)
        self.assertEqual(info["image_count"], 1)
        self.assertEqual(info["properties"].get("title"), "Report")
        self.assertTrue(info["sections"])
        paras = self.js(h.call("python-docx", "paragraphs.list", {}, [data]))
        texts = [p["text"] for p in paras["paragraphs"]]
        self.assertIn("Hello world", texts)
        self.assertTrue(any("Intro" in t for t in texts))
        self.assertEqual(paras["total_matches"], len(texts))
        tables = self.js(h.call("python-docx", "tables.list", {}, [data]))
        self.assertEqual(tables["tables"][0]["rows"], 2)
        self.assertEqual(tables["total_matches"], 1)
        filtered = self.js(h.call("python-docx", "paragraphs.list", {"contains": "zzz"}, [data]))
        self.assertEqual(filtered["paragraphs"], [])

    def test_every_edit_operation(self):
        data = self.create()
        edits = [
            {"op": "add_paragraph", "text": "Added"},
            {"op": "add_heading", "text": "Next", "level": 2},
            {"op": "add_list", "items": ["x", "y"]},
            {"op": "add_list", "items": ["n1", "n2"], "ordered": True},
            {"op": "replace_text", "find": "world", "replace": "there"},
            {"op": "add_page_break"},
            {"op": "add_section"},
            {"op": "section_setup", "section": 0, "orientation": "landscape", "margins": {"top": 40, "bottom": 40, "left": 40, "right": 40}},
            {"op": "properties", "title": "T2", "author": "Me"},
            {"op": "header_footer", "kind": "header", "text": "New header"},
            {"op": "header_footer", "kind": "footer", "text": "New footer"},
            {"op": "set_style", "style": "Normal", "font": {"size": 11, "name": "Arial"}},
            {"op": "set_paragraph", "block": 0, "alignment": "center"},
            {"op": "set_cell", "table": 0, "row": 0, "column": 0, "value": "A"},
            {"op": "add_table_row", "table": 0, "values": ["x", "y"]},
            {"op": "delete_table_row", "table": 0, "row": 2},
            {"op": "add_table", "rows": [["h1", "h2"], ["v1", "v2"]], "style": "Table Grid"},
            {"op": "add_image", "image": b64(image_bytes("JPEG")), "width": 30, "height": 20},
            {"op": "comment", "block": {"contains": "Added"}, "text": "hello"},
            {"op": "move_block", "block": 2, "where": "start"},
        ]
        out = data
        for e in edits:
            reply = h.call("python-docx", "document.edit", {"edits": [e]}, [out])
            self.assertTrue(reply.ok, f"{e['op']}: {reply.error}")
            self.assertEqual(reply.content_type, DOCX)
            self.assertTrue(reply.body.startswith(b"PK"), e["op"])
            out = reply.body
        info = self.js(h.call("python-docx", "document.inspect", {}, [out]))
        self.assertEqual(info["properties"].get("title"), "T2")
        self.assertEqual(info["table_count"], 2)
        self.assertGreaterEqual(info["image_count"], 2)
        paras = self.js(h.call("python-docx", "paragraphs.list", {"contains": "there"}, [out]))
        self.assertEqual(paras["total_matches"], 1)
        self.assertGreaterEqual(paras["total_matches"], 1)
        # delete_block removes a paragraph.
        before = self.js(h.call("python-docx", "paragraphs.list", {"limit": 1000}, [out]))["paragraphs"]
        r = self.ok(h.call("python-docx", "document.edit", {"edits": [{"op": "delete_block", "block": {"contains": "Added"}}]}, [out]))
        after = self.js(h.call("python-docx", "paragraphs.list", {"limit": 1000}, [r.body]))["paragraphs"]
        self.assertEqual(len(after), len(before) - 1)
        self.assertFalse(any("Added" in p["text"] for p in after))

    def test_unknown_and_bad_input_is_refused(self):
        data = self.create()
        e = self.refused(h.call("python-docx", "document.edit", {"edits": [{"op": "nope"}]}, [data]), "invalid_options")
        self.assertIn("unknown op", e["message"])
        self.refused(h.call("python-docx", "document.inspect", {}, [b"nope"]), "malformed_document")
        self.refused(h.call("python-docx", "document.create", {"blocks": [{"type": "bogus"}]}, [b""]), "invalid_options")
        self.refused(h.call("python-docx", "document.edit", {"edits": [{"op": "set_cell", "table": 9, "row": 0, "column": 0, "value": "x"}]}, [data]), "invalid_options")
        self.refused(h.call("python-docx", "document.edit", {"edits": [{"op": "set_cell", "table": 0, "row": 99, "column": 0, "value": "x"}]}, [data]), "invalid_options")
        self.refused(h.call("python-docx", "no.such.op", {}, [data]), "unsupported_operation")

    def test_template_fill_across_runs_and_repeat(self):
        import zipfile

        data = self.ok(h.call("python-docx", "document.create", {"blocks": [
            {"type": "paragraph", "text": "Name: {{ name }}"},
            {"type": "table", "rows": [["Item", "Qty"], ["{{ item.name }}", "{{ item.qty }}"]]},
        ]}, [b""])).body
        # Split "{{ name }}" across two runs the way Word does, to prove the fill joins runs.
        buf = io.BytesIO()
        with zipfile.ZipFile(io.BytesIO(data)) as src, zipfile.ZipFile(buf, "w") as dst:
            for info in src.infolist():
                blob = src.read(info)
                if info.filename == "word/document.xml":
                    text = blob.decode("utf-8")
                    self.assertIn("{{ name }}", text)
                    text = text.replace("{{ name }}", "{{ na</w:t></w:r><w:r><w:t>me }}", 1)
                    blob = text.encode("utf-8")
                dst.writestr(info.filename, blob)
        split = buf.getvalue()
        r = self.ok(h.call("python-docx", "template.fill", {"values": {"name": "Ben"}, "missing": "keep", "repeat": [
            {"table": 0, "row": 1, "key": "item", "items": [{"name": "a", "qty": 1}, {"name": "b", "qty": 2}]}]}, [split]))
        paras = self.js(h.call("python-docx", "paragraphs.list", {}, [r.body]))
        self.assertTrue(any("Name: Ben" in p["text"] for p in paras["paragraphs"]), paras["paragraphs"])
        tables = self.js(h.call("python-docx", "tables.list", {}, [r.body]))
        self.assertEqual(tables["tables"][0]["rows"], 3)
        rows = tables["tables"][0]["table_rows"]
        self.assertEqual([c["text"] for c in rows[1]["cells"]], ["a", "1"])
        self.assertEqual([c["text"] for c in rows[2]["cells"]], ["b", "2"])
        e = self.refused(h.call("python-docx", "template.fill", {"values": {}, "missing": "keep", "repeat": [
            {"table": 0, "row": 1, "key": "item", "items": [{"name": "a"}]}]}, [data]), "invalid_options")
        self.assertIn("item.qty", e["message"])


# ---------------------------------------------------------------------------- python-pptx

class PptxTests(Base):
    def create(self):
        spec = {
            "properties": {"title": "Deck", "author": "Ana"},
            "slides": [
                {"layout": "Title Slide", "title": "Hi", "placeholders": {"subtitle": "Sub"}},
                {"layout": "Title and Content", "title": "Two", "notes": "n", "elements": [
                    {"type": "textbox", "text": "box", "left": 100, "top": 100, "width": 300, "height": 100},
                    {"type": "shape", "shape": "oval", "left": 10, "top": 10, "width": 100, "height": 100, "fill": "#FF0000"},
                    {"type": "table", "rows": [["a", "b"], ["1", "2"]], "left": 10, "top": 200, "width": 400, "height": 200},
                    {"type": "chart", "chart_type": "bar", "categories": ["a", "b"], "series": [{"name": "s", "values": [1, 2]}], "left": 40, "top": 100, "width": 400, "height": 300},
                    {"type": "image", "image": b64(image_bytes()), "left": 10, "top": 10, "width": 80, "height": 60},
                ]},
            ],
        }
        r = self.ok(h.call("python-pptx", "presentation.create", spec, [b""]))
        self.assertEqual(r.content_type, PPTX)
        self.assertTrue(r.body.startswith(b"PK"))
        return r.body

    def test_create_inspect_and_lists(self):
        data = self.create()
        info = self.js(h.call("python-pptx", "presentation.inspect", {}, [data]))
        self.assertEqual(info["format"], "pptx")
        self.assertEqual(info["slide_count"], 2)
        self.assertEqual(info["properties"].get("title"), "Deck")
        self.assertGreaterEqual(len(info["layouts"]), 3)
        kinds = [s["type"] for s in info["slides"][1]["shapes"]]
        self.assertGreaterEqual(len(kinds), 5)
        slides = self.js(h.call("python-pptx", "slides.list", {}, [data]))
        self.assertEqual(slides["total_matches"], 2)
        self.assertEqual(slides["slides"][0]["title"], "Hi")
        filtered = self.js(h.call("python-pptx", "slides.list", {"contains": "Two"}, [data]))
        self.assertEqual(filtered["total_matches"], 1)

    def test_every_edit_operation(self):
        data = self.create()
        edits = [
            {"op": "duplicate_slide", "slide": 1},
            {"op": "delete_slide", "slide": 2},
            {"op": "add_slide", "layout": "Title and Content", "title": "New"},
            {"op": "set_text", "slide": 1, "shape": 0, "text": "Changed"},
            {"op": "add_textbox", "slide": 0, "text": "tb", "left": 10, "top": 10, "width": 100, "height": 50},
            {"op": "add_shape", "slide": 0, "type": "oval", "left": 10, "top": 10, "width": 100, "height": 50, "fill": "#0000FF"},
            {"op": "add_image", "slide": 0, "image": b64(image_bytes("JPEG")), "left": 10, "top": 200, "width": 40, "height": 30},
            {"op": "add_table", "slide": 0, "rows": [["h1", "h2"], ["v1", "v2"]], "left": 10, "top": 300, "width": 400, "height": 200},
            {"op": "add_chart", "slide": 0, "type": "column", "categories": ["a", "b"], "series": [{"name": "s", "values": [3, 4]}], "left": 10, "top": 10, "width": 300, "height": 200},
            {"op": "set_notes", "slide": 0, "text": "notes"},
            {"op": "set_background", "slide": 1, "color": "#FFFFFF"},
            {"op": "replace_text", "find": "Changed", "replace": "Edit"},
            {"op": "properties", "title": "P2", "author": "A"},
            {"op": "slide_size", "width": 720, "height": 540},
            {"op": "format_shape", "slide": 0, "shape": 1, "fill": "#00FF00", "line": {"color": "#000000", "width": 2}},
            {"op": "delete_shape", "slide": 0, "shape": 2},
            {"op": "move_slide", "slide": 0, "to": 2},
            {"op": "duplicate_slide", "slide": 0},
            {"op": "delete_slide", "slide": 0},
        ]
        out = data
        for e in edits:
            reply = h.call("python-pptx", "presentation.edit", {"edits": [e]}, [out])
            self.assertTrue(reply.ok, f"{e['op']}: {reply.error}")
            self.assertEqual(reply.content_type, PPTX)
            self.assertTrue(reply.body.startswith(b"PK"), e["op"])
            out = reply.body
        info = self.js(h.call("python-pptx", "presentation.inspect", {}, [out]))
        self.assertEqual(info["properties"].get("title"), "P2")
        self.assertEqual(info["slide_count"], 3)
        self.assertEqual(info["slide_width"], 720.0)
        slides = self.js(h.call("python-pptx", "slides.list", {"contains": "Edit"}, [out]))
        self.assertEqual(slides["total_matches"], 1)
        # set_table_cell and update_chart on the result.
        target_slide = next(i for i, sl in enumerate(info["slides"]) if any(sh.get("table") for sh in sl["shapes"]) and any(sh.get("chart") for sh in sl["shapes"]))
        table_shape = next(i for i, sh in enumerate(info["slides"][target_slide]["shapes"]) if sh.get("table"))
        chart_shape = next(i for i, sh in enumerate(info["slides"][target_slide]["shapes"]) if sh.get("chart"))
        r = self.ok(h.call("python-pptx", "presentation.edit", {"edits": [
            {"op": "set_table_cell", "slide": target_slide, "shape": table_shape, "row": 0, "column": 0, "value": "H"},
            {"op": "update_chart", "slide": target_slide, "shape": chart_shape, "categories": ["x", "y"], "series": [{"name": "s", "values": [9, 8]}]},
        ]}, [out]))
        listed = self.js(h.call("python-pptx", "slides.list", {"full": True, "limit": 200}, [r.body]))
        sl = listed["slides"][target_slide]
        self.assertEqual(sl["shapes"][table_shape]["table"]["cells"][0][0], "H")
        self.assertEqual(sl["shapes"][chart_shape]["chart"]["series"][0]["values"], [9.0, 8.0])

    def test_unknown_layout_and_bad_input_are_refused(self):
        data = self.create()
        e = self.refused(h.call("python-pptx", "presentation.create", {"slides": [{"layout": "title"}]}, [b""]), "invalid_options")
        self.assertIn("no layout named", e["message"])
        self.refused(h.call("python-pptx", "presentation.create", {"slides": [{"layout": 99}]}, [b""]), "invalid_options")
        self.refused(h.call("python-pptx", "presentation.edit", {"edits": [{"op": "nope"}]}, [data]), "invalid_options")
        self.refused(h.call("python-pptx", "presentation.edit", {"edits": [{"op": "add_slide", "layout": 0, "placeholders": {"nope": "x"}}]}, [data]), "invalid_options")
        self.refused(h.call("python-pptx", "presentation.inspect", {}, [b"nope"]), "malformed_document")
        self.refused(h.call("python-pptx", "presentation.edit", {"edits": [{"op": "add_chart", "slide": 0, "type": "bar", "categories": ["a"], "series": [{"name": "s", "values": [1, 2]}]}]}, [data]), "invalid_options")

    def test_template_fill_and_repeat_slides(self):
        tpl = self.ok(h.call("python-pptx", "presentation.create", {"slides": [
            {"layout": "Title Slide", "title": "{{ title }}", "placeholders": {"subtitle": "{{ sub }}"}},
            {"layout": "Title and Content", "title": "{{ item.name }}", "placeholders": {"body": "{{ item.body }}"}},
        ]}, [b""])).body
        r = self.ok(h.call("python-pptx", "template.fill", {"values": {"title": "Hello", "sub": "World"}, "missing": "keep", "repeat_slides": [
            {"slide": 1, "key": "item", "items": [{"name": "A", "body": "aa"}, {"name": "B", "body": "bb"}]}]}, [tpl]))
        slides = self.js(h.call("python-pptx", "slides.list", {}, [r.body]))
        titles = [s["title"] for s in slides["slides"]]
        self.assertEqual(titles, ["Hello", "A", "B"])
        e = self.refused(h.call("python-pptx", "template.fill", {"values": {}, "missing": "error"}, [tpl]), "invalid_options")
        self.assertIn("title", e["message"])


# ---------------------------------------------------------------------------- reportlab

class ReportlabTests(Base):
    def test_capabilities(self):
        cap = self.js(h.call("reportlab", "capabilities", {}, []))
        self.assertEqual(cap["engine"], "reportlab")
        self.assertEqual(cap["engine_version"], "5.1.3")
        names = [f["name"] for f in cap["fonts"]]
        self.assertIn("Helvetica", names)
        self.assertIn("HeiseiKakuGo-W5", names)
        self.assertIn("A4", cap["page_sizes"])
        self.assertIn("paragraph", cap["content_model"]["flow"])
        self.assertIn("chart", cap["content_model"]["positioned"])
        c = self.js(h.call("reportlab", "capabilities", {"character": "中"}, []))
        self.assertEqual(c["character"]["codepoint"], "U+4E2D")
        self.assertIn("HeiseiKakuGo-W5", c["character"]["covered_by"])
        self.refused(h.call("reportlab", "capabilities", {"character": "ab"}, []), "invalid_options")
        self.refused(h.call("reportlab", "capabilities", {"bogus": 1}, []), "invalid_options")

    def test_generate_flow_content_is_a_pdf_pypdf_reads(self):
        spec = {
            "title": "T", "author": "A",
            "header": {"text": "Head"},
            "footer": {"text": "Page {page} of {pages}"},
            "first_page": {"footer": "FIRST"},
            "content": [
                {"type": "heading", "text": "Hello", "level": 1},
                {"type": "heading", "text": "Second", "level": 2},
                {"type": "paragraph", "text": "Body <b>bold</b>, <i>italic</i>, a < b & c"},
                {"type": "paragraph", "text": "Styled", "font": "Times-Roman", "size": 12, "color": "#336699", "alignment": "center"},
                {"type": "list", "items": ["one", "two", {"text": "three", "items": ["sub"]}]},
                {"type": "list", "items": ["a", "b"], "ordered": True},
                {"type": "table", "rows": [["h1", "h2"], ["1", "2"]], "header": True, "col_widths": [100, 150]},
                {"type": "image", "image": b64(image_bytes()), "width": 120},
                {"type": "divider"},
                {"type": "spacer", "height": 20},
                {"type": "paragraph", "text": "CJK 漢字テスト", "font": "HeiseiKakuGo-W5"},
                {"type": "page_break"},
                {"type": "paragraph", "text": "After the break"},
            ],
        }
        r = self.ok(h.call("reportlab", "pdf.generate", spec, []))
        self.assertEqual(r.content_type, PDF)
        self.assertTrue(r.body.startswith(b"%PDF-"))
        info = self.js(h.call("pypdf", "document.inspect", {}, [r.body]))
        self.assertEqual(info["page_count"], 2)
        self.assertEqual(info["engine"], "pypdf")
        meta = info["metadata"] or {}
        self.assertEqual(meta.get("title"), "T")
        self.assertEqual(meta.get("author"), "A")

    def test_generate_positioned_elements_and_charts(self):
        spec = {"content": [{"type": "paragraph", "text": "Body"}], "positioned": [
            {"type": "text", "text": "Boxed", "x": 72, "y": 700, "width": 200, "height": 40, "font": "Helvetica", "size": 12, "color": "#336699", "align": "right", "valign": "bottom"},
            {"type": "text", "text": "Rotated", "x": 300, "y": 650, "rotate": 30},
            {"type": "text", "text": "All pages", "x": 72, "y": 60, "page": "all"},
            {"type": "image", "image": b64(image_bytes()), "x": 72, "y": 500, "width": 80, "height": 60},
            {"type": "shape", "shape": "rect", "x": 200, "y": 500, "width": 80, "height": 40, "fill": "#ffcc00", "stroke": "#000000", "stroke_width": 1},
            {"type": "shape", "shape": "round_rect", "x": 300, "y": 500, "width": 60, "height": 30, "radius": 6, "stroke": "#ff0000"},
            {"type": "shape", "shape": "circle", "x": 380, "y": 500, "width": 40, "height": 40, "fill": "#00ff00"},
            {"type": "shape", "shape": "ellipse", "x": 430, "y": 500, "width": 60, "height": 30, "fill": "#00ffff"},
            {"type": "shape", "shape": "polygon", "points": [[0, 0], [40, 0], [20, 30]], "x": 100, "y": 420, "fill": "#0000ff"},
            {"type": "shape", "shape": "path", "points": [[0, 0], [20, 20], [40, 0]], "x": 150, "y": 420, "stroke": "#000000"},
            {"type": "line", "x1": 72, "y1": 400, "x2": 400, "y2": 400, "stroke": "#000000", "stroke_width": 2},
            {"type": "chart", "chart_type": "bar", "x": 72, "y": 200, "width": 220, "height": 140, "categories": ["a", "b", "c"], "series": [{"name": "S1", "values": [1, 3, 2]}, {"name": "S2", "values": [2, 1, 4]}]},
            {"type": "chart", "chart_type": "line", "x": 300, "y": 200, "width": 220, "height": 140, "categories": ["a", "b", "c"], "series": [{"name": "S1", "values": [1, 3, 2]}], "title": "L"},
            {"type": "chart", "chart_type": "pie", "x": 72, "y": 20, "width": 150, "height": 120, "categories": ["x", "y"], "series": [{"name": "S", "values": [1, 2]}]},
        ]}
        r = self.ok(h.call("reportlab", "pdf.generate", spec, []))
        self.assertTrue(r.body.startswith(b"%PDF-"))
        self.assertEqual(r.meta["summary"]["charts"], 3)
        self.assertEqual(r.meta["summary"]["shapes"], 6)
        info = self.js(h.call("pypdf", "document.inspect", {}, [r.body]))
        self.assertEqual(info["page_count"], 1)

    def test_generate_refusals(self):
        e = self.refused(h.call("reportlab", "pdf.generate", {"content": [{"type": "paragraph", "text": "<img src=x>"}]}, []), "invalid_options")
        self.assertIn("unsupported markup", e["message"])
        self.refused(h.call("reportlab", "pdf.generate", {"content": [{"type": "bogus"}]}, []), "invalid_options")
        self.refused(h.call("reportlab", "pdf.generate", {"content": [{"type": "table", "rows": [["h"] * 30]}], "page_size": {"width": 300, "height": 400}}, []), "invalid_options")
        e = self.refused(h.call("reportlab", "pdf.generate", {"content": [{"type": "paragraph", "text": "x"}], "positioned": [{"type": "text", "text": "t", "x": -100000, "y": 0, "width": 1000000, "height": 1}]}, []), "invalid_options")
        self.assertIn("positioned[0]", e["message"])
        e = self.refused(h.call("reportlab", "pdf.generate", {"content": [{"type": "paragraph", "text": "x"}], "positioned": [{"type": "text", "text": "a very long line that will not fit " * 4, "x": 72, "y": 700, "width": 60, "height": 10}]}, []), "invalid_options")
        self.assertIn("positioned[0]", e["message"])
        self.refused(h.call("reportlab", "pdf.generate", {"content": [{"type": "image", "image": b64(b"not an image")}]}, []), "invalid_options")
        self.refused(h.call("reportlab", "pdf.generate", {"content": [{"type": "image", "image": "logo"}], "assets": []}, []), "invalid_options")
        self.refused(h.call("reportlab", "pdf.generate", {"content": [{"type": "chart", "chart_type": "bar", "categories": ["a"], "series": [{"name": "s", "values": [1, 2]}]}]}, []), "invalid_options")
        self.refused(h.call("reportlab", "pdf.generate", {"content": "not a list"}, []), "invalid_options")
        self.refused(h.call("reportlab", "pdf.generate", {"content": [{"type": "positioned"}]}, []), "invalid_options")
        self.refused(h.call("reportlab", "pdf.generate", {"content": [{"type": "paragraph", "text": "x"}], "page_size": "TABLOIDX"}, []), "invalid_options")
        self.refused(h.call("reportlab", "pdf.generate", {"content": [{"type": "paragraph", "text": "x"}], "positioned": [{"type": "shape", "shape": "star", "x": 0, "y": 0}]}, []), "invalid_options")
        self.refused(h.call("reportlab", "pdf.generate", {"content": [{"type": "paragraph", "text": "x"}], "positioned": [{"type": "bogus"}]}, []), "invalid_options")
        self.refused(h.call("reportlab", "pdf.generate", {"content": [{"type": "image", "image": b64(image_bytes()), "width": 900}]}, []), "invalid_options")
        self.refused(h.call("reportlab", "pdf.generate", {"content": [{"type": "paragraph", "text": "x"}], "margins": {"left": 500, "right": 500}}, []), "invalid_options")
        self.refused(h.call("reportlab", "pdf.generate", {"content": [], "footer": {"page_numbers": True}, "bogus": 1}, []), "invalid_options")
        self.refused(h.call("reportlab", "no.such.op", {}, []), "unsupported_operation")

    def test_generate_limits(self):
        # Page cap, text cap, block cap, image cap, series point cap come from the registered limits.
        many = [{"type": "paragraph", "text": f"line {i}"} for i in range(60)]
        r = h.call("reportlab", "pdf.generate", {"content": many}, [], limits={"max_pages": 1})
        self.refused(r, "limit_exceeded")
        r = h.call("reportlab", "pdf.generate", {"content": [{"type": "paragraph", "text": "x" * 50}]}, [], limits={"max_text_chars": 10})
        self.refused(r, "limit_exceeded")
        r = h.call("reportlab", "pdf.generate", {"content": [{"type": "spacer", "height": 1}] * 10}, [], limits={"max_blocks": 5})
        self.refused(r, "limit_exceeded")
        r = h.call("reportlab", "pdf.generate", {"content": [{"type": "paragraph", "text": "x"}], "positioned": [{"type": "chart", "chart_type": "bar", "categories": ["a", "b", "c"], "series": [{"name": "s", "values": [1, 2, 3]}]}]}, [], limits={"max_series_points": 2})
        self.refused(r, "limit_exceeded")
        r = h.call("reportlab", "pdf.generate", {"content": [{"type": "paragraph", "text": "x"}], "positioned": [{"type": "text", "text": "long " * 50, "x": 0, "y": 0, "width": 100, "height": 10}]}, [], limits={"max_text_chars": 10})
        self.refused(r, "limit_exceeded")
        r = h.call("reportlab", "pdf.generate", {"content": [{"type": "image", "image": b64(image_bytes())}, {"type": "image", "image": b64(image_bytes())}]}, [], limits={"max_images": 1})
        self.refused(r, "limit_exceeded")


# ---------------------------------------------------------------------------- pypdf

class PypdfTests(Base):
    def pdf(self, pages=2):
        content = []
        for i in range(pages):
            if i:
                content.append({"type": "page_break"})
            content.append({"type": "heading", "text": f"Page {i + 1}", "level": 1})
            content.append({"type": "paragraph", "text": "Body " * 40})
        r = self.ok(h.call("reportlab", "pdf.generate", {"title": "Seed", "author": "Seed Author", "content": content}, []))
        got = self.js(h.call("pypdf", "document.inspect", {}, [r.body]))
        self.assertEqual(got["page_count"], pages)
        return r.body

    def test_inspect_forms_and_attachments_list(self):
        data = self.pdf(3)
        info = self.js(h.call("pypdf", "document.inspect", {}, [data]))
        self.assertEqual(info["page_count"], 3)
        self.assertEqual(info["engine_version"], "7.4.1")
        self.assertEqual(info["metadata"].get("title"), "Seed")
        self.assertEqual(len(info["pages"]), 3)
        self.assertEqual(info["form_field_count"], 0)
        forms = self.js(h.call("pypdf", "forms.list", {}, [data]))
        self.assertEqual(forms, {"fields": [], "count": 0})
        att = self.js(h.call("pypdf", "attachments.list", {}, [data]))
        self.assertEqual(att, {"attachments": [], "count": 0})
        self.refused(h.call("pypdf", "document.inspect", {}, [b"not a pdf"]), "malformed_document")
        self.refused(h.call("pypdf", "document.inspect", {}, [b""]), "malformed_document")
        self.refused(h.call("pypdf", "no.such.op", {}, [data]), "unsupported_operation")
        self.refused(h.call("pypdf", "document.inspect", {"bogus": 1}, [data]), "invalid_options")

    def test_page_edits(self):
        data = self.pdf(3)
        edits = [
            {"op": "rotate", "pages": [1], "degrees": 90},
            {"op": "crop", "pages": [1], "margins": {"top": 10, "bottom": 10, "left": 10, "right": 10}},
            {"op": "crop", "pages": [2], "box": [20, 20, 400, 700]},
            {"op": "overlay", "pages": [1], "text": "DRAFT", "opacity": 0.5, "color": "#FF0000", "size": 40, "position": "center", "rotate": 30},
            {"op": "underlay", "pages": 1, "text": "BG", "color": "#00FF00"},
            {"op": "watermark", "pages": 1, "text": "CONFIDENTIAL"},
            {"op": "metadata", "title": "Edited", "author": "Me"},
            {"op": "bookmarks", "items": [{"title": "Start", "page": 1}, {"title": "Second", "page": 2, "depth": 1}]},
            {"op": "attach", "name": "note.txt", "data": "hello"},
            {"op": "insert_blank", "at": 1, "size": "A5", "orientation": "landscape"},
            {"op": "extract", "pages": [2, 4]},
            {"op": "reorder", "order": [2, 1]},
            {"op": "remove", "pages": [1]},
        ]
        out = data
        for e in edits:
            reply = h.call("pypdf", "pdf.edit", {"edits": [e]}, [out])
            self.assertTrue(reply.ok, f"{e['op']}: {reply.error}")
            self.assertEqual(reply.content_type, PDF)
            self.assertTrue(reply.body.startswith(b"%PDF-"), e["op"])
            out = reply.body
        info = self.js(h.call("pypdf", "document.inspect", {}, [out]))
        self.assertEqual(info["metadata"].get("title"), "Edited")
        self.assertEqual(info["metadata"].get("author"), "Me")
        self.assertEqual(info["attachment_count"], 1)
        att = self.js(h.call("pypdf", "attachments.list", {}, [out]))
        self.assertEqual(att["attachments"][0]["name"], "note.txt")
        self.assertEqual(att["attachments"][0]["size"], 5)
        self.assertEqual(info["page_count"], 1)
        # detach removes the attachment.
        r = self.ok(h.call("pypdf", "pdf.edit", {"edits": [{"op": "detach", "name": "note.txt"}]}, [out]))
        self.assertEqual(self.js(h.call("pypdf", "attachments.list", {}, [r.body]))["count"], 0)
        self.refused(h.call("pypdf", "pdf.edit", {"edits": [{"op": "detach", "name": "nope.txt"}]}, [out]), "invalid_options")

    def test_edits_validate_their_arguments(self):
        data = self.pdf(2)
        self.refused(h.call("pypdf", "pdf.edit", {"edits": [{"op": "nope"}]}, [data]), "invalid_options")
        self.refused(h.call("pypdf", "pdf.edit", {"edits": [{"op": "rotate", "pages": [1], "degrees": 45}]}, [data]), "invalid_options")
        self.refused(h.call("pypdf", "pdf.edit", {"edits": [{"op": "rotate", "pages": [9], "degrees": 90}]}, [data]), "invalid_options")
        self.refused(h.call("pypdf", "pdf.edit", {"edits": [{"op": "extract", "pages": []}]}, [data]), "invalid_options")
        self.refused(h.call("pypdf", "pdf.edit", {"edits": [{"op": "remove", "pages": "all"}]}, [data]), "invalid_options")
        self.refused(h.call("pypdf", "pdf.edit", {"edits": [{"op": "reorder", "order": [3]}]}, [data]), "invalid_options")
        self.refused(h.call("pypdf", "pdf.edit", {"edits": [{"op": "reorder", "order": [1, 1]}]}, [data]), "invalid_options")
        self.refused(h.call("pypdf", "pdf.edit", {"edits": [{"op": "crop", "pages": [1]}]}, [data]), "invalid_options")
        self.refused(h.call("pypdf", "pdf.edit", {"edits": [{"op": "crop", "pages": [1], "box": [0, 0, 9999, 9999]}]}, [data]), "invalid_options")
        self.refused(h.call("pypdf", "pdf.edit", {"edits": [{"op": "overlay", "pages": [1]}]}, [data]), "invalid_options")
        self.refused(h.call("pypdf", "pdf.edit", {"edits": [{"op": "overlay", "pages": [1], "text": "x", "position": "sideways"}]}, [data]), "invalid_options")
        self.refused(h.call("pypdf", "pdf.edit", {"edits": [{"op": "overlay", "pages": [1], "text": "x", "font": "Nope"}]}, [data]), "invalid_options")
        self.refused(h.call("pypdf", "pdf.edit", {"edits": [{"op": "attach", "name": "a/b.txt", "data": "x"}]}, [data]), "invalid_options")
        self.refused(h.call("pypdf", "pdf.edit", {"edits": [{"op": "attach", "name": "a.txt"}]}, [data]), "invalid_options")
        self.refused(h.call("pypdf", "pdf.edit", {"edits": [{"op": "bookmarks", "items": [{"title": "x", "page": 9}]}]}, [data]), "invalid_options")
        self.refused(h.call("pypdf", "pdf.edit", {"edits": [{"op": "fill_form", "fields": {"x": "y"}}]}, [data]), "invalid_options")
        self.refused(h.call("pypdf", "pdf.edit", {"edits": [{"op": "decrypt"}]}, [data]), "invalid_options")
        self.refused(h.call("pypdf", "pdf.edit", {"edits": [{"op": "insert_blank", "at": 99}]}, [data]), "invalid_options")
        self.refused(h.call("pypdf", "pdf.edit", {"edits": [{"op": "merge", "document": "missing.pdf"}]}, [data]), "invalid_options")
        self.refused(h.call("pypdf", "pdf.edit", {"edits": [], "bogus": 1}, [data]), "invalid_options")
        self.refused(h.call("pypdf", "pdf.edit", {"edits": [{"op": "overlay", "pages": [1], "text": "x" * 10}, {"op": "remove", "pages": "all"}]}, [data]), "invalid_options")
        self.refused(h.call("pypdf", "pdf.edit", {"edits": [{"op": "attach", "name": "big.bin", "data": "x" * 200}]}, [data], limits={"max_attachment_bytes": 100}), "limit_exceeded")

    def test_merge_and_split(self):
        a = self.pdf(2)
        b = self.pdf(3)
        merged = self.ok(h.call("pypdf", "pdf.merge", {"bookmark": True}, [("a.pdf", a), ("b.pdf", b)]))
        info = self.js(h.call("pypdf", "document.inspect", {}, [merged.body]))
        self.assertEqual(info["page_count"], 5)
        self.assertEqual(info["bookmark_count"], 2)
        self.assertEqual([x["title"] for x in info["bookmarks"]], ["a.pdf", "b.pdf"])
        self.assertEqual([x["page"] for x in info["bookmarks"]], [0, 2])
        with_blank = self.ok(h.call("pypdf", "pdf.merge", {"blank_page": {"size": "A5", "orientation": "landscape"}, "metadata": {"title": "M"}}, [a, b]))
        info = self.js(h.call("pypdf", "document.inspect", {}, [with_blank.body]))
        self.assertEqual(info["page_count"], 6)
        self.assertEqual(info["metadata"].get("title"), "M")
        self.assertEqual((info["pages"][5]["width"], info["pages"][5]["height"]), (595.28, 419.53))
        self.refused(h.call("pypdf", "pdf.merge", {}, []), "invalid_options")
        self.refused(h.call("pypdf", "pdf.merge", {"passwords": ["a"]}, [a, b]), "invalid_options")
        self.refused(h.call("pypdf", "pdf.merge", {}, [a, b"not a pdf"]), "malformed_document")
        self.refused(h.call("pypdf", "pdf.merge", {"bookmark": True, "bogus": 1}, [a, b]), "invalid_options")

        each = self.js(h.call("pypdf", "pdf.split", {"mode": "each"}, [b]))
        self.assertEqual(len(each["files"]), 3)
        self.assertEqual([f["name"] for f in each["files"]], ["part-001.pdf", "part-002.pdf", "part-003.pdf"])
        for f in each["files"]:
            self.assertEqual(f["content_type"], PDF)
            self.assertTrue(base64.b64decode(f["data"]).startswith(b"%PDF-"))
            self.assertEqual(self.js(h.call("pypdf", "document.inspect", {}, [base64.b64decode(f["data"])]))["page_count"], 1)
        ranges = self.js(h.call("pypdf", "pdf.split", {"mode": "ranges", "ranges": ["1-2", "3"], "names": ["one.pdf", "two.pdf"]}, [b]))
        self.assertEqual([f["name"] for f in ranges["files"]], ["one.pdf", "two.pdf"])
        self.assertEqual(self.js(h.call("pypdf", "document.inspect", {}, [base64.b64decode(ranges["files"][0]["data"])]))["page_count"], 2)
        chunks = self.js(h.call("pypdf", "pdf.split", {"mode": "chunks", "size": 2}, [b]))
        self.assertEqual(len(chunks["files"]), 2)
        self.assertEqual(chunks["files"][1]["name"], "part-002.pdf")
        self.refused(h.call("pypdf", "pdf.split", {"mode": "ranges", "ranges": ["9-10"]}, [b]), "invalid_options")
        self.refused(h.call("pypdf", "pdf.split", {"mode": "ranges"}, [b]), "invalid_options")
        self.refused(h.call("pypdf", "pdf.split", {"mode": "each", "names": ["only.pdf"]}, [b]), "invalid_options")
        self.refused(h.call("pypdf", "pdf.split", {"mode": "each", "names": ["a/b.pdf", "c.pdf", "d.pdf"]}, [b]), "invalid_options")
        self.refused(h.call("pypdf", "pdf.split", {"mode": "nope"}, [b]), "invalid_options")
        r = self.refused(h.call("pypdf", "pdf.split", {"mode": "each"}, [b], limits={"max_outputs": 2}), "limit_exceeded")
        self.assertIn("2", r["message"])

    def test_encrypt_decrypt_and_password(self):
        data = self.pdf(1)
        enc = self.ok(h.call("pypdf", "pdf.edit", {"edits": [{"op": "encrypt", "user_password": "pw", "owner_password": "own", "algorithm": "rc4-128", "permissions": {"copy": False, "modify": False}}]}, [data])).body
        # Without the password: refused as encrypted_document.
        self.refused(h.call("pypdf", "document.inspect", {}, [enc]), "encrypted_document")
        self.refused(h.call("pypdf", "forms.list", {}, [enc]), "encrypted_document")
        self.refused(h.call("pypdf", "pdf.merge", {}, [enc, data]), "encrypted_document")
        self.refused(h.call("pypdf", "document.inspect", {"password": "wrong"}, [enc]), "invalid_options")
        info = self.js(h.call("pypdf", "document.inspect", {"password": "pw"}, [enc]))
        self.assertTrue(info["encrypted"])
        self.assertEqual(info["page_count"], 1)
        merged = self.ok(h.call("pypdf", "pdf.merge", {"passwords": ["pw", ""]}, [enc, data]))
        self.assertEqual(self.js(h.call("pypdf", "document.inspect", {}, [merged.body]))["page_count"], 2)
        # Decrypt strips encryption; the result opens without a password.
        r = self.ok(h.call("pypdf", "pdf.edit", {"password": "pw", "edits": [{"op": "decrypt"}]}, [enc]))
        self.assertFalse(self.js(h.call("pypdf", "document.inspect", {}, [r.body]))["encrypted"])
        # Editing an encrypted document with the password re-encrypts nothing unless asked.
        r = self.ok(h.call("pypdf", "pdf.edit", {"password": "pw", "edits": [{"op": "rotate", "pages": [1], "degrees": 90}]}, [enc]))
        self.assertFalse(self.js(h.call("pypdf", "document.inspect", {}, [r.body]))["encrypted"])
        r = self.ok(h.call("pypdf", "pdf.edit", {"password": "pw", "edits": [{"op": "rotate", "pages": [1], "degrees": 90}, {"op": "encrypt", "user_password": "again", "algorithm": "rc4-128"}]}, [enc]))
        self.refused(h.call("pypdf", "document.inspect", {}, [r.body]), "encrypted_document")
        self.assertTrue(self.js(h.call("pypdf", "document.inspect", {"password": "again"}, [r.body]))["encrypted"])
        self.refused(h.call("pypdf", "pdf.edit", {"edits": [{"op": "encrypt"}]}, [data]), "invalid_options")
        self.refused(h.call("pypdf", "pdf.edit", {"edits": [{"op": "encrypt", "user_password": "x", "algorithm": "des"}]}, [data]), "invalid_options")
        e = self.refused(h.call("pypdf", "pdf.edit", {"edits": [{"op": "encrypt", "user_password": "x", "algorithm": "aes-256"}]}, [data]), "invalid_options")
        self.assertIn("rc4-128", e["message"])
        self.ok(h.call("pypdf", "pdf.edit", {"edits": [{"op": "encrypt", "user_password": "x", "algorithm": "rc4-40"}]}, [data]))

    def test_form_fields_are_listed_and_filled(self):
        # Build a minimal AcroForm over a generated page with pypdf's generic objects: a text field
        # "name" and a checkbox "agree".
        from pypdf import PdfReader, PdfWriter
        from pypdf.generic import (ArrayObject, BooleanObject, DictionaryObject, NameObject, NumberObject,
                                    TextStringObject)

        writer = PdfWriter(clone_from=PdfReader(io.BytesIO(self.pdf(1))))
        page = writer.pages[0]
        fields = ArrayObject()
        for name, kind, value in (("name", "Tx", ""), ("agree", "Btn", "")):
            field = DictionaryObject({
                NameObject("/FT"): NameObject("/" + kind),
                NameObject("/T"): TextStringObject(name),
                NameObject("/V"): NameObject("/Off") if kind == "Btn" else TextStringObject(value),
                NameObject("/Type"): NameObject("/Annot"),
                NameObject("/Subtype"): NameObject("/Widget"),
                NameObject("/Rect"): ArrayObject([NumberObject(10), NumberObject(10), NumberObject(110), NumberObject(30)]),
                NameObject("/F"): NumberObject(4),
            })
            ref = writer._add_object(field)
            fields.append(ref)
            page[NameObject("/Annots")] = page.get("/Annots", ArrayObject()) + [ref]
        if "/Annots" not in page:
            page[NameObject("/Annots")] = ArrayObject()
        acro = DictionaryObject({NameObject("/Fields"): fields, NameObject("/NeedAppearances"): BooleanObject(True)})
        writer._root_object[NameObject("/AcroForm")] = writer._add_object(acro)
        buf = io.BytesIO()
        writer.write(buf)
        form = buf.getvalue()

        fields_out = self.js(h.call("pypdf", "forms.list", {}, [form]))
        self.assertEqual(fields_out["count"], 2)
        by = {f["name"]: f for f in fields_out["fields"]}
        self.assertEqual(by["name"]["type"], "text")
        self.assertEqual(by["agree"]["type"], "button")
        r = self.ok(h.call("pypdf", "pdf.edit", {"edits": [{"op": "fill_form", "fields": {"name": "Ada", "agree": True}}]}, [form]))
        filled = self.js(h.call("pypdf", "forms.list", {}, [r.body]))
        by = {f["name"]: f for f in filled["fields"]}
        self.assertEqual(by["name"]["value"], "Ada")
        self.assertEqual(by["agree"]["value"], "/Yes")
        self.refused(h.call("pypdf", "pdf.edit", {"edits": [{"op": "fill_form", "fields": {"nope": "x"}}]}, [form]), "invalid_options")
        self.refused(h.call("pypdf", "pdf.edit", {"edits": [{"op": "fill_form", "fields": {"name": [1]}}]}, [form]), "invalid_options")

    def test_merge_edit_grafts_pages(self):
        a = self.pdf(1)
        b = self.pdf(2)
        r = self.ok(h.call("pypdf", "pdf.edit", {"document": "a.pdf", "edits": [{"op": "merge", "document": "b.pdf", "at": 2}]}, [("a.pdf", a), ("b.pdf", b)], named=True))
        self.assertEqual(self.js(h.call("pypdf", "document.inspect", {}, [r.body]))["page_count"], 3)


if __name__ == "__main__":
    unittest.main(verbosity=2)
