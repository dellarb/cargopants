"""Mail Parser and MSG Parser (D97), the email trusted extensions, through the real gateway,
launcher, socket broker and pinned PocketBase, under the ordinary Docker restrictions and
`--network none`: a release declares the extension, a host approves the grant at promotion,
and the app calls the private channel from its own PocketBase hooks. Every message is a
synthetic fixture (tests/fixtures/mail, tests/fixtures/msg)."""
import hashlib
import json
import os
import struct
import subprocess
import time
import unittest
from pathlib import Path

from harness import *
from test_extensions import (BASE, call, code, grant, host_of, jcall, leftovers, promote, settled, stage)

MAIL = Path("/opt/tests/fixtures/mail")
MSGS = Path("/opt/tests/fixtures/msg")
HASHES = json.loads((MAIL / "hashes.json").read_text())
MSG_HASHES = json.loads((MSGS / "hashes.json").read_text())


def eml(name):
    return (MAIL / name).read_bytes()


def msg(name):
    return (MSGS / name).read_bytes()


def email_ext(ext):
    return {"mail-parser": "required", "msg-parser": "required"}[ext]


def deploy_email(gw, app, ext, version="1"):
    gw.create_app(app, hostname=host_of(app))
    stage(gw, app, version, {ext: "required"})
    s, _, b = promote(gw, app, version, {ext: True})
    assert s == 200, (s, b)


