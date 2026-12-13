"""D71: the host-only PocketBase console against real PocketBase workers.

One gateway, two apps, the stock dashboard document and API reached only through the console
origin. Covers the happy path (the stock dashboard served already signed in, one harmless
admin action), what the browser may and may not be given, the refused operations, app
scoping, the single automatic attempt with its fallback (no identity, and a worker that does
not answer), the manual native login, and logout / host-session expiry. Real-browser behaviour
(the dashboard actually rendering signed in, no credential in storage) is
`scripts/console-browser-test.sh`.
"""
import base64
import json
import os
import re
import signal
import time
import unittest

from harness import (BOOTSTRAP, MGMT_HOST, NAMES, SUPERUSER_PASSWORD, Gateway, Workdir, code, env_name, http,
                     wait_for, worker_pid, zip_release)

CONSOLE = "console.example.test"
BASE = "apps.example.test"
JWT = re.compile(r"eyJ[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]{5,}")
SESSION_COOKIE = NAMES["SESSION_COOKIE_INSECURE"]
CONSOLE_COOKIE = NAMES["CONSOLE_COOKIE_INSECURE"]
CSRF = NAMES["CSRF_HEADER"]
NAV = {"Sec-Fetch-Site": "same-site", "Sec-Fetch-Mode": "navigate", "Sec-Fetch-Dest": "document"}


