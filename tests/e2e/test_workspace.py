"""Extension workspace access (D99) through the real gateway, launcher, socket broker and pinned
PocketBase, under the ordinary Docker restrictions and `--network none`: an app keeps files in its
own persistent workspace and invokes the bundled extensions by naming them, instead of uploading
their contents. Every document is a synthetic fixture (tests/fixtures)."""
import hashlib
import json
import os
import time
import unittest
from pathlib import Path
from urllib.parse import quote

from harness import *
import test_extensions
from test_extensions import dark_pixels, deploy, grant, host_of, jcall, leftovers, pdf, png_info, promote, settled, stage
from test_mail import eml
from test_office_oxide import doc as office

ALL = {"pdfium": "required", "office-oxide": "required", "mail-parser": "required", "msg-parser": "required", "rxing": "required",
       "openpyxl": "required", "python-docx": "required", "python-pptx": "required", "pypdf": "required", "reportlab": "required"}


def put(gw, app, path, data):
    """The app writes a workspace file through its own hook; a large file is placed directly
    (as the app's identity), since the hook takes it as hex text."""
    if len(data) > 128 * 1024:
        target = gw.data / "apps" / app / "pb_data" / "workspace" / path
        target.parent.mkdir(parents=True, exist_ok=True)
        for p in [target.parent, *[q for q in target.parents if gw.data / "apps" / app / "pb_data" / "workspace" in q.parents]]:
            os.chown(p, APP_ID_MIN, APP_ID_MIN)
        target.write_bytes(data)
        os.chown(target, APP_ID_MIN, APP_ID_MIN)
        return
    s, _, b = http(gw.port, "PUT", f"/api/test/workspace/file?path={quote(path)}", host_of(app), data.hex().encode(),
                   headers={"Content-Type": "text/plain"}, timeout=60)
    assert s == 200, (s, b)


def get(gw, app, path):
    s, _, b = http(gw.port, "GET", f"/api/test/workspace/file?path={quote(path)}", host_of(app), raw=True, timeout=60)
    assert s == 200, (s, b[:200])
    return b


def listing(gw, app):
    s, _, b = http(gw.port, "GET", "/api/test/workspace/list", host_of(app))
    assert s == 200, (s, b)
    return b["files"]


def invoke(gw, app, ext, op, body, timeout=120):
    """A workspace invocation made by the app's own PocketBase route. Returns (status, JSON)."""
    s, _, b = http(gw.port, "POST", f"/api/test/workspace/invoke/{ext}/{op}", host_of(app), body, timeout=timeout)
    return s, b


def error(b):
    return b["error"]["code"] if isinstance(b, dict) and "error" in b else None