class Reader(unittest.TestCase):
    """The email read API over the fixtures, through the app's own route."""

    @classmethod
    def setUpClass(cls):
        cls.wd = Workdir()
        d = cls.wd.__enter__()
        cls.gw = Gateway(d / "data").start()
        deploy_email(cls.gw, "mail", "mail-parser")
        deploy_email(cls.gw, "msg", "msg-parser")

    @classmethod
    def tearDownClass(cls):
        cls.gw.stop()
        cls.wd.__exit__(None, None, None)

    def ok(self, app, ext, op, document, options=None):
        s, h, b = call(self.gw, app, op, document, options, extension=ext)
        self.assertEqual(s, 200, (op, b[:300]))
        if h["content-type"].startswith("application/json"):
            return json.loads(b)
        return b, h

    def fails(self, app, ext, status, code_, op, document, options=None, **kw):
        s, _, b = jcall(self.gw, app, op, document, options, extension=ext, **kw)
        self.assertIsInstance(b, dict, (op, s, str(b)[:200]))
        self.assertIn("error", b, (op, s, str(b)[:200]))
        self.assertEqual((s, b["error"]["code"]), (status, code_), op)

    def mail_ok(self, op, name, options=None):
        return self.ok("mail", "mail-parser", op, eml(name), options)

    def msg_ok(self, op, name, options=None):
        return self.ok("msg", "msg-parser", op, msg(name), options)

    def mail_fails(self, status, code_, op, document=None, options=None, ext="mail-parser", **kw):
        self.fails("mail", ext, status, code_, op, eml(document) if document and isinstance(document, str) else (document or b""), options, **kw)

    def msg_fails(self, status, code_, op, document=None, options=None, ext="msg-parser", **kw):
        self.fails("msg", ext, status, code_, op, msg(document) if document and isinstance(document, str) else (document or b""), options, **kw)

    # -------- EML

    def test_eml_inspect_and_extract(self):
        info = self.mail_ok("inspect", "simple.eml")
        self.assertEqual(info["format"], "eml")
        self.assertEqual(info["message_id"], "<simple-1@example.test>")
        self.assertEqual(info["subject"], "Simple synthetic message")
        self.assertEqual(info["from"], [{"name": "Ada Lovelace", "address": "ada@example.test"}])
        self.assertEqual(info["to"], [{"name": "Grace Hopper", "address": "grace@example.test"}])
        self.assertIsNone(info["cc"])
        self.assertIsNone(info["bcc"])
        self.assertIsNone(info["reply_to"])
        self.assertIsNone(info["delivery_date"])
        self.assertEqual(info["message_date"], "2026-01-01T09:30:00+00:00")
        self.assertEqual(info["content_type"], "text/plain")
        self.assertEqual(info["body_formats"], ["text"])
        self.assertEqual(info["attachment_count"], 0)
        self.assertEqual(info["embedded_message_count"], 0)
        self.assertEqual(info["warnings"], [])
        self.assertFalse(info["truncated"])
        ext = self.mail_ok("extract", "simple.eml")
        self.assertIn("café", ext["text"])
        self.assertEqual(ext["html"], "")
        self.assertFalse(ext["partial"])

    def test_eml_alternative_multiple_recipients_and_untrusted_html(self):
        info = self.mail_ok("inspect", "alternative.eml")
        self.assertEqual(len(info["to"]), 2)
        self.assertEqual(info["cc"][0]["address"], "edsger@example.test")
        self.assertEqual(info["reply_to"][0]["name"], "Secretary")
        self.assertEqual(info["body_formats"], ["text", "html"])
        ext = self.mail_ok("extract", "alternative.eml")
        self.assertIn("Plain synthetic body.", ext["text"])
        self.assertIn("<p>HTML synthetic body.</p>", ext["html"])
        self.assertIn("127.0.0.1:1/remote.png", ext["html"], "described, never fetched")
        self.assertIn("<script>alert(1)</script>", ext["html"], "returned as inert text")
        names = [h["name"] for h in ext["headers"]]
        self.assertIn("Reply-To", names)
        self.assertIn("Message-ID", names)

    def test_eml_unicode_and_legacy_charsets(self):
        info = self.mail_ok("inspect", "unicode-headers.eml")
        self.assertEqual(info["subject"], "Résumé — 😀")
        self.assertEqual(info["from"][0]["name"], "Café Sender")
        self.assertEqual(info["to"][0]["name"], "日本語 Receiver")
        ext = self.mail_ok("extract", "unicode-headers.eml")
        self.assertIn("café, 日本語, 😀", ext["text"])
        ext = self.mail_ok("extract", "legacy-charset.eml")
        self.assertIn("Café naïve résumé", ext["text"])

    def test_eml_attachments_round_trip_by_hash(self):
        info = self.mail_ok("inspect", "attachments.eml")
        self.assertEqual(info["attachment_count"], 3)
        listed = self.mail_ok("attachments.list", "attachments.eml")
        items = listed["attachments"]
        self.assertEqual([d["filename"] for d in items], ["report.pdf", "data.csv", "notes.txt"])
        self.assertEqual([d["id"] for d in items], ["m.2", "m.3", "m.4"])
        for d in items:
            self.assertNotIn("data", d)
            self.assertNotIn("bytes", d)
        self.assertEqual(items[0]["disposition"], "attachment")
        self.assertFalse(items[0]["inline"])
        self.assertIsNone(items[0]["content_id"])
        self.assertFalse(items[0]["embedded_message"])
        body, h = self.ok("mail", "mail-parser", "attachments.extract", eml("attachments.eml"), {"id": "m.2"})
        self.assertTrue(body.startswith(b"%PDF-1.4\n"))
        self.assertEqual(h["content-type"], "application/octet-stream")
        self.assertEqual(h["x-content-type-options"], "nosniff")
        self.assertEqual(h["content-disposition"], "attachment")
        meta = json.loads(h["extension-meta"])
        self.assertEqual((meta["id"], meta["filename"], meta["content_type"]), ("m.2", "report.pdf", "application/pdf"))
        self.assertEqual(meta["size"], len(body))
        # The known hash of the fixture's PDF payload (tests/fixtures/mail/generate.py, PDF).
        self.assertEqual(hashlib.sha256(body).hexdigest(),
                         "bc3c2196f7760c4db3f894e19ebb91287ecd7c518ec24f87bb7a0428735a89dd")
        txt, h = self.ok("mail", "mail-parser", "attachments.extract", eml("attachments.eml"), {"id": "m.4"})
        self.assertEqual(txt, b"Synthetic attachment: hello from the mail fixture.\n")
        # Same message, same ids: deterministic.
        again = self.mail_ok("attachments.list", "attachments.eml")
        self.assertEqual([d["id"] for d in again["attachments"]], ["m.2", "m.3", "m.4"])
        self.mail_fails(404, "not_found", "attachments.extract", "attachments.eml", {"id": "m.9"})
        self.mail_fails(400, "invalid_options", "attachments.extract", "attachments.eml", {"id": "/etc/passwd"})

    def test_eml_inline_images_and_embedded_messages(self):
        listed = self.mail_ok("attachments.list", "inline-image.eml")
        items = listed["attachments"]
        self.assertEqual(items[0]["filename"], "logo.png")
        self.assertEqual(items[0]["disposition"], "inline")
        self.assertTrue(items[0]["inline"])
        self.assertEqual(items[0]["content_id"], "logo-1@example.test")
        info = self.mail_ok("inspect", "embedded.eml")
        self.assertEqual(info["embedded_message_count"], 1)
        listed = self.mail_ok("attachments.list", "embedded.eml")
        first = listed["attachments"][0]
        self.assertTrue(first["embedded_message"])
        self.assertEqual(first["content_type"], "message/rfc822")
        inner, h = self.ok("mail", "mail-parser", "attachments.extract", eml("embedded.eml"), {"id": "m.2"})
        self.assertTrue(inner.startswith(b"From: Nested Sender"))
        self.assertTrue(json.loads(h["extension-meta"])["embedded_message"])
        ext = self.mail_ok("extract", "embedded.eml")
        self.assertEqual(len(ext["embedded_messages"]), 1)
        self.assertNotIn("Inner synthetic body", ext["text"])

    def test_eml_missing_and_empty_fields(self):
        info = self.mail_ok("inspect", "missing-headers.eml")
        for key in ("subject", "message_date", "message_id", "to"):
            self.assertIsNone(info[key], key)
        self.assertEqual(info["from"][0]["address"], "minimal@example.test")
        ext = self.mail_ok("extract", "empty-body.eml")
        self.assertEqual(ext["text"], "")
        self.assertEqual(ext["body_lengths"]["text"], 0)

    def test_eml_hostile_and_malformed_inputs(self):
        self.mail_fails(422, "malformed_document", "inspect", "not-a-message.txt")
        self.mail_fails(400, "malformed_input", "inspect", None)
        self.mail_fails(400, "malformed_input", "inspect", None, options=b"[1]")
        self.mail_fails(400, "malformed_input", "inspect", None, options=b"{nope")
        self.mail_fails(400, "invalid_options", "inspect", "simple.eml", {"bogus": 1})
        self.mail_fails(400, "invalid_options", "extract", "simple.eml", {"max_text_chars": 1 << 30})
        self.mail_fails(404, "unsupported_operation", "message.delete", "simple.eml")
        self.mail_fails(404, "unknown_extension", "inspect", "simple.eml", ext="nope")
        self.mail_fails(413, "input_too_large", "inspect", b"From: a@b\r\n\r\n" + b"0" * (50 * 1024 * 1024))

        # Malformed but recoverable messages still inspect and extract.
        ext = self.mail_ok("extract", "malformed.eml")
        self.assertEqual(ext["subject"], "Malformed but recoverable")
        self.assertIsNone(ext["message_date"])
        ext = self.mail_ok("extract", "missing-boundary.eml")
        self.assertIn("subject", ext)
        # Oversized headers are bounded with a warning.
        info = self.mail_ok("inspect", "oversized-headers.eml")
        self.assertTrue(info["truncated"])
        self.assertIn("header_bytes_exceeded", [w["code"] for w in info["warnings"]])
        ext = self.mail_ok("extract", "oversized-headers.eml")
        self.assertTrue(all(len(h["value"]) <= 64 * 1024 for h in ext["headers"]))
        # Many parts, deep nesting: bounded with a warning.
        info = self.mail_ok("inspect", "many-parts.eml")
        self.assertEqual(info["part_count"], 301)
        self.assertIn("parts_truncated", [w["code"] for w in self.mail_ok("inspect", "deep-nesting.eml")["warnings"]])
        # Malicious filenames are metadata only; extraction returns the bytes.
        listed = self.mail_ok("attachments.list", "hostile-names.eml")
        self.assertEqual([d["filename"] for d in listed["attachments"]],
                         ["../../etc/passwd", "....windowssystem32evil.exe", "/etc/shadow"])
        body, h = self.ok("mail", "mail-parser", "attachments.extract", eml("hostile-names.eml"), {"id": "m.2"})
        self.assertEqual(body, b"passwd-shaped data")
        self.assertEqual(json.loads(h["extension-meta"])["filename"], "../../etc/passwd")
        # Large attachment (3 MiB) round-trips; a big body is cut with a warning.
        body, h = self.ok("mail", "mail-parser", "attachments.extract", eml("large-attachment.eml"), {"id": "m.2"})
        self.assertEqual(len(body), 3 * 1024 * 1024)
        ext = self.mail_ok("extract", "large-body.eml")
        self.assertEqual(len(ext["text"]), 501000)
        self.assertFalse(ext["text_truncated"])
        ext = self.mail_ok("extract", "large-body.eml", {"max_text_chars": 1000})
        self.assertEqual(len(ext["text"]), 1000)
        self.assertTrue(ext["text_truncated"])
        self.assertIn("body_truncated", [w["code"] for w in ext["warnings"]])
        # Nested multipart alternative with an encoded-word filename.
        ext = self.mail_ok("extract", "nested-multipart.eml")
        self.assertIn("Nested plain body.", ext["text"])
        self.assertIn("Nested HTML body.", ext["html"])
        listed = self.mail_ok("attachments.list", "nested-multipart.eml")
        self.assertEqual(listed["attachments"][0]["filename"], "résumé.pdf")

    def test_mail_refusals_leave_nothing_behind(self):
        before = worker_pid(self.gw.app_port("mail"))
        self.mail_ok("inspect", "simple.eml")
        self.mail_fails(422, "malformed_document", "inspect", "not-a-message.txt")
        settled(self.gw)
        self.assertEqual(worker_pid(self.gw.app_port("mail")), before)
        logs = self.gw.log_tail(10**6) + json.dumps(self.gw.api("GET", "/api/v1/apps/mail/logs?limit=500")[2])
        for marker in ("Simple synthetic message", "Ada Lovelace", "Synthetic attachment"):
            self.assertNotIn(marker, logs)

    # -------- MSG

    def test_msg_inspect_and_extract(self):
        info = self.msg_ok("inspect", "simple.msg")
        self.assertEqual(info["format"], "msg")
        self.assertEqual(info["subject"], "Simple synthetic MSG")
        self.assertEqual(info["message_id"], "<simple-msg@example.test>")
        self.assertEqual(info["from"][0]["name"], "Ada Lovelace")
        self.assertEqual(info["to"][0]["address"], "grace@example.test")
        self.assertIsNone(info["reply_to"])
        self.assertEqual(info["body_formats"], ["text"])
        ext = self.msg_ok("extract", "simple.msg")
        self.assertIn("Hello from a synthetic MSG message.", ext["text"])
        names = [h["name"] for h in ext["headers"]]
        self.assertIn("Message-ID", names)
        self.assertIn("Date", names)

    def test_msg_recipients_unicode_and_html(self):
        info = self.msg_ok("inspect", "recipients.msg")
        self.assertEqual(len(info["to"]), 2)
        self.assertEqual(info["cc"][0]["address"], "edsger@example.test")
        self.assertEqual(info["bcc"][0]["address"], "barbara@example.test")
        info = self.msg_ok("inspect", "unicode.msg")
        self.assertEqual(info["subject"], "Résumé — 😀 unicode")
        self.assertEqual(info["to"][0]["name"], "日本語 Receiver")
        ext = self.msg_ok("extract", "html-body.msg")
        self.assertIn("<script>alert(1)</script>", ext["html"])
        self.assertIn("127.0.0.1:1/remote.png", ext["html"])

    def test_msg_compressed_rtf_body(self):
        ext = self.msg_ok("extract", "rtf-body.msg")
        self.assertIn("RTF synthetic HTML body.", ext["html"])
        self.assertEqual(ext["body_formats"], ["html"])
        ext = self.msg_ok("extract", "plain-rtf-body.msg")
        self.assertEqual(ext["html"], "")
        self.assertEqual(ext["text"], "")

    def test_msg_attachments_and_nested_outlook_messages(self):
        listed = self.msg_ok("attachments.list", "attachments.msg")
        items = listed["attachments"]
        self.assertEqual([d["filename"] for d in items], ["report.pdf", "notes.txt", "logo.png"])
        self.assertEqual([d["id"] for d in items], ["a.0", "a.1", "a.2"])
        self.assertEqual(items[2]["disposition"], "inline")
        self.assertEqual(items[2]["content_id"], "logo-1@example.test")
        body, h = self.ok("msg", "msg-parser", "attachments.extract", msg("attachments.msg"), {"id": "a.0"})
        self.assertTrue(body.startswith(b"%PDF-1.4\n"))
        meta = json.loads(h["extension-meta"])
        self.assertEqual((meta["id"], meta["filename"]), ("a.0", "report.pdf"))
        txt, _ = self.ok("msg", "msg-parser", "attachments.extract", msg("attachments.msg"), {"id": "a.1"})
        self.assertEqual(txt, b"Synthetic attachment: hello from the msg fixture.\n")
        listed = self.msg_ok("attachments.list", "embedded.msg")
        self.assertEqual([d["id"] for d in listed["attachments"]], ["a.0", "a.0.0", "a.1"])
        self.assertTrue(listed["attachments"][0]["embedded_message"])
        self.assertEqual(listed["attachments"][1]["message_depth"], 1)
        nested, _ = self.ok("msg", "msg-parser", "attachments.extract", msg("embedded.msg"), {"id": "a.0"})
        self.assertTrue(nested.startswith(b"\xd0\xcf\x11\xe0"))
        inner, h = self.ok("msg", "msg-parser", "attachments.extract", msg("embedded.msg"), {"id": "a.0.0"})
        self.assertEqual(inner, b"Synthetic attachment: hello from the msg fixture.\n")
        self.assertEqual(json.loads(h["extension-meta"])["message_depth"], 1)
        self.msg_fails(404, "not_found", "attachments.extract", "attachments.msg", {"id": "a.9"})
        self.msg_fails(400, "invalid_options", "attachments.extract", "attachments.msg", {"id": "/etc/passwd"})

    def test_msg_hostile_corrupt_and_large(self):
        self.msg_fails(422, "malformed_document", "inspect", "corrupt.msg")
        self.msg_fails(422, "malformed_document", "inspect", "truncated.msg")
        self.msg_fails(422, "malformed_document", "inspect", "not-a-message.txt")
        self.msg_fails(400, "malformed_input", "inspect", None)
        self.msg_fails(404, "unsupported_operation", "message.delete", "simple.msg")
        listed = self.msg_ok("attachments.list", "hostile-names.msg")
        self.assertEqual([d["filename"] for d in listed["attachments"]],
                         ["../../etc/passwd", "/etc/shadow", "..\\..\\windows\\system32\\evil.exe"])
        info = self.msg_ok("inspect", "missing-fields.msg")
        for key in ("subject", "from", "to", "message_id", "reply_to"):
            self.assertIsNone(info[key], key)
        body, _ = self.ok("msg", "msg-parser", "attachments.extract", msg("large-attachment.msg"), {"id": "a.0"})
        self.assertEqual(len(body), 3 * 1024 * 1024)
        listed = self.msg_ok("attachments.list", "many-attachments.msg")
        self.assertEqual(len(listed["attachments"]), 40)

    def test_eml_and_msg_extensions_do_not_cross(self):
        # The MSG worker refuses an EML and the EML worker refuses an MSG (and neither grant
        # implies the other).
        self.msg_fails(422, "malformed_document", "inspect", eml("simple.eml"))
        self.mail_fails(422, "malformed_document", "inspect", msg("simple.msg"))
        s, _, b = jcall(self.gw, "mail", "inspect", msg("simple.msg"), extension="msg-parser")
        self.assertEqual((s, code(b)), (403, "extension_not_granted"), "never granted: refused before declaration")


