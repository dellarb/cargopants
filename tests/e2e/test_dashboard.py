"""Dashboard serving and sessions against the real gateway binary.

This group proves the served-asset contract (management host only, headers,
error shape) and drives — over the same HTTP calls the browser UI makes — the
full operator flow: host sign-in validation, provisioning, a secret/platform
variable save, upload, activation, logs, backup/import and exact-ID deletion.

It is not a browser test: executing the JS in a real browser is the
Playwright spec in tests/browser/ (scripts/browser-test.sh), run separately
against this same gateway shape and recorded as local evidence.
"""
import json
import os
import unittest
from pathlib import Path

from harness import (APP_ID_MIN, BOOTSTRAP, GATEWAY_UID, MGMT_HOST, NAMES, Gateway, Workdir, code, http,
                     pids_by_cmdline, pocketbase_rejected_auth, wait_for, zip_release)

BASE = "apps.example.test"
SECRET = "dashboard-e2e-synthetic-secret"


def import_body(data, **options):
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

    def test_preview_is_host_only_and_disabled_by_operator(self):
        app = "/api/v1/apps/notes"
        path = app + "/preview"
        with Workdir() as root:
            gw = self.gateway(root)
            gw.create_app("notes", email=None)
            self.assertIsNone(gw.api("GET", app)[2]["preview_url"])
            self.assertEqual(gw.api("POST", path)[0], 409)  # no release
            scoped = gw.api("POST", "/api/v1/keys", {
                "name": "deploy", "scope": {"type": "app", "app": "notes"}})[2]["token"]
            for method in ("POST", "DELETE"):
                self.assertEqual(gw.api(method, path, key=scoped)[0], 403)
                self.assertEqual(gw.api(method, path, key=None)[0], 401)
            self.assertNotIn("preview_url", gw.api("GET", app, key=scoped)[2])
            self.assertNotIn("preview_url", gw.api("GET", "/api/v1/apps", key=scoped)[2]["apps"][0])
            self.assertEqual(gw.api("DELETE", path)[0], 200)
            gw.stop()
            gw = self.gateway(root, env={"DISABLE_CLOUDFLARE_PREVIEW": "true"})
            self.assertNotIn("preview_url", gw.api("GET", app)[2])
            for method in ("POST", "DELETE"):
                self.assertEqual(gw.api(method, path)[0], 403)

    def deployed(self, root):
        gw = self.gateway(root)
        gw.create_app("notes", email=None)
        self.assertEqual(gw.set_vars("notes", {"NOTES_GREETING": {"value": "hello"}})[0], 200)
        self.assertEqual(gw.upload("notes", zip_release("notes-v1"))[0], 201)
        self.assertEqual(gw.activate("notes", "1.0.0")[0], 200)
        return gw

    def connectors(self):
        """Running preview connectors: tests/e2e/cloudflared, so no test opens a real tunnel."""
        return pids_by_cmdline([b"/usr/local/bin/cloudflared"])

    def test_preview_serves_only_its_app_from_an_identity_no_worker_has(self):
        app = "/api/v1/apps/notes"
        with Workdir() as root:
            gw = self.deployed(root)
            url = "https://offline-test.trycloudflare.com"
            s, _, b = gw.api("POST", app + "/preview")
            self.assertEqual((s, b), (200, {"url": url}))
            shown = gw.api("GET", app)[2]
            self.assertEqual(shown["preview_url"], url)
            pid, = self.connectors()
            args = Path(f"/proc/{pid}/cmdline").read_bytes().split(b"\0")
            port = int(args[args.index(b"--url") + 1].rsplit(b":", 1)[1])
            page = gw.host(shown["hostname"], raw=True)[2]
            # Whatever Host arrives, the request goes to this app and never to management.
            for host in (shown["hostname"], MGMT_HOST, "unknown.example.test"):
                s, _, body = http(port, "GET", "/", host, raw=True)
                self.assertEqual((s, body), (200, page))
                s, _, b = http(port, "GET", "/api/v1/host/settings", host, key=BOOTSTRAP)
                self.assertTrue(pocketbase_rejected_auth(s, b), (s, b))
                self.assertEqual(http(port, "GET", "/_/", host)[0], 403)
            # The connector runs outside the launcher's sandbox, so app code must not share its UID.
            uid = os.stat(f"/proc/{pid}").st_uid
            self.assertNotIn(uid, (0, GATEWAY_UID))
            self.assertFalse(APP_ID_MIN <= uid < 60000, f"uid {uid} belongs to an app")
            # D156: both ends are in the host log with the app id, a timestamp and no credential.
            def preview_events(name):
                s, _, b = gw.api("GET", "/api/v1/host/logs?limit=200")
                self.assertEqual(s, 200, b)
                return [e for e in b["entries"] if e["fields"].get("event") == name]
            started, = wait_for(lambda: preview_events("host.preview_started"), 10,
                                "host.preview_started")
            self.assertEqual(started["fields"]["app_id"], "notes")
            self.assertTrue(started["time"])
            self.assertEqual(gw.api("DELETE", app + "/preview")[0], 200)
            self.assertEqual(self.connectors(), [])
            stopped, = wait_for(lambda: preview_events("host.preview_stopped"), 10,
                                "host.preview_stopped")
            self.assertEqual((stopped["fields"]["app_id"], stopped["fields"]["reason"]),
                             ("notes", "stopped"))
            self.assertTrue(stopped["time"])
            self.assertEqual(len(preview_events("host.preview_started")), 1, "one start, no repeat")
            self.assertNotIn(url, json.dumps(started) + json.dumps(stopped))
            self.assertNotIn(BOOTSTRAP, json.dumps(started) + json.dumps(stopped))
            with self.assertRaises(ConnectionRefusedError):
                http(port, "GET", "/", MGMT_HOST)

    def test_every_way_of_disabling_an_app_ends_its_preview(self):
        app = "/api/v1/apps/notes"
        with Workdir() as root:
            gw = self.deployed(root)

            def post(path, body):
                s, _, b = http(gw.port, "POST", app + path, MGMT_HOST, body, BOOTSTRAP, timeout=60)
                self.assertIn(s, (200, 201), b)
                return b

            def stops():
                s, _, b = gw.api("GET", "/api/v1/host/logs?limit=200")
                self.assertEqual(s, 200, b)
                return [e["fields"].get("reason") for e in b["entries"]
                        if e["fields"].get("event") == "host.preview_stopped"]
            post("/preview", {})
            post("/disable", {})
            self.assertEqual(self.connectors(), [])
            # D156: disabling ends the one preview with one entry and that reason.
            wait_for(lambda: "disabled" in stops(), 10, "disabled stop entry")
            self.assertEqual(stops(), ["disabled"])
            # A restore brings the archive's mode with it.
            backup = post("/backups", {})
            post("/enable", {})
            post("/preview", {})
            restored = post("/restores", {"id": backup["id"], "confirm": True})
            self.assertEqual(restored["state"]["mode"], "disabled")
            self.assertEqual(self.connectors(), [])
            self.assertIsNone(gw.api("GET", app)[2]["preview_url"])
            # D156: the restore's own cleanup ends the preview; one entry per preview started.
            wait_for(lambda: "restore" in stops(), 10, "restore stop entry")
            # Newest first: the restore's stop, then the earlier disable's.
            self.assertEqual(stops(), ["restore", "disabled"])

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
                    self.assertIn('authMode: "session"', cfg.decode())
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
            # Sign-in the login form performs: the host key is exchanged for a session.
            s, _, info = gw.api("GET", "/api/v1/info")
            self.assertEqual((s, info["caller"]["scope"]["type"]), (200, "host"))
            s, _, info = gw.api("GET", "/api/v1/info", key="not-a-real-key-for-the-test-0123456789")
            self.assertEqual((s, code(info)), (401, "invalid_key"))
            s, _, sessions = gw.api("POST", "/api/v1/sessions", {"key": BOOTSTRAP}, key=None)
            self.assertEqual((s, "csrf_token" in sessions), (201, True))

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
            # Backup -> download -> import round trip with a fresh ID, as the UI does.
            s, _, created = http(gw.port, "POST", "/api/v1/apps/notes/backups", MGMT_HOST, {}, BOOTSTRAP, timeout=60)
            self.assertEqual((s, created["type"], created["variables"], created["data"]), (201, "manual", True, True), created)
            s, _, blob = http(gw.port, "GET", f"/api/v1/apps/notes/backups/{created['id']}/download", MGMT_HOST,
                              None, BOOTSTRAP, timeout=60, raw=True)
            self.assertEqual((s, blob[:2]), (200, b"PK"))
            body, ctype = import_body(blob, id="notes-copy", hostnames=["notes-copy.apps.example.test"])
            s, _, b = http(gw.port, "POST", "/api/v1/imports", MGMT_HOST, body, BOOTSTRAP,
                           {"Content-Type": ctype}, timeout=60)
            self.assertEqual((s, b["id"], b["state"]["lifecycle"]), (201, "notes-copy", "undeployed"), b)
            # Danger-zone contract: exact ID or nothing.
            s, _, b = http(gw.port, "DELETE", "/api/v1/apps/notes?confirm=note", MGMT_HOST, None, BOOTSTRAP)
            self.assertEqual((s, code(b)), (422, "confirmation_mismatch"))
            s, _, b = http(gw.port, "DELETE", "/api/v1/apps/notes?confirm=notes", MGMT_HOST, None, BOOTSTRAP)
            self.assertEqual((s, b["deleted"]), (200, True), b)