class Workspace(unittest.TestCase):
    """The production extensions over workspace files (one shared gateway)."""

    @classmethod
    def setUpClass(cls):
        cls.wd = Workdir()
        d = cls.wd.__enter__()
        cls.gw = Gateway(d / "data").start()
        deploy(cls.gw, "wspace", extensions=ALL)
        deploy(cls.gw, "wother", extensions=ALL)
        cls.root = cls.gw.data / "apps" / "wspace" / "pb_data" / "workspace"

    @classmethod
    def tearDownClass(cls):
        cls.gw.stop()
        cls.wd.__exit__(None, None, None)

    def ok(self, ext, op, body, app="wspace"):
        s, b = invoke(self.gw, app, ext, op, body)
        self.assertEqual(s, 200, b)
        return b

    def refused(self, status, code_, ext, op, body, app="wspace"):
        s, b = invoke(self.gw, app, ext, op, body)
        self.assertEqual((s, error(b)), (status, code_), b)
        return b

    def test_the_workspace_is_the_apps_own_and_discoverable(self):
        s, _, env = http(self.gw.port, "GET", "/api/test/workspace/env", host_of("wspace"))
        self.assertEqual(env["dir"], f"{env['data']}/workspace")
        self.assertTrue(env["data"].endswith("/apps/wspace/pb_data"), env)
        st = self.root.stat()
        self.assertEqual((st.st_uid, st.st_gid, st.st_mode & 0o777), (APP_ID_MIN, APP_ID_MIN, 0o700), "its identity, private")
        other = self.gw.data / "apps" / "wother" / "pb_data" / "workspace"
        self.assertNotEqual(other.stat().st_uid, st.st_uid)
        s, _, cat = http(self.gw.port, "GET", "/api/test/extensions", host_of("wspace"))
        self.assertEqual(cat["workspace"]["directory_env"], "PLATFORM_APP_WORKSPACE_DIR")
        self.assertIn("read_write", cat["workspace"]["access"])
        for ext in cat["extensions"]:
            for op in ext["operations"]:
                self.assertEqual(op["invocation"], ["inline", "workspace"], (ext["id"], op["name"]))
                if op["workspace"]["inputs"] == ["none"]:
                    # D101: reportlab's capabilities takes no document and answers in the response.
                    self.assertEqual(op["workspace"]["process"], "each", (ext["id"], op["name"]))
                    self.assertEqual(op["workspace"]["access"], ["read"], (ext["id"], op["name"]))
                    self.assertEqual(op["workspace"]["outputs"], ["api"], (ext["id"], op["name"]))
                elif op["workspace"]["process"] == "together":
                    # D101: a document-writing operation takes its inputs together and may also
                    # change the selected files in place.
                    self.assertEqual(op["workspace"]["access"], ["read_output", "read_write"], (ext["id"], op["name"]))
                    self.assertEqual(op["workspace"]["outputs"], ["file", "directory"], (ext["id"], op["name"]))
                    self.assertIn(op["workspace"]["inputs"], (["file", "files", "directory"], ["none", "file", "files", "directory"]),
                                  (ext["id"], op["name"]))
                else:
                    self.assertEqual(op["workspace"]["inputs"], ["file", "files", "directory"], (ext["id"], op["name"]))
                    self.assertEqual(op["workspace"]["process"], "each", (ext["id"], op["name"]))
                    self.assertEqual(op["workspace"]["access"], ["read", "read_output"] if op["output"] == "application/json" else ["read_output"], (ext["id"], op["name"]))
        # The host's own view (the dashboard) carries the same capabilities.
        s, _, host = self.gw.api("GET", "/api/v1/extensions")
        pdfium = next(e for e in host["extensions"] if e["id"] == "pdfium")
        self.assertEqual(pdfium["operations"][0]["invocation"], ["inline", "workspace"])

    def test_extract_text_and_render_a_pdf_page_without_sending_the_file(self):
        put(self.gw, "wspace", "docs/invoice.pdf", pdf("invoice.pdf"))
        r = self.ok("pdfium", "text.extract", {"inputs": ["docs/invoice.pdf"], "options": {"pages": 1}})
        self.assertEqual(r["access"], "read")
        self.assertEqual(r["summary"], {"inputs": 1, "succeeded": 1, "failed": 0, "outputs": 0})
        self.assertIn("Invoice INV-2026-0042", r["results"][0]["result"]["pages"][0]["text"])
        self.assertEqual(r["results"][0]["input"], "docs/invoice.pdf")
        # The same result as the inline call (existing consumers are unchanged).
        s, _, inline = jcall(self.gw, "wspace", "text.extract", pdf("invoice.pdf"), {"pages": 1})
        self.assertEqual((s, inline), (200, r["results"][0]["result"]))
        # A page rendered to a workspace image.
        r = self.ok("pdfium", "render.page", {"inputs": ["docs/invoice.pdf"], "output": {"path": "img/invoice-1.png"},
                                              "options": {"page": 1, "scale": 1}})
        out = r["outputs"][0]
        self.assertEqual((out["path"], out["content_type"], out["created"]), ("img/invoice-1.png", "image/png", True))
        png = get(self.gw, "wspace", "img/invoice-1.png")
        self.assertEqual((out["size"], out["sha256"]), (len(png), hashlib.sha256(png).hexdigest()))
        self.assertEqual(png_info(png)[:2], (612, 792))
        self.assertGreater(dark_pixels(png), 500)
        self.assertEqual(get(self.gw, "wspace", "docs/invoice.pdf"), pdf("invoice.pdf"), "inputs are read-only")
        # A binary result cannot come back through the API.
        self.refused(422, "workspace_unsupported", "pdfium", "render.page", {"inputs": ["docs/invoice.pdf"], "options": {"page": 1}})
        # Worker refusals still carry their codes and name the input.
        put(self.gw, "wspace", "docs/broken.pdf", pdf("malformed.pdf"))
        b = self.refused(422, "malformed_document", "pdfium", "document.info", {"inputs": ["docs/broken.pdf"]})
        self.assertEqual(b["error"]["details"], {"input": "docs/broken.pdf"})
        self.assertTrue(b["error"]["message"].startswith("docs/broken.pdf: "), b)
        settled(self.gw)

    def test_read_an_office_document_from_the_workspace(self):
        put(self.gw, "wspace", "office/report.docx", office("report.docx"))
        put(self.gw, "wspace", "office/book.xlsx", office("book.xlsx"))
        r = self.ok("office-oxide", "text.extract", {"inputs": ["office/report.docx"]})
        self.assertIn("Synthetic Report", r["results"][0]["result"]["text"])
        r = self.ok("office-oxide", "sheets.list", {"inputs": ["office/book.xlsx"]})
        self.assertEqual([s["name"] for s in r["results"][0]["result"]["sheets"]], ["Sales", "Notes"])
        r = self.ok("office-oxide", "images.extract", {"inputs": ["office/report.docx"], "options": {"index": 0},
                                                       "output": {"path": "office/report-image.png"}})
        self.assertEqual(r["outputs"][0]["content_type"], "image/png")
        self.assertTrue(get(self.gw, "wspace", "office/report-image.png").startswith(b"\x89PNG"))

    def test_extract_email_attachments_into_a_workspace_directory(self):
        put(self.gw, "wspace", "mail/attachments.eml", eml("attachments.eml"))
        listed = self.ok("mail-parser", "attachments.list", {"inputs": ["mail/attachments.eml"]})["results"][0]["result"]["attachments"]
        self.assertEqual([a["filename"] for a in listed], ["report.pdf", "data.csv", "notes.txt"])
        for a in listed:
            r = self.ok("mail-parser", "attachments.extract", {"inputs": ["mail/attachments.eml"], "options": {"id": a["id"]},
                                                               "output": {"path": f"mail/attachments/{a['filename']}"}})
            self.assertEqual(r["outputs"][0]["size"], a["size"])
        self.assertEqual(hashlib.sha256(get(self.gw, "wspace", "mail/attachments/report.pdf")).hexdigest(),
                         "bc3c2196f7760c4db3f894e19ebb91287ecd7c518ec24f87bb7a0428735a89dd")
        self.assertEqual(get(self.gw, "wspace", "mail/attachments/notes.txt"), b"Synthetic attachment: hello from the mail fixture.\n")
        self.assertEqual(get(self.gw, "wspace", "mail/attachments.eml"), eml("attachments.eml"))

    def test_several_inputs_and_a_directory_with_per_file_outputs(self):
        for name in ("invoice.pdf", "form.pdf", "scan.pdf"):
            put(self.gw, "wspace", f"batch/in/{name}", pdf(name))
        put(self.gw, "wspace", "batch/in/nested/signed.pdf", pdf("signed.pdf"))
        put(self.gw, "wspace", "batch/in/readme.txt", b"not a pdf")
        # Several named files, results in the response.
        r = self.ok("pdfium", "document.info", {"inputs": ["batch/in/invoice.pdf", "batch/in/form.pdf"]})
        self.assertEqual([x["input"] for x in r["results"]], ["batch/in/invoice.pdf", "batch/in/form.pdf"])
        self.assertEqual(r["results"][0]["result"]["page_count"], 2)
        # A directory, filtered by suffix, one JSON file per input, structure preserved.
        r = self.ok("pdfium", "document.info", {"inputs": ["batch/in"], "suffixes": [".pdf"], "output": {"directory": "batch/out"}})
        self.assertEqual(r["summary"], {"inputs": 4, "succeeded": 4, "failed": 0, "outputs": 4})
        self.assertEqual(sorted(p for p in listing(self.gw, "wspace") if p.startswith("batch/out/")),
                         ["batch/out/form.pdf.json", "batch/out/invoice.pdf.json", "batch/out/nested/signed.pdf.json", "batch/out/scan.pdf.json"])
        saved = json.loads(get(self.gw, "wspace", "batch/out/invoice.pdf.json"))
        self.assertEqual(saved["page_count"], 2)
        # Without a filter the text file is a per-file failure: the batch fails and publishes nothing.
        b = self.refused(422, "malformed_document", "pdfium", "document.info", {"inputs": ["batch/in"], "output": {"directory": "batch/out2"}})
        self.assertIn("batch/in/readme.txt", b["error"]["message"])
        self.assertFalse(any(p.startswith("batch/out2") for p in listing(self.gw, "wspace")))
        # ... unless asked to continue: the good ones are published, the bad one is reported.
        r = self.ok("pdfium", "document.info", {"inputs": ["batch/in"], "output": {"directory": "batch/out3"}, "on_error": "continue"})
        self.assertEqual((r["summary"]["succeeded"], r["summary"]["failed"]), (4, 1))
        bad = [x for x in r["results"] if x["status"] == "error"]
        self.assertEqual((bad[0]["input"], bad[0]["error"]["code"]), ("batch/in/readme.txt", "malformed_document"))
        self.assertFalse(any(p.endswith("readme.txt.json") for p in listing(self.gw, "wspace")))
        # Existing outputs are never overwritten without saying so.
        self.refused(409, "workspace_exists", "pdfium", "document.info", {"inputs": ["batch/in"], "suffixes": [".pdf"], "output": {"directory": "batch/out"}})
        r = self.ok("pdfium", "document.info", {"inputs": ["batch/in"], "suffixes": [".pdf"], "output": {"directory": "batch/out", "overwrite": True}})
        self.assertFalse(any(o["created"] for o in r["outputs"]))
        # A single output file cannot take several results.
        self.refused(422, "workspace_output_invalid", "pdfium", "document.info", {"inputs": ["batch/in"], "suffixes": [".pdf"], "output": {"path": "batch/x.json"}})
        # Inputs stay as they were.
        self.assertEqual(get(self.gw, "wspace", "batch/in/invoice.pdf"), pdf("invoice.pdf"))
        self.assertEqual(get(self.gw, "wspace", "batch/in/readme.txt"), b"not a pdf")
        settled(self.gw)
        self.assertEqual(os.listdir(self.gw.data / "apps" / "wspace" / "workspace-staging"), [], "no staged output is left behind")

    def test_the_gateway_never_leaves_the_apps_workspace(self):
        put(self.gw, "wspace", "docs/invoice.pdf", pdf("invoice.pdf"))
        put(self.gw, "wother", "secret/invoice.pdf", pdf("invoice.pdf"))
        for path in ("../other/pb_data/workspace/secret/invoice.pdf", "../../other/pb_data/data.db", "/etc/passwd",
                     "docs/../../x", "docs//invoice.pdf", "docs/./invoice.pdf", "docs\\invoice.pdf", "docs/\u0000x"):
            self.refused(400, "workspace_path_invalid", "pdfium", "document.info", {"inputs": [path]})
        self.refused(400, "workspace_path_invalid", "pdfium", "render.page",
                     {"inputs": ["docs/invoice.pdf"], "options": {"page": 1}, "output": {"path": "../escape.png"}})
        self.refused(404, "workspace_not_found", "pdfium", "document.info", {"inputs": ["secret/invoice.pdf"]})
        self.refused(404, "workspace_not_found", "pdfium", "document.info", {"inputs": ["docs/missing.pdf"]})
        # A file is not a directory component.
        self.refused(422, "workspace_unsupported_entry", "pdfium", "document.info", {"inputs": ["docs/invoice.pdf/x"]})
        # Links, FIFOs and hard links planted in the workspace (by a compromised or buggy app) are refused.
        apps = self.gw.data / "apps"
        data = apps / "wspace" / "pb_data"
        os.symlink(data / "data.db", self.root / "docs" / "link.pdf")
        os.symlink(data, self.root / "docs" / "updir")
        os.mkfifo(self.root / "docs" / "pipe.pdf")
        os.link(self.root / "docs" / "invoice.pdf", self.root / "docs" / "hard.pdf")
        for path in ("docs/link.pdf", "docs/updir/data.db", "docs/pipe.pdf", "docs/hard.pdf", "docs/invoice.pdf", "docs"):
            self.refused(422, "workspace_unsupported_entry", "pdfium", "document.info", {"inputs": [path]})
        for entry in ("link.pdf", "updir", "pipe.pdf", "hard.pdf"):
            (self.root / "docs" / entry).unlink()
        os.symlink(apps / "wother", self.root / "exit")
        self.refused(422, "workspace_unsupported_entry", "pdfium", "text.extract",
                     {"inputs": ["docs/invoice.pdf"], "output": {"directory": "exit/dir"}})
        self.assertEqual(os.listdir(apps / "wother" / "pb_data" / "workspace"), ["secret"])
        (self.root / "exit").unlink()
        # A file owned by another identity is not the app's: refused.
        foreign = self.root / "docs" / "foreign.pdf"
        foreign.write_bytes(pdf("invoice.pdf"))
        os.chown(foreign, APP_ID_MIN + 7, APP_ID_MIN + 7)
        self.refused(422, "workspace_unsupported_entry", "pdfium", "document.info", {"inputs": ["docs/foreign.pdf"]})
        foreign.unlink()
        self.ok("pdfium", "document.info", {"inputs": ["docs/invoice.pdf"]})

    def test_access_is_what_the_operation_declares_and_the_extension_grant_decides(self):
        put(self.gw, "wspace", "docs/invoice.pdf", pdf("invoice.pdf"))
        # Production extensions only read: no in-place modification, and nothing is the default.
        self.refused(422, "workspace_unsupported", "pdfium", "document.info", {"access": "read_write", "inputs": ["docs/invoice.pdf"]})
        self.refused(400, "malformed_input", "pdfium", "document.info", {"inputs": ["docs/invoice.pdf"], "output": {"path": "x"}, "access": "read"})
        self.refused(400, "malformed_input", "pdfium", "document.info", {"inputs": []})
        self.refused(400, "malformed_input", "pdfium", "document.info", {"inputs": ["docs/invoice.pdf"], "surprise": 1})
        self.refused(404, "unsupported_operation", "pdfium", "no.such.op", {"inputs": ["docs/invoice.pdf"]})
        self.refused(404, "unknown_extension", "nope", "document.info", {"inputs": ["docs/invoice.pdf"]})
        # An app the host has not granted an extension cannot use its workspace with it.
        self.gw.create_app("nogrant", hostname=host_of("nogrant"))
        stage(self.gw, "nogrant", "1", {"pdfium": "optional"})
        self.assertEqual(promote(self.gw, "nogrant", "1")[0], 200)
        put(self.gw, "nogrant", "x.pdf", pdf("invoice.pdf"))
        self.refused(403, "extension_not_granted", "pdfium", "document.info", {"inputs": ["x.pdf"]}, app="nogrant")
        grant(self.gw, "nogrant")
        self.ok("pdfium", "document.info", {"inputs": ["x.pdf"]}, app="nogrant")
        grant(self.gw, "nogrant", on=False)
        self.refused(403, "extension_not_granted", "pdfium", "document.info", {"inputs": ["x.pdf"]}, app="nogrant")
        # Host disablement applies to workspace calls as to inline ones.
        self.assertEqual(self.gw.api("PATCH", "/api/v1/extensions/pdfium", {"enabled": False, "confirm": True})[0], 200)
        try:
            self.refused(403, "extension_disabled", "pdfium", "document.info", {"inputs": ["docs/invoice.pdf"]})
        finally:
            self.gw.api("PATCH", "/api/v1/extensions/pdfium", {"enabled": True})
        self.ok("pdfium", "document.info", {"inputs": ["docs/invoice.pdf"]})

    def test_resource_limits_still_apply(self):
        put(self.gw, "wspace", "big/huge.pdf", b"%PDF-1.7\n" + b"0" * (33 * 1024 * 1024))
        self.refused(422, "workspace_limit_exceeded", "pdfium", "document.info", {"inputs": ["big/huge.pdf"]})
        # Past the per-call input limit nothing was even read into a worker: the call is cheap.
        for i in range(130):
            put(self.gw, "wspace", f"many/f{i:03}.pdf", b"x")
        self.refused(422, "workspace_limit_exceeded", "pdfium", "document.info", {"inputs": ["many"]})
        self.refused(422, "workspace_limit_exceeded", "pdfium", "document.info", {"inputs": [f"many/f{i:03}.pdf" for i in range(65)]})
        # A deep tree is refused rather than walked.
        put(self.gw, "wspace", "deep/" + "/".join(["d"] * 33) + "/x.pdf", b"x")
        self.refused(422, "workspace_limit_exceeded", "pdfium", "document.info", {"inputs": ["deep"]})
        # The inline limit on one document is the same for a workspace file (and a result too big for the
        # response is directed to a workspace output).
        put(self.gw, "wspace", "many-pages.pdf", pdf("many-pages.pdf"))
        self.refused(422, "limit_exceeded", "pdfium", "text.extract", {"inputs": ["many-pages.pdf"]})
        r = self.ok("pdfium", "text.extract", {"inputs": ["many-pages.pdf"], "options": {"pages": "1-100"}, "output": {"path": "text/many.json"}})
        self.assertGreater(r["outputs"][0]["size"], 1000)
        settled(self.gw)

    def test_concurrent_calls_over_one_scope_and_no_leftovers(self):
        put(self.gw, "wspace", "c/slow.pdf", pdf("slow.pdf"))
        put(self.gw, "wspace", "c/invoice.pdf", pdf("invoice.pdf"))
        from concurrent.futures import ThreadPoolExecutor
        with ThreadPoolExecutor(2) as ex:
            slow = ex.submit(invoke, self.gw, "wspace", "pdfium", "render.page",
                             {"inputs": ["c/slow.pdf"], "options": {"page": 1, "scale": 1}, "output": {"directory": "c/out"}})
            time.sleep(1.0)
            # Reading the same file is fine; writing into the directory being read is not.
            self.assertEqual(invoke(self.gw, "wspace", "pdfium", "document.info", {"inputs": ["c/invoice.pdf"]})[0], 200)
            s, b = invoke(self.gw, "wspace", "pdfium", "document.info", {"inputs": ["c/slow.pdf"], "output": {"path": "c/out/info.json"}})
            self.assertEqual((s, error(b)), (409, "workspace_conflict"), b)
            s, b = slow.result()
        self.assertIn(s, (200, 502, 504), b)
        settled(self.gw)
        self.assertEqual(leftovers(self.gw), [])

    def test_the_extension_worker_has_no_reach_into_any_workspace(self):
        """The worker identity cannot open or list an app's workspace; only the gateway touches it."""
        target = self.root / "probe-target.txt"
        target.write_text("synthetic")
        os.chown(target, APP_ID_MIN, APP_ID_MIN)
        os.chmod(target, 0o600)
        r, p = test_extensions.Isolation(methodName="run_probe").run_probe([f"open {target}", f"list {self.root}", f"write {self.root}/planted"])
        lines = p.stdout.splitlines()
        self.assertTrue(all("denied" in l for l in lines if l.startswith(("open=", "list="))), p.stdout)
        self.assertNotEqual(r["write"], "ok")
        self.assertFalse((self.root / "planted").exists())
        target.unlink()

    def test_inline_invocation_is_unchanged_beside_workspace_invocation(self):
        s, h, b = jcall(self.gw, "wspace", "document.info", pdf("invoice.pdf"))
        self.assertEqual((s, b["page_count"]), (200, 2))
        s, _, b = jcall(self.gw, "wspace", "document.info", None)
        self.assertEqual((s, error(b)), (400, "malformed_input"))
        settled(self.gw)

    def test_calls_are_logged_without_paths_or_contents(self):
        put(self.gw, "wspace", "secret-name/secret-invoice.pdf", pdf("invoice.pdf"))
        self.ok("pdfium", "document.info", {"inputs": ["secret-name/secret-invoice.pdf"]})
        logs = self.gw.log_tail(10**6) + json.dumps(self.gw.api("GET", "/api/v1/apps/wspace/logs?limit=500")[2])
        self.assertIn("workspace", logs)
        for marker in ("secret-name", "secret-invoice", "INV-2026-0042"):
            self.assertNotIn(marker, logs)