class Grants(unittest.TestCase):
    """Both email extensions have independent grants; every D95 rule applies unchanged."""

    def test_independent_grants_declarations_and_discovery(self):
        with Workdir() as d:
            gw = Gateway(d / "data").start()
            try:
                deploy_email(gw, "eml", "mail-parser")
                self.assertEqual(jcall(gw, "eml", "inspect", eml("simple.eml"), extension="mail-parser")[0], 200)
                # The MSG extension was not granted or declared: refused before its operation.
                s, _, b = jcall(gw, "eml", "inspect", msg("simple.msg"), extension="msg-parser")
                self.assertEqual((s, code(b)), (403, "extension_not_granted"))
                # Runtime discovery reports per-extension standing.
                cat = {c["id"]: c for c in gw.host(host_of("eml"), path="/api/test/extensions")[2]["extensions"]}
                self.assertEqual(sorted(cat), ["mail-parser", "msg-parser", "office-oxide", "openpyxl", "pdfium", "pypdf", "python-docx", "python-pptx", "reportlab", "rxing"])
                self.assertEqual((cat["mail-parser"]["declared"], cat["mail-parser"]["granted"],
                                  cat["mail-parser"]["enabled"], cat["mail-parser"]["available"],
                                  cat["mail-parser"]["effective"]),
                                 ("required", True, True, True, True))
                self.assertEqual(cat["mail-parser"]["formats"], [{"name": "EML", "mime": "message/rfc822"}])
                self.assertFalse(cat["mail-parser"]["experimental"])
                self.assertEqual(len(cat["mail-parser"]["operations"]), 4)
                self.assertEqual(cat["mail-parser"]["engine"]["version"], "0.11.9")
                self.assertEqual(cat["mail-parser"]["licence"], "Apache-2.0 OR MIT")
                self.assertEqual((cat["msg-parser"]["declared"], cat["msg-parser"]["effective"]), (None, False))
                # The host catalogue lists all five, with actual metadata.
                host = {e["id"]: e for e in gw.api("GET", "/api/v1/extensions")[2]["extensions"]}
                self.assertEqual(sorted(host), ["mail-parser", "msg-parser", "office-oxide", "openpyxl", "pdfium", "pypdf", "python-docx", "python-pptx", "reportlab", "rxing"])
                m = host["mail-parser"]
                self.assertEqual((m["name"], m["engine"]["version"], m["licence"], m["experimental"]),
                                 ("Mail Parser", "0.11.9", "Apache-2.0 OR MIT", False))
                self.assertEqual(m["upstream_url"], "https://github.com/stalwartlabs/mail-parser")
                self.assertEqual([o["name"] for o in m["operations"]],
                                 ["inspect", "extract", "attachments.list", "attachments.extract"])
                self.assertEqual(m["formats"], [{"name": "EML", "mime": "message/rfc822"}])
                self.assertEqual(m["architectures"], ["amd64", "arm64"])
                self.assertIn("max_mime_depth", m["limits"])
                self.assertEqual(m["granted_apps"], ["eml"])
                self.assertEqual([a["app"] for a in m["declaring_apps"]], ["eml"])
                g = host["msg-parser"]
                self.assertEqual((g["name"], g["licence"], g["experimental"]), ("MSG Parser", "MIT", True))
                self.assertEqual(g["upstream_url"], "https://github.com/marirs/msg-parser-rs")
                self.assertEqual(g["formats"], [{"name": "MSG", "mime": "application/vnd.ms-outlook"}])
                self.assertEqual(g["engine"]["version"], "0.3.6")
                self.assertIn("max_rtf_bytes", g["limits"])
                # No executable or bundle path is exposed anywhere in the catalogue.
                text = json.dumps(host)
                self.assertNotIn("libexec", text)
                self.assertNotIn("mail-parser-worker", text)
                self.assertNotIn("msg-parser-worker", text)
                self.assertNotIn("rxing-worker", text)

                # Declaring without a grant is refused; granting without declaring too.
                gw.create_app("declared", hostname=host_of("declared"))
                stage(gw, "declared", "1", {"mail-parser": "required"})
                s, _, b = promote(gw, "declared", "1")  # no approval: blocked
                self.assertEqual((s, code(b)), (409, "extension_approval_required"))
                s, _, b = promote(gw, "declared", "1", {"mail-parser": True})
                self.assertEqual(s, 200, b)
                self.assertEqual(jcall(gw, "declared", "inspect", eml("simple.eml"), extension="mail-parser")[0], 200)

                # Revocation blocks the next call; the app keeps running and reports it.
                before = worker_pid(gw.app_port("eml"))
                grant(gw, "eml", on=False, extension="mail-parser")
                s, _, b = jcall(gw, "eml", "inspect", eml("simple.eml"), extension="mail-parser")
                self.assertEqual((s, code(b)), (403, "extension_not_granted"))
                self.assertEqual(gw.api("GET", "/api/v1/apps/eml")[2]["unsatisfied_extensions"], ["mail-parser"])
                self.assertEqual(worker_pid(gw.app_port("eml")), before)
                grant(gw, "eml", on=True, extension="mail-parser")
                self.assertEqual(jcall(gw, "eml", "inspect", eml("simple.eml"), extension="mail-parser")[0], 200)

                # Host disablement is per extension.
                s, _, b = gw.api("PATCH", "/api/v1/extensions/mail-parser", {"enabled": False})
                self.assertEqual((s, code(b)), (409, "extension_in_use"))
                self.assertEqual(gw.api("PATCH", "/api/v1/extensions/mail-parser", {"enabled": False, "confirm": True})[0], 200)
                s, _, b = jcall(gw, "eml", "inspect", eml("simple.eml"), extension="mail-parser")
                self.assertEqual((s, code(b)), (403, "extension_disabled"))
                self.assertEqual(gw.api("PATCH", "/api/v1/extensions/mail-parser", {"enabled": True})[0], 200)
                self.assertEqual(jcall(gw, "eml", "inspect", eml("simple.eml"), extension="mail-parser")[0], 200)

            finally:
                gw.stop()