class DashboardSessions(unittest.TestCase):
    """D10 against the real gateway binary and its real platform database: the
    session survives a gateway restart and ends on idle expiry, logout and key revocation, and an
    ordinary TLS proxy needs no setting (defaults, no trusted proxies)."""

    def test_session_lifecycle_with_default_settings(self):
        # D128: Secure cookies are the opt-in hardened mode; plain HTTP is the default.
        cookie_name = NAMES["SESSION_COOKIE_SECURE"]
        csrf_header = NAMES["CSRF_HEADER"]
        with Workdir() as root:
            gw = Gateway(root / "data", env={"COOKIE_SECURE": "true"})  # hardened, no trusted proxies
            gw.start()
            self.addCleanup(gw.stop)

            s, hd, body = gw.api("POST", "/api/v1/sessions", {"key": BOOTSTRAP}, key=None)
            self.assertEqual(s, 201, body)
            cookie = hd["set-cookie"]
            for flag in ("HttpOnly", "SameSite=Strict", "Path=/", "Secure"):
                self.assertIn(flag, cookie)
            self.assertTrue(cookie.startswith(cookie_name + "="), cookie)
            pair = cookie.split(";")[0]
            csrf = body["csrf_token"]
            # An ordinary TLS proxy: plain HTTP to the gateway, original Host, X-Forwarded-*, Origin https.
            proxy = {"X-Forwarded-For": "203.0.113.7", "X-Forwarded-Proto": "https", "X-Forwarded-Host": MGMT_HOST}
            read = {"Cookie": pair, **proxy}
            write = {**read, csrf_header: csrf, "Origin": f"https://{MGMT_HOST}"}

            s, _, info = gw.api("GET", "/api/v1/info", key=None, headers=read)
            self.assertEqual((s, info["caller"]["via"], info["caller"]["csrf_token"]), (200, "session", csrf))
            s, _, b = gw.api("PATCH", "/api/v1/host/settings", {"max_active_workers": 4}, key=None, headers=dict(read))
            self.assertEqual((s, code(b)), (403, "csrf_failed"))
            s, _, b = gw.api("PATCH", "/api/v1/host/settings", {"max_active_workers": 4}, key=None, headers=write)
            self.assertEqual((s, b["max_active_workers"]), (200, 4))
            s, _, b = gw.api("PATCH", "/api/v1/host/settings", {"max_active_workers": 5}, key=None, headers={**write, "Origin": "https://other.example"})
            self.assertEqual((s, code(b)), (403, "csrf_failed"))

            # Bearer wins over a cookie and needs no CSRF token.
            s, _, b = gw.api("PATCH", "/api/v1/host/settings", {"max_active_workers": 6}, headers=read)
            self.assertEqual((s, b["max_active_workers"]), (200, 6))

            # A restart keeps the session.
            gw.stop()
            gw.start()
            s, _, info = gw.api("GET", "/api/v1/info", key=None, headers=read)
            self.assertEqual((s, info["caller"]["via"]), (200, "session"))

            # Idle expiry from the saved activity timestamp.
            with gw.db() as c:
                c.execute("UPDATE sessions SET last_seen_at = '2000-01-01T00:00:00Z'")
            s, hd, b = gw.api("GET", "/api/v1/apps", key=None, headers=read)
            self.assertEqual((s, code(b)), (401, "session_expired"))
            self.assertIn("Max-Age=0", hd["set-cookie"])

            # Logout and key revocation end sessions; the cookie is the only thing sent.
            s, hd, body = gw.api("POST", "/api/v1/sessions", {"key": BOOTSTRAP}, key=None)
            pair2, csrf2 = hd["set-cookie"].split(";")[0], body["csrf_token"]
            s, _, _ = gw.api("DELETE", "/api/v1/sessions/current", key=None, headers={"Cookie": pair2, csrf_header: csrf2})
            self.assertEqual(s, 204)
            s, _, b = gw.api("GET", "/api/v1/apps", key=None, headers={"Cookie": pair2})
            self.assertEqual((s, code(b)), (401, "session_expired"))

            s, _, k = gw.api("POST", "/api/v1/keys", {"name": "second", "scope": {"type": "host"}})
            self.assertEqual(s, 201)
            s, hd, body = gw.api("POST", "/api/v1/sessions", {"key": k["token"]}, key=None)
            pair3 = hd["set-cookie"].split(";")[0]
            self.assertEqual(gw.api("GET", "/api/v1/apps", key=None, headers={"Cookie": pair3})[0], 200)
            self.assertEqual(gw.api("DELETE", f"/api/v1/keys/{k['id']}")[0], 200)
            s, _, b = gw.api("GET", "/api/v1/apps", key=None, headers={"Cookie": pair3})
            self.assertEqual((s, code(b)), (401, "session_expired"))

            # App hostnames never reach session handling.
            s, hd, _ = gw.host("notes.apps.example.test", "POST", "/api/v1/sessions", body={"key": BOOTSTRAP})
            self.assertNotEqual(s, 201)
            self.assertNotIn("set-cookie", hd)
