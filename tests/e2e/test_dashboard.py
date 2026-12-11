"""Dashboard serving (Phase 7, slice one) against the real gateway binary.

This group proves the served-asset contract (management host only, headers,
error shape) and drives — over the same HTTP calls the browser UI makes — the
full operator flow: host sign-in validation, provisioning, a secret/platform
variable save, upload, activation, logs, export/import and exact-ID deletion.

It is not a browser test: executing the JS in a real browser is the
Playwright spec in tests/browser/ (scripts/browser-test.sh), run separately
against this same gateway shape and recorded as local evidence.
"""
import json
import unittest

from harness import BOOTSTRAP, MGMT_HOST, Gateway, Workdir, code, http, zip_release

BASE = "apps.example.test"
PASSPHRASE = "dashboard-e2e-synthetic-passphrase"
SECRET = "dashboard-e2e-synthetic-secret"


def import_body(data, **options):
    options.setdefault("passphrase", PASSPHRASE)
    boundary = "dashboard-e2e-boundary"
    chunks = [
        f'--{boundary}\r\nContent-Disposition: form-data; name="archive"; filename="app.zip"\r\n'
        'Content-Type: application/zip\r\n\r\n'.encode(),
        data,
        f'\r\n--{boundary}\r\nContent-Disposition: form-data; name="options"\r\n'
        'Content-Type: application/json\r\n\r\n'.encode(),
        json.dumps(options).encode(),
        f"\r\n--{boundary}--\r\n".encode(),
    ]
    return b"".join(chunks), f"multipart/form-data; boundary={boundary}"