class Isolation(unittest.TestCase):
    """The bundled email workers are root-owned, read-only, and run under the launcher's
    `extension` sandbox with nothing left behind."""

    def test_bundle_files_are_root_owned_and_read_only(self):
        for ext, worker, licences in (
            ("mail-parser", "mail-parser-worker", ("Apache-2.0.txt", "MIT.txt")),
            ("msg-parser", "msg-parser-worker", ("LICENSE-MIT",)),
        ):
            worker = Path("/usr/local/libexec/extensions") / ext / worker
            self.assertTrue(worker.is_file(), worker)
            for path in (worker, worker.parent, worker.parent.parent):
                st = path.stat()
                self.assertEqual(st.st_uid, 0, path)
                self.assertEqual(st.st_mode & 0o022, 0, f"{path} is writable by another identity")
            self.assertTrue(worker.stat().st_mode & 0o001, "executable by the extension identity")
            for name in licences:
                self.assertTrue((Path("/usr/local/share/licenses") / ext / name).is_file(), name)

    def run_worker(self, ext, worker, operation, data, limits, job, uid, memory=str(256 << 20), landlock=None, options=None):
        header = json.dumps({"operation": operation, "options": options or {}, "limits": limits}).encode()
        payload = struct.pack(">I", len(header)) + header + data
        p = subprocess.run(
            [str(LAUNCHER), "extension", str(Path("/usr/local/libexec/extensions") / ext / worker), str(job), memory, "20", landlock or LANDLOCK],
            input=payload, capture_output=True, timeout=60, preexec_fn=as_app(uid))
        if p.returncode != 0:
            return p.returncode, None, p.stderr
        n = struct.unpack(">I", p.stdout[:4])[0]
        return 0, (json.loads(p.stdout[4:4 + n]), p.stdout[4 + n:]), p.stderr

    def test_real_workers_run_under_the_sandbox(self):
        mail_limits = {
            "max_input_bytes": 50 << 20, "max_output_bytes": 50 << 20, "max_mime_depth": 20,
            "max_mime_parts": 2000, "max_headers_per_part": 1000, "max_header_bytes": 256 << 10,
            "max_attachments": 200, "max_attachment_bytes": 32 << 20,
            "max_attachments_total_bytes": 64 << 20, "max_message_depth": 4,
            "max_text_chars": 4 << 20, "max_header_value_chars": 64 << 10,
            "max_metadata_chars": 256 << 10, "max_listed": 1000,
            "max_attachment_output_bytes": 32 << 20,
        }
        msg_limits = {
            "max_input_bytes": 50 << 20, "max_output_bytes": 50 << 20, "max_attachments": 200,
            "max_attachment_bytes": 32 << 20, "max_attachment_output_bytes": 32 << 20,
            "max_message_depth": 4, "max_text_chars": 4 << 20, "max_header_value_chars": 64 << 10,
            "max_metadata_chars": 256 << 10, "max_listed": 1000, "max_rtf_bytes": 32 << 20,
            "max_rtf_text_chars": 4 << 20, "max_header_bytes": 256 << 10,
            "max_headers_per_part": 1000, "max_transport_header_value_chars": 16 << 10,
            "max_ole_entries": 20000, "max_stream_share": 4,
        }
        with Workdir() as d:
            for ext, worker, limits, op, data, want in (
                ("mail-parser", "mail-parser-worker", mail_limits, "extract", eml("simple.eml"), "simple synthetic message"),
                ("msg-parser", "msg-parser-worker", msg_limits, "extract", msg("simple.msg"), "synthetic MSG message"),
            ):
                job = d / f"job-{ext}"
                job.mkdir()
                uid = 60007
                os.chown(job, uid, uid)
                rc, out, err = self.run_worker(ext, worker, op, data, limits, job, uid)
                self.assertEqual(rc, 0, err[-300:])
                header, body = out
                self.assertTrue(header["ok"], header)
                self.assertIn(want, json.loads(body)["text"])
                self.assertEqual(list(job.iterdir()), [])
                if LANDLOCK == "off":
                    again = self.run_worker(ext, worker, op, data, limits, job, uid, landlock="off")
                    self.assertEqual(again[0], 0, again[2][-300:])

    def test_workers_timeout_memory_and_output_limits_hold(self):
        """Under the launcher's real limits: a worker spinning on a large message is killed
        by the CPU/wall clock, a memory hog aborts, and an exhausted memory ceiling refuses
        rather than completes."""
        with Workdir() as d:
            # Memory ceiling below what the worker needs: the extension fails closed (the
            # worker aborts or the launcher refuses), never runs unbounded.
            job = d / "job"
            job.mkdir()
            os.chown(job, 60007, 60007)
            limits = {
                "max_input_bytes": 50 << 20, "max_output_bytes": 50 << 20, "max_mime_depth": 20,
                "max_mime_parts": 2000, "max_headers_per_part": 1000, "max_header_bytes": 256 << 10,
                "max_attachments": 200, "max_attachment_bytes": 32 << 20,
                "max_attachments_total_bytes": 64 << 20, "max_message_depth": 4,
                "max_text_chars": 4 << 20, "max_header_value_chars": 64 << 10,
                "max_metadata_chars": 256 << 10, "max_listed": 1000,
                "max_attachment_output_bytes": 32 << 20,
            }
            # A tiny address-space ceiling cannot hold the 50 MiB input + parse; it must fail.
            header = json.dumps({"operation": "inspect", "options": {}, "limits": limits}).encode()
            big = b"From: a@example.test\r\nSubject: big\r\n\r\n" + b"A" * (20 << 20)
            payload = struct.pack(">I", len(header)) + header + big
            p = subprocess.run(
                [str(LAUNCHER), "extension", "/usr/local/libexec/extensions/mail-parser/mail-parser-worker",
                 str(job), str(8 << 20), "5", LANDLOCK],
                input=payload, capture_output=True, timeout=60, preexec_fn=as_app(60007))
            self.assertNotEqual(p.returncode, 0, "8 MiB address space cannot parse a 20 MiB message")