class Console(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.workdir = Workdir()
        root = cls.workdir.__enter__()
        cls.gw = Gateway(root / "data", env={env_name("CONSOLE_HOST"): CONSOLE, env_name("COOKIE_SECURE"): "false"})
        cls.gw.start()
        gw = cls.gw
        assert gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})[0] == 200
        for app in ("notes", "sibling"):
            gw.create_app(app)
            assert gw.upload(app, zip_release("notes-v1"))[0] == 201
            assert gw.set_vars(app, {"NOTES_GREETING": {"value": "console proof"}})[0] == 200
            s, _, b = gw.activate(app, "1.0.0")
            assert s == 200, b

    @classmethod
    def tearDownClass(cls):
        cls.gw.stop()
        cls.workdir.__exit__(None, None, None)

    def setUp(self):
        self.seen = []  # every body and header the console origin returned to this test

    # -- helpers

    def sign_in(self):
        s, hd, b = self.gw.api("POST", "/api/v1/sessions", {"key": BOOTSTRAP}, key=None)
        self.assertEqual(s, 201, b)
        cookie = hd["set-cookie"].split(";")[0]
        self.assertTrue(cookie.startswith(SESSION_COOKIE + "="), cookie)
        return {"cookie": cookie, "csrf": b["csrf_token"]}

    def host_call(self, sess, method, path, body=None):
        return self.gw.api(method, path, body, key=None,
                           headers={"Cookie": sess["cookie"], CSRF: sess["csrf"]})

    def ticket(self, sess, app, login="automatic"):
        s, _, b = self.host_call(sess, "POST", f"/api/v1/apps/{app}/console", {"login": login})
        self.assertEqual(s, 201, b)
        self.assertEqual(b["host"], CONSOLE)
        return b["path"]

    def redeem(self, path):
        s, hd, body = http(self.gw.port, "GET", path, CONSOLE, headers=NAV, raw=True, timeout=45)
        self.record(hd, body)
        cookie = hd.get("set-cookie", "").split(";")[0]
        return s, hd, cookie

    def open(self, sess, app, login="automatic"):
        s, hd, cookie = self.redeem(self.ticket(sess, app, login))
        self.assertEqual((s, hd.get("location")), (303, "/_/"), hd)
        self.assertTrue(cookie.startswith(CONSOLE_COOKIE + "="), cookie)
        return cookie

    def record(self, headers, body):
        self.seen.append(json.dumps(headers))
        self.seen.append(body.decode(errors="replace") if isinstance(body, bytes) else json.dumps(body))

    def console(self, cookie, method="GET", path="/", body=None, headers=None, raw=False):
        h = {"Cookie": cookie, "Origin": f"http://{CONSOLE}", "Sec-Fetch-Site": "same-origin"}
        h.update(headers or {})
        s, hd, b = http(self.gw.port, method, path, CONSOLE, body, headers=h, raw=True)
        self.record(hd, b)
        if raw:
            return s, hd, b
        try:
            return s, hd, json.loads(b)
        except ValueError:
            return s, hd, b.decode(errors="replace")

    def audit(self, app):
        self.gw.proc  # the gateway is up
        s, _, b = self.gw.api("GET", f"/api/v1/apps/{app}/logs?limit=500")
        self.assertEqual(s, 200, b)
        return json.dumps(b)

    # -- the tests

    def test_open_lands_on_the_stock_dashboard_signed_in_and_the_browser_gets_no_credential(self):
        sess = self.sign_in()
        cookie = self.open(sess, "notes")
        s, hd, page = self.console(cookie, "GET", "/_/", headers={"Sec-Fetch-Mode": "navigate"}, raw=True)
        page = page.decode()
        self.assertEqual(s, 200, page[:300])
        self.assertIn('<script src="/__console/seed.js"></script>', page)
        self.assertEqual(hd["cache-control"], "no-store")
        self.assertEqual(hd["x-frame-options"], "DENY")
        self.assertIn("frame-ancestors 'none'", hd["content-security-policy"])
        self.assertNotIn("access-control-allow-origin", hd)
        # The script seeds only the made-up sign-in state.
        s, _, seed = self.console(cookie, "GET", "/__console/seed.js", raw=True)
        self.assertEqual(s, 200)
        fakes = set(JWT.findall(seed.decode()))
        self.assertEqual(len(fakes), 1, seed)
        fake = fakes.pop()
        self.assertIn("__pb_superusers__", seed.decode())

        # Server-side authentication: the dashboard's own calls work, with whatever token
        # the browser holds replaced by the gateway's.
        s, _, settings = self.console(cookie, "GET", "/api/settings", headers={"Authorization": fake})
        self.assertEqual(s, 200, settings)
        old = settings["meta"]["appName"]
        # The made-up token is not a PocketBase credential: PocketBase refuses it itself.
        s, _, b = http(self.gw.app_port("notes"), "GET", "/api/settings", f"notes.{BASE}", headers={"Authorization": fake})
        self.assertEqual(s, 401, b)
        self.assertNotIn("error", b, "PocketBase's own refusal, not the gateway's")
        # One harmless admin action through the stock API path, read back.
        s, _, b = self.console(cookie, "PATCH", "/api/settings", {"meta": {"appName": "Console proof"}})
        self.assertEqual((s, b["meta"]["appName"]), (200, "Console proof"), b)
        s, _, b = self.console(cookie, "GET", "/api/settings")
        self.assertEqual(b["meta"]["appName"], "Console proof")
        self.console(cookie, "PATCH", "/api/settings", {"meta": {"appName": old}})

        # The dashboard's own sign-in calls are answered with the made-up state.
        for path in ("/api/collections/_superusers/auth-refresh", "/api/collections/pbc_3142635823/auth-with-password"):
            s, _, b = self.console(cookie, "POST", path, {"identity": "x", "password": "y"},
                                   headers={"Authorization": "Bearer junk"})
            self.assertEqual((s, b["token"], b["record"]["id"]), (200, fake, "hostconsole0001"), (path, b))

        # Nothing the console origin returned held a JWT other than the made-up one (not
        # refreshable, not PocketBase's), the shape of a managed password (48 hex
        # characters) or the managed identity's email.
        everything = "\n".join(self.seen)
        self.assertEqual(set(JWT.findall(everything)), {fake})
        claims = json.loads(base64.urlsafe_b64decode(fake.split(".")[1] + "=="))
        self.assertEqual((claims["refreshable"], claims["id"]), (False, "hostconsole0001"), claims)
        self.assertIsNone(re.search(r"\b[0-9a-f]{48}\b", everything))
        self.assertIsNone(re.search(r"managed-[0-9a-f]{32}", everything))

        # Audit: operator and app, never a credential.
        text = self.audit("notes")
        for needle in ("console.requested", "console.opened", "actor_key_id", "host_session_id"):
            self.assertIn(needle, text)
        self.assertNotIn(fake, text)
        self.assertNotIn(sess["csrf"], text)
        self.assertNotIn(cookie.split("=", 1)[1], text)

    def test_a_console_serves_only_its_own_app_and_a_new_one_replaces_it(self):
        sess = self.sign_in()
        notes = self.open(sess, "notes")
        self.console(notes, "PATCH", "/api/settings", {"meta": {"appName": "Notes only"}})
        sibling = self.open(sess, "sibling")
        s, _, b = self.console(sibling, "GET", "/api/settings")
        self.assertEqual(s, 200)
        self.assertNotEqual(b["meta"]["appName"], "Notes only", "the sibling's console must reach the sibling's PocketBase")
        # The first console is closed, not merely hidden.
        s, _, b = self.console(notes, "GET", "/api/settings")
        self.assertEqual((s, code(b)), (401, "console_session_ended"), b)
        notes = self.open(sess, "notes")
        self.console(notes, "PATCH", "/api/settings", {"meta": {"appName": "Acme"}})

    def test_an_automatic_session_cannot_mint_a_superuser_token_or_change_the_managed_identity(self):
        sess = self.sign_in()
        cookie = self.open(sess, "notes")
        s, _, page = self.console(cookie, "GET", "/api/collections/_superusers/records")
        self.assertEqual(s, 200, page)
        managed = [r["id"] for r in page["items"] if r["email"].startswith("managed-")]
        humans = [r["id"] for r in page["items"] if not r["email"].startswith("managed-")]
        self.assertEqual((len(managed), len(humans)), (1, 1), page)
        refused = [
            ("POST", f"/api/collections/_superusers/impersonate/{humans[0]}", {"duration": 60}),
            ("POST", f"/api/collections/_superusers/impersonate/{managed[0]}", {"duration": 60}),
            ("POST", "/api/collections/_superusers/auth-with-otp", {"otpId": "x", "password": "y"}),
            ("POST", "/api/collections/_superusers/request-otp", {"email": "a@b.test"}),
            ("PATCH", f"/api/collections/_superusers/records/{managed[0]}", {"password": "x" * 12, "passwordConfirm": "x" * 12}),
            ("DELETE", f"/api/collections/_superusers/records/{managed[0]}", None),
            ("DELETE", f"/api/collections/pbc_3142635823/records/{managed[0]}", None),
            ("GET", "/api/files/token", None),
            ("POST", "/api/batch", {"requests": [{"method": "DELETE", "url": f"/api/collections/_superusers/records/{managed[0]}"}]}),
        ]
        for method, path, body in refused:
            s, _, b = self.console(cookie, method, path, body)
            self.assertEqual((s, code(b)), (403, "console_forbidden"), (method, path, b))
        # The identity is untouched: the next automatic open still works.
        self.open(sess, "notes")

    def test_no_managed_identity_falls_back_to_the_unmodified_login_behind_the_same_gate(self):
        gw = self.gw
        with gw.db() as c:
            saved = c.execute("SELECT app_id,identity,policy FROM delegated_admin WHERE app_id='sibling'").fetchone()
            c.execute("DELETE FROM delegated_admin WHERE app_id='sibling'")
        self.addCleanup(self.restore_identity, tuple(saved))
        sess = self.sign_in()
        cookie = self.open(sess, "sibling")  # asked for automatic
        s, _, page = self.console(cookie, "GET", "/_/", headers={"Sec-Fetch-Mode": "navigate"}, raw=True)
        self.assertEqual(s, 200)
        self.assertNotIn(b"__console", page, "the unmodified dashboard document carries no adapter")
        s, _, b = self.console(cookie, "GET", "/__console/seed.js", raw=True)
        self.assertEqual(s, 404)
        # Without a token the stock API refuses; the operator's own account signs in.
        s, _, b = self.console(cookie, "GET", "/api/settings")
        self.assertEqual(s, 401, b)
        s, _, auth = self.console(cookie, "POST", "/api/collections/_superusers/auth-with-password",
                                  {"identity": "admin@example.test", "password": SUPERUSER_PASSWORD})
        self.assertEqual(s, 200, auth)
        s, _, b = self.console(cookie, "GET", "/api/settings", headers={"Authorization": auth["token"]})
        self.assertEqual(s, 200, b)
        # Still behind the gate: no session, no console.
        s, _, b = self.console("", "GET", "/api/settings")
        self.assertEqual((s, code(b)), (401, "console_session_ended"))
        text = self.audit("sibling")
        self.assertIn("console.fallback", text)
        self.assertIn("no_managed_identity", text)
        self.assertNotIn(auth["token"], text)

    def restore_identity(self, row):
        with self.gw.db() as c:
            c.execute("INSERT OR REPLACE INTO delegated_admin(app_id,identity,policy) VALUES(?,?,?)", row)

    def test_a_worker_that_does_not_answer_is_abandoned_after_one_bounded_attempt(self):
        pid = worker_pid(self.gw.app_port("notes"))
        if pid is None:  # on-demand app asleep: wake it
            self.gw.host(f"notes.{BASE}", "GET", "/api/health")
            pid = wait_for(lambda: worker_pid(self.gw.app_port("notes")), 10, "worker")
        sess = self.sign_in()
        path = self.ticket(sess, "notes")
        os.kill(pid, signal.SIGSTOP)
        started = time.monotonic()
        try:
            s, hd, cookie = self.redeem(path)
        finally:
            os.kill(pid, signal.SIGCONT)
        took = time.monotonic() - started
        self.assertEqual((s, hd.get("location")), (303, "/_/"), hd)
        self.assertLess(took, 25, "the automatic attempt must be bounded")
        text = self.audit("notes")
        self.assertIn("console.fallback", text)
        self.assertTrue("login_failed" in text or "timeout" in text, text)
        # The attempt left no signed-in state behind: the unmodified document, no seed script.
        s, _, page = self.console(cookie, "GET", "/_/", headers={"Sec-Fetch-Mode": "navigate"}, raw=True)
        self.assertEqual(s, 200)
        self.assertNotIn(b"__console", page)
        self.assertEqual(self.console(cookie, "GET", "/api/settings")[0], 401)

    def test_the_manual_native_login_does_not_touch_the_managed_identity(self):
        sess = self.sign_in()
        cookie = self.open(sess, "notes", login="native")
        s, _, page = self.console(cookie, "GET", "/_/", headers={"Sec-Fetch-Mode": "navigate"}, raw=True)
        self.assertEqual(s, 200)
        self.assertNotIn(b"__console", page)
        s, _, auth = self.console(cookie, "POST", "/api/collections/_superusers/auth-with-password",
                                  {"identity": "admin@example.test", "password": SUPERUSER_PASSWORD})
        self.assertEqual(s, 200, auth)
        s, _, b = self.console(cookie, "GET", "/api/settings", headers={"Authorization": auth["token"]})
        self.assertEqual(s, 200, b)
        text = self.audit("notes")
        self.assertIn('"login": "native"', text)
        self.assertNotIn(auth["token"], text)

    def test_logout_and_host_session_expiry_close_the_console(self):
        sess = self.sign_in()
        cookie = self.open(sess, "notes")
        self.assertEqual(self.console(cookie, "GET", "/api/settings")[0], 200)
        s, _, _ = self.host_call(sess, "DELETE", "/api/v1/sessions/current")
        self.assertEqual(s, 204)
        for path in ("/api/settings", "/api/collections", "/_/"):
            s, _, b = self.console(cookie, "GET", path)
            self.assertEqual((s, code(b)), (401, "console_session_ended"), (path, b))
        # An expired host sign-in sends a page back to the dashboard sign-in, not to the console.
        sess = self.sign_in()
        cookie = self.open(sess, "notes")
        with self.gw.db() as c:
            c.execute("UPDATE sessions SET expires_at='2000-01-01T00:00:00Z'")
        s, hd, _ = self.console(cookie, "GET", "/_/", headers={"Sec-Fetch-Mode": "navigate"}, raw=True)
        self.assertEqual(s, 303, hd)
        self.assertTrue(hd["location"].startswith(f"http://{MGMT_HOST}"), hd)
        self.assertEqual(self.console(cookie, "GET", "/api/settings")[0], 401)

    def test_no_key_opens_a_console_and_public_admin_routing_is_unchanged(self):
        gw = self.gw
        # A bearer host key has no dashboard session to tie a console to.
        s, _, b = gw.api("POST", "/api/v1/apps/notes/console", {})
        self.assertEqual((s, code(b)), (403, "session_required"), b)
        # Neither does any scoped key, Full Admin included.
        for scope in ({"type": "app", "app": "notes", "permissions": {"administer_app": True}},
                      {"type": "apps", "apps": [{"app": "notes", "permissions": {"administer_app": True}}]}):
            s, _, b = gw.api("POST", "/api/v1/keys", {"name": "admin", "scope": scope})
            self.assertEqual(s, 201, b)
            s, _, r = gw.api("POST", "/api/v1/apps/notes/console", {}, key=b["token"])
            self.assertEqual((s, code(r)), (403, "forbidden_scope"), r)
        # The app's own hostnames still block the native dashboard by default (D29) and the
        # console's reserved path prefix means nothing there: it goes to PocketBase.
        s, _, b = gw.host(f"notes.{BASE}", "GET", "/_/")
        self.assertEqual((s, code(b)), (403, "admin_ui_blocked"), b)
        s, _, b = gw.host(f"notes.{BASE}", "GET", "/__console/seed.js")
        self.assertNotIn("__pb_superusers__", json.dumps(b))  # the app's own answer, not the adapter's
        # The console hostname never serves an app, whatever is asked of it.
        for path in ("/", "/api/health", "/api/v1/info"):
            s, _, b = http(gw.port, "GET", path, CONSOLE)
            self.assertEqual((s, code(b)), (401, "console_session_ended"), (path, b))

    def test_cross_site_requests_cannot_use_a_console_cookie(self):
        sess = self.sign_in()
        cookie = self.open(sess, "notes")
        for method, extra in (
            ("POST", {"Origin": "https://evil.example.test"}),
            ("POST", {"Origin": ""}),
            ("GET", {"Sec-Fetch-Site": "same-site", "Sec-Fetch-Mode": "cors"}),
        ):
            h = {"Cookie": cookie, **extra}
            if h.get("Origin") == "":
                del h["Origin"]
            s, _, b = http(self.gw.port, method, "/api/settings", CONSOLE, {} if method == "POST" else None, headers=h)
            self.assertEqual((s, code(b)), (403, "console_cross_site"), (method, extra, b))


if __name__ == "__main__":
    unittest.main()