class DashboardServing(unittest.TestCase):
    def gateway(self, root, **kw):
        gw = Gateway(root / "data", **kw)
        gw.start()
        self.addCleanup(gw.stop)
        return gw

    def get_dashboard(self, gw, path="/", host=MGMT_HOST, port=None):
        return http(port or gw.port, "GET", path, host, raw=True, timeout=10)

    def test_shell_and_assets_only_on_management_host(self):
        with Workdir() as root:
            gw = self.gateway(root)
            s, hd, body = self.get_dashboard(gw)
            text = body.decode()
            self.assertEqual(s, 200)
            self.assertTrue(hd["content-type"].startswith("text/html"))
            self.assertIn("default-src 'self'", hd["content-security-policy"])
            self.assertIn("frame-ancestors 'none'", hd["content-security-policy"])
            self.assertEqual(hd["x-content-type-options"], "nosniff")
            self.assertEqual(hd["cache-control"], "no-store")
            self.assertIn("/assets/app.js", text)
            self.assertIn("/assets/api.js", text)
            self.assertIn("/assets/app.css", text)
            self.assertIn("/assets/config.js", text)
            for asset, ct in [("/assets/config.js", "text/javascript"), ("/assets/app.css", "text/css"), ("/assets/api.js", "text/javascript"), ("/assets/app.js", "text/javascript")]:
                if asset.endswith("config.js"):
                    s, _, cfg = self.get_dashboard(gw, asset)
                    self.assertIn('authMode: "bearer"', cfg.decode())
                s, hd, body = self.get_dashboard(gw, asset)
                self.assertEqual((s, hd["content-type"].startswith(ct), len(body) > 0), (200, True, True), asset)
                self.assertNotIn(BOOTSTRAP, body.decode())
            # Unknown asset and wrong method keep the single JSON error shape.
            s, _, b = gw.api("GET", "/assets/nope.js", key=None)
            self.assertEqual((s, code(b)), (404, "not_found"))
            s, _, b = http(gw.port, "POST", "/", MGMT_HOST, key=None)
            self.assertEqual((s, code(b)), (405, "method_not_allowed"))
            # App hostnames never see the shell.
            self.assertEqual(gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})[0], 200)
            gw.create_app("notes")
            s, hd, body = self.get_dashboard(gw, host=f"notes.{BASE}")
            self.assertEqual((s, code(json.loads(body))), (503, "app_undeployed"))
            self.assertNotIn(b"/assets/app.js", body)

    def test_separate_management_port_serves_shell_only_there(self):
        with Workdir() as root:
            gw = Gateway(root / "data", mgmt_port=None)
            # Bind a separate management listener on a fresh port.
            from harness import free_port

            mgmt_port = free_port()
            gw = Gateway(root / "data2", mgmt_port=mgmt_port)
            gw.start()
            self.addCleanup(gw.stop)
            s, _, body = self.get_dashboard(gw, port=mgmt_port)
            self.assertEqual((s, b"/assets/app.js" in body), (200, True))
            s, _, body = self.get_dashboard(gw, port=gw.port)
            self.assertNotIn(b"/assets/app.js", body)

    def test_operator_flow_the_ui_drives(self):
        with Workdir() as root:
            gw = self.gateway(root)
            # Sign-in validation the login form performs (no session backend yet).
            s, _, info = gw.api("GET", "/api/v1/info")
            self.assertEqual((s, info["caller"]["scope"]["type"]), (200, "host"))
            s, _, info = gw.api("GET", "/api/v1/info", key="not-a-real-key-for-the-test-0123456789")
            self.assertEqual((s, code(info)), (401, "invalid_key"))
            s, _, sessions = gw.api("POST", "/api/v1/sessions", {"key": BOOTSTRAP})
            self.assertEqual((s, code(sessions)), (404, "not_found"), "session backend is slice two")

            self.assertEqual(gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})[0], 200)
            gw.create_app("notes")
            # Variables & platform settings in one atomic patch, as the tab sends.
            s, _, b = gw.set_vars("notes", {
                "NOTES_GREETING": {"value": "hello"},
                "DASH_SECRET": {"value": SECRET, "secret": True},
                "PLATFORM_ADMIN_UI": {"value": "off", "secret": False},
            })
            self.assertEqual(s, 200, b)
            s, _, b = gw.api("GET", "/api/v1/apps/notes/variables")
            self.assertEqual(s, 200, b)
            rows = {v["name"]: v for v in b["variables"]}
            self.assertIsNone(rows["DASH_SECRET"]["value"])
            self.assertNotIn(SECRET, json.dumps(b))
            # Upload + activate (real PocketBase), then logs are readable.
            s, _, b = gw.upload("notes", zip_release("notes-v1"))
            self.assertEqual((s, b["created"]), (201, True), b)
            s, _, b = gw.activate("notes", "1.0.0")
            self.assertEqual((s, b.get("outcome")), (200, "activated"), b)
            s, _, b = gw.api("GET", "/api/v1/apps/notes/logs?limit=5")
            self.assertEqual(s, 200, b)
            self.assertIn("entries", b)
            # Export -> import round trip with a fresh ID, as the UI downloads/uploads.
            s, _, blob = http(gw.port, "POST", "/api/v1/apps/notes/export", MGMT_HOST,
                              {"passphrase": PASSPHRASE}, BOOTSTRAP, timeout=60, raw=True)
            self.assertEqual((s, blob[:2]), (200, b"PK"))
            body, ctype = import_body(blob, id="notes-copy", hostname="notes-copy.apps.example.test")
            s, _, b = http(gw.port, "POST", "/api/v1/imports", MGMT_HOST, body, BOOTSTRAP,
                           {"Content-Type": ctype}, timeout=60)
            self.assertEqual((s, b["id"], b["state"]["lifecycle"]), (201, "notes-copy", "undeployed"), b)
            # Danger-zone contract: exact ID or nothing.
            s, _, b = http(gw.port, "DELETE", "/api/v1/apps/notes?confirm=note", MGMT_HOST, None, BOOTSTRAP)
            self.assertEqual((s, code(b)), (422, "confirmation_mismatch"))
            s, _, b = http(gw.port, "DELETE", "/api/v1/apps/notes?confirm=notes", MGMT_HOST, None, BOOTSTRAP)
            self.assertEqual((s, b["deleted"]), (200, True), b)