class Persistence(unittest.TestCase):
    """The workspace persists across restarts, release changes, backups, restores and is removed
    with the app."""

    def test_workspace_survives_restart_promotion_rollback_backup_and_restore_and_goes_with_the_app(self):
        with Workdir() as d:
            gw = Gateway(d / "data").start()
            try:
                deploy(gw, "keep", extensions={"pdfium": "required"})
                put(gw, "keep", "docs/invoice.pdf", pdf("invoice.pdf"))
                put(gw, "keep", "notes/readme.txt", b"hello")
                workspace = gw.data / "apps" / "keep" / "pb_data" / "workspace"

                def check(why):
                    self.assertEqual(get(gw, "keep", "docs/invoice.pdf"), pdf("invoice.pdf"), why)
                    self.assertEqual(get(gw, "keep", "notes/readme.txt"), b"hello", why)
                    s, b = invoke(gw, "keep", "pdfium", "document.info", {"inputs": ["docs/invoice.pdf"]})
                    self.assertEqual((s, b["results"][0]["result"]["page_count"]), (200, 2), (why, b))

                check("before anything")
                # Restart, stop and start.
                self.assertEqual(gw.api("POST", "/api/v1/apps/keep/restart", {})[0], 200)
                check("after restart")
                self.assertEqual(gw.api("POST", "/api/v1/apps/keep/stop", {})[0], 200)
                self.assertEqual(gw.api("POST", "/api/v1/apps/keep/start", {})[0], 200)
                check("after stop and start")
                # Promote a second release, then roll back to the first.
                stage(gw, "keep", "2", {"pdfium": "required"})
                s, _, b = promote(gw, "keep", "2", {"pdfium": True})
                self.assertEqual(s, 200, b)
                check("after promotion")
                self.assertEqual(promote(gw, "keep", "1")[0], 200)
                check("after rollback")
                # The gateway restarts (what a host reboot does).
                gw.stop()
                gw.start()
                check("after the gateway restarted")

                # Backup and export carry the workspace.
                s, _, made = gw.api("POST", "/api/v1/apps/keep/backups", {})
                self.assertEqual(s, 201, made)
                s, _, blob = http(gw.port, "GET", f"/api/v1/apps/keep/backups/{made['id']}/download", MGMT_HOST, None, BOOTSTRAP, timeout=60, raw=True)
                self.assertEqual(s, 200)
                import io
                import zipfile
                with zipfile.ZipFile(io.BytesIO(blob)) as z:
                    names = z.namelist()
                    self.assertIn("pb_data/workspace/docs/invoice.pdf", names)
                    self.assertEqual(z.read("pb_data/workspace/notes/readme.txt"), b"hello")
                    self.assertFalse([n for n in names if "workspace-staging" in n])
                # Changes after the backup are rolled back by a restore, workspace included.
                put(gw, "keep", "notes/readme.txt", b"changed")
                put(gw, "keep", "notes/new.txt", b"new")
                s, _, result = gw.api("POST", "/api/v1/apps/keep/restores", {"id": made["id"], "confirm": True})
                self.assertEqual((s, result["outcome"]), (200, "restored"), result)
                check("after restore")
                self.assertNotIn("notes/new.txt", listing(gw, "keep"))
                st = (workspace / "docs" / "invoice.pdf").stat()
                self.assertEqual((st.st_uid, st.st_gid), (APP_ID_MIN, APP_ID_MIN), "restored files belong to the app again")
                # Re-import the exported archive as the same app's backup and restore it again.
                from test_backups import archive_body
                body, ctype = archive_body(blob, "keep-backup.zip")
                s, _, row = http(gw.port, "POST", "/api/v1/apps/keep/backups/import", MGMT_HOST, body, BOOTSTRAP, {"Content-Type": ctype}, timeout=60)
                self.assertEqual(s, 201, row)
                put(gw, "keep", "notes/readme.txt", b"changed again")
                self.assertEqual(gw.api("POST", "/api/v1/apps/keep/restores", {"id": row["id"], "confirm": True})[0], 200)
                check("after restoring an imported archive")

                # A workspace left over by an older archive without one is recreated, empty.
                self.assertEqual(gw.api("POST", "/api/v1/apps/keep/stop", {})[0], 200)
                import shutil
                shutil.rmtree(workspace)
                self.assertEqual(gw.api("POST", "/api/v1/apps/keep/start", {})[0], 200)
                self.assertEqual(listing(gw, "keep"), [])
                shutil.rmtree(workspace)
                gw.stop()
                gw.start()
                self.assertTrue(workspace.is_dir())
                self.assertEqual(workspace.stat().st_uid, APP_ID_MIN)

                # Deleting the app deletes its workspace with the rest of its data.
                put(gw, "keep", "docs/invoice.pdf", pdf("invoice.pdf"))
                s, _, b = gw.api("DELETE", "/api/v1/apps/keep?confirm=keep")
                self.assertEqual(s, 200, b)
                self.assertFalse((gw.data / "apps" / "keep").exists())
            finally:
                gw.stop()


class Landlockless(unittest.TestCase):
    """The same behaviour without Landlock: the boundary is identity and modes (D49)."""

    def test_workspace_calls_do_not_depend_on_landlock(self):
        if LANDLOCK != "off" and os.environ.get("E2E_NO_LANDLOCK") != "1":
            self.skipTest("covered by the whole module on a Landlock host; run with E2E_NO_LANDLOCK=1 for the other mode")
        with Workdir() as d:
            gw = Gateway(d / "data").start()
            try:
                deploy(gw, "nolock", extensions={"pdfium": "required"})
                put(gw, "nolock", "a.pdf", pdf("invoice.pdf"))
                s, b = invoke(gw, "nolock", "pdfium", "render.page", {"inputs": ["a.pdf"], "options": {"page": 1, "scale": 1}, "output": {"path": "a.png"}})
                self.assertEqual(s, 200, b)
                self.assertEqual(png_info(get(gw, "nolock", "a.png"))[:2], (612, 792))
            finally:
                gw.stop()


if __name__ == "__main__":
    unittest.main()