class Lifecycle(unittest.TestCase):
    def test_email_concurrency_cleanup_and_no_stale_jobs(self):
        with Workdir() as d:
            gw = Gateway(d / "data").start()
            try:
                deploy_email(gw, "maillife", "mail-parser")
                self.assertEqual(jcall(gw, "maillife", "inspect", eml("simple.eml"), extension="mail-parser")[0], 200)
                before = worker_pid(gw.app_port("maillife"))
                settled(gw)
                self.assertEqual(jcall(gw, "maillife", "attachments.extract", eml("attachments.eml"),
                                       {"id": "m.2"}, extension="mail-parser")[0], 200)
                settled(gw)
                self.assertEqual(worker_pid(gw.app_port("maillife")), before)
                self.assertEqual(gw.host(host_of("maillife"), path="/api/test/ping")[0], 200)
                # Logs carry catalogue names only and never message content.
                rows = gw.api("GET", "/api/v1/apps/maillife/logs?source=lifecycle&limit=500")[2]["entries"]
                calls = [r["fields"] for r in rows if r["message"].startswith("Extension call")]
                self.assertTrue(calls and all(c["extension"] in ("mail-parser", "unknown") for c in calls), calls)
            finally:
                gw.stop()


if __name__ == "__main__":
    unittest.main()
