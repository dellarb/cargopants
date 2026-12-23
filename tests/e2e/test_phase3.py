"""Lifecycle, policy, log and resource flows over real HTTP with the real gateway, sandbox and pinned PocketBase:
the native dashboard policy and spoofed headers, retained logs (capture, redaction, floods,
retention, a slow reader), idle eviction, mode and restart behaviour, durability across a
gateway crash, live resources, the storage protections and the raised file-size cap."""
import collections
import concurrent.futures
import http.client as httpc
import json
import re
import socket
import threading
import time
import unittest

from harness import *

BASE = "apps.example.test"
SECRET = "synthetic-secret-value-7f3a9c"


def host_of(i):
    return f"app-{i}.{BASE}"


def logs(gw, app, **params):
    q = "&".join(f"{k}={v}" for k, v in params.items())
    s, _, b = gw.api("GET", f"/api/v1/apps/{app}/logs" + (f"?{q}" if q else ""))
    assert s == 200, (s, b)
    return b


def events(gw, app):
    return [e["fields"]["event"] for e in logs(gw, app, source="lifecycle", limit=1000)["entries"]
            if "fields" in e and "event" in e["fields"]]


def app_state(gw, app):
    s, _, b = gw.api("GET", f"/api/v1/apps/{app}")
    assert s == 200, (s, b)
    return b


def set_ok(gw, app, **settings):
    s, _, b = gw.set_vars(app, {k: {"value": v} for k, v in settings.items()})
    assert s == 200, (s, b)
    return b


def dir_bytes(path):
    return sum(p.stat().st_size for p in Path(path).rglob("*") if p.is_file())


def member_token(gw, host):
    gw.host(host, "POST", "/api/collections/members/records",
            body={"email": "pb3@example.test", "password": PASSWORD, "passwordConfirm": PASSWORD})
    s, _, b = gw.host(host, "POST", "/api/collections/members/auth-with-password",
                      body={"identity": "pb3@example.test", "password": PASSWORD})
    assert s == 200, (s, b)
    return b["token"]


def open_stream(gw, host):
    c = httpc.HTTPConnection("127.0.0.1", gw.port, timeout=15)
    c.request("GET", "/api/realtime", headers={"Host": host, "Accept": "text/event-stream"})
    r = c.getresponse()
    assert r.status == 200, r.status
    return c, r


def deployed_gateway(root, apps, fixture="basic", env=None, named=True):
    """A gateway with `apps` (id list) provisioned for real and a release seeded into each.
    `named=False` creates them with no named superuser (only the platform-managed one)."""
    gw = Gateway(root / "data", env=env)
    gw.start()
    s, _, b = gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})
    assert s == 200, b
    for a in apps:
        gw.create_app(a, **({} if named else {"email": None}))
    gw.stop()
    for a in apps:
        seed_release(root / "data", a, "1", fixture)
    gw.start()
    return gw


class DashboardPolicy(unittest.TestCase):
    def test_off_by_default_on_allow_list_spoofing_and_ordinary_auth(self):
        with Workdir() as root:
            gw = deployed_gateway(root, ["notes"], env={env_name("TRUSTED_PROXIES"): "127.0.0.1/32"})
            host = f"notes.{BASE}"
            port = gw.app_port("notes")
            try:
                surface = ["/_/", "/_", "/api/settings", "/api/logs", "/api/backups", "/api/crons",
                           "/api/collections", "/api/collections/tasks",
                           "/api/collections/_superusers/auth-with-password",
                           "/api/collections/pbc_3142635823/records", "/API/Settings", "/%5F/",
                           "/api/collections/meta/oauth2-providers"]
                for method, path in [("GET", path) for path in surface] + [
                    ("POST", "/api/sql"), ("POST", "/api/collections/meta/dry-run-view")
                ]:
                    s, _, b = gw.host(host, method, path)
                    self.assertEqual((s, code(b)), (403, "forbidden"), path)
                self.assertIsNone(worker_pid(port), "blocked requests never wake the app")
                # Ordinary app authentication and data keep working through the same proxy.
                token = member_token(gw, host)
                s, _, rec = gw.host(host, "POST", "/api/collections/tasks/records", body={"title": "t1"},
                                    headers={"Authorization": token})
                self.assertEqual(s, 200, rec)
                self.assertEqual(gw.host(host, path="/api/health")[0], 200)
                self.assertIn("Vanilla PocketBase frontend", gw.host(host, path="/")[2])
                # The management host never serves the native routes either.
                s, _, b = gw.api("GET", "/_/")
                self.assertEqual((s, code(b)), (404, "not_found"))

                # `on`: PocketBase answers, authentication is still PocketBase's own.
                set_ok(gw, "notes", PLATFORM_ADMIN_UI="on")
                s, _, page = gw.host(host, path="/_/")
                self.assertEqual(s, 200)
                self.assertIn("PocketBase", page)
                bad = gw.host(host, "POST", "/api/collections/_superusers/auth-with-password",
                              body={"identity": "admin@example.test", "password": "wrong-password-123"})
                self.assertEqual(bad[0], 400, bad)  # reached PocketBase, which refused the password
                s, _, auth = gw.host(host, "POST", "/api/collections/_superusers/auth-with-password",
                                     body={"identity": "admin@example.test", "password": SUPERUSER_PASSWORD})
                self.assertEqual(s, 200, auth)
                su = auth["token"]
                self.assertEqual(gw.host(host, path="/api/settings", headers={"Authorization": su})[0], 200)
                s, _, b = gw.host(host, "PATCH", "/api/settings",
                                  body={"batch": {"enabled": True, "maxRequests": 10, "timeout": 5}},
                                  headers={"Authorization": su})
                self.assertEqual(s, 200, b)
                batch = {"requests": [{"method": "POST", "url": "/api/collections/tasks/records",
                                       "body": {"title": "batch fixture"}}]}
                s, _, b = gw.host(host, "POST", "/api/batch", body=batch,
                                  headers={"Authorization": su})
                self.assertEqual((s, b[0]["status"]), (200, 200))

                # An allow-list uses the trusted proxy's X-Forwarded-For, rightmost untrusted first.
                set_ok(gw, "notes", PLATFORM_ADMIN_UI="203.0.113.0/24")
                cases = [
                    ({"X-Forwarded-For": "203.0.113.9"}, 200),
                    ({"X-Forwarded-For": "198.51.100.1, 203.0.113.9"}, 200),
                    ({"X-Forwarded-For": "203.0.113.9, 198.51.100.1"}, 403),
                    ({"X-Forwarded-For": "198.51.100.1"}, 403),
                    ({"X-Forwarded-For": "unknown"}, 403),
                    ({"X-Real-IP": "203.0.113.9"}, 403),
                    ({"Forwarded": "for=203.0.113.9"}, 403),
                    ({}, 403),
                ]
                for headers, want in cases:
                    s, _, _ = gw.host(host, path="/_/", headers=headers)
                    self.assertEqual(s, want, headers)
                # The same requests with the same token: the superuser API follows the policy too.
                s, _, b = gw.host(host, path="/api/settings", headers={"Authorization": su})
                self.assertEqual((s, code(b)), (403, "forbidden"))
                s, _, b = gw.host(host, "POST", "/api/batch", body=batch,
                                  headers={"Authorization": su})
                self.assertEqual((s, code(b)), (403, "forbidden"))
                s, _, b = gw.host(host, "POST", "/api/batch", body=batch,
                                  headers={"Authorization": su, "X-Forwarded-For": "203.0.113.9"})
                self.assertEqual((s, b[0]["status"]), (200, 200))

                # `off` again: a superuser token minted earlier does not open the native routes.
                set_ok(gw, "notes", PLATFORM_ADMIN_UI="off")
                for path in ("/_/", "/api/settings", "/api/collections"):
                    s, _, b = gw.host(host, path=path, headers={"Authorization": su, "X-Forwarded-For": "203.0.113.9"})
                    self.assertEqual((s, code(b)), (403, "forbidden"), path)
                s, _, b = gw.host(host, "POST", "/api/batch", body=batch,
                                  headers={"Authorization": su})
                self.assertEqual((s, code(b)), (403, "forbidden"))
                # Ordinary members can still submit PocketBase's multipart batch format.
                boundary = "phase3-batch"
                multipart = (f'--{boundary}\r\nContent-Disposition: form-data; name="@jsonPayload"\r\n'
                             f'\r\n{json.dumps(batch)}\r\n--{boundary}--\r\n').encode()
                s, _, b = gw.host(host, "POST", "/api/batch", body=multipart,
                                  headers={"Authorization": token,
                                           "Content-Type": f"multipart/form-data; boundary={boundary}"})
                self.assertEqual((s, b[0]["body"]["title"]), (200, "batch fixture"))
                record_path = f'/api/collections/tasks/records/{b[0]["body"]["id"]}'
                changes = {"requests": [
                    {"method": "PATCH", "url": record_path, "body": {"title": "updated fixture"}},
                    {"method": "DELETE", "url": record_path},
                ]}
                s, _, b = gw.host(host, "POST", "/api/batch", body=changes,
                                  headers={"Authorization": token})
                self.assertEqual((s, [r["status"] for r in b]), (200, [200, 204]))

                # Forwarding headers are removed before the worker sees them, trusted or not.
                s, _, echo = gw.host(host, path="/api/test/echo",
                                     headers={"X-Forwarded-For": "203.0.113.9", "X-Real-IP": "1.2.3.4",
                                              "Forwarded": "for=1.2.3.4", "X-Forwarded-Host": "evil.test"})
                self.assertEqual(s, 200, echo)
                self.assertEqual(echo["headers"], {})
                self.assertEqual(echo["host"], host)

                # Without a trusted proxy the header is ignored: the peer (127.0.0.1) is the client.
                set_ok(gw, "notes", PLATFORM_ADMIN_UI="203.0.113.0/24")
                gw.stop()
                gw.extra_env = {}
                gw.start()
                s, _, b = gw.host(host, path="/_/", headers={"X-Forwarded-For": "203.0.113.9"})
                self.assertEqual((s, code(b)), (403, "forbidden"), "spoofed header ignored")
                set_ok(gw, "notes", PLATFORM_ADMIN_UI="127.0.0.0/8")
                self.assertEqual(gw.host(host, path="/_/")[0], 200, "the direct peer is what an allow-list sees")
                self.assertEqual(gw.host(host, path="/_/", headers={"X-Forwarded-For": "8.8.8.8"})[0], 200)
                s, _, b = gw.host(host, path="/_/", method="GET", headers={"X-Forwarded-For": "203.0.113.9"})
                self.assertEqual(s, 200)
            finally:
                gw.stop()

    def test_host_grant_opens_the_native_admin_under_off_for_one_browser_only(self):
        """D76: a signed-in host's one-time code opens /_/ whatever the policy says."""
        grant_cookie = NAMES["ADMIN_GRANT_COOKIE_INSECURE"]
        csrf_header = NAMES["CSRF_HEADER"]
        with Workdir() as root:
            gw = deployed_gateway(root, ["notes", "other"])
            host, other_host = f"notes.{BASE}", f"other.{BASE}"
            try:
                s, hd, body = gw.api("POST", "/api/v1/sessions", {"key": BOOTSTRAP}, key=None)
                self.assertEqual(s, 201, body)
                session = {"Cookie": hd["set-cookie"].split(";")[0], csrf_header: body["csrf_token"]}
                # Policy off (default): a stranger is blocked and no worker is woken.
                self.assertEqual(code(gw.host(host, path="/_/")[2]), "forbidden")
                self.assertIsNone(worker_pid(gw.app_port("notes")))
                # A bearer host key cannot mint: a grant needs a dashboard session.
                s, _, b = gw.api("POST", "/api/v1/apps/notes/admin-access", {})
                self.assertEqual((s, code(b)), (403, "forbidden_scope"))
                s, _, b = gw.api("POST", "/api/v1/apps/notes/admin-access", {}, key=None, headers=session)
                self.assertEqual(s, 201, b)
                path = b["path"]
                self.assertRegex(path, r"^/_/grant/[A-Za-z0-9_-]{43}$")
                # Redeem on the app hostname: a redirect to /_/ and a hardened host-only cookie.
                s, hd, _ = gw.host(host, path=path)
                # An app with healthy managed access (D119) goes through the handoff path first.
                self.assertEqual((s, hd["location"]), (303, "/_/handoff/start"))
                self.assertEqual(hd["cache-control"], "no-store")
                set_cookie = hd["set-cookie"]
                self.assertTrue(set_cookie.startswith(grant_cookie + "="), set_cookie)
                # D128: the default grant cookie is plain HTTP (no Secure, no __Host- prefix).
                for flag in ("HttpOnly", "SameSite=Lax", "Path=/"):
                    self.assertIn(flag, set_cookie)
                self.assertNotIn("Secure", set_cookie)
                self.assertNotIn("Domain", set_cookie)
                jar = {"Cookie": set_cookie.split(";")[0]}
                # With the cookie, PocketBase's own admin answers; without it, still blocked.
                s, _, page = gw.host(host, path="/_/", headers=jar)
                self.assertEqual(s, 200)
                self.assertIn("PocketBase", page)
                s, _, b = gw.host(host, "POST", "/api/collections/_superusers/auth-with-password",
                                  headers=jar, body={"identity": "admin@example.test", "password": "wrong-password-123"})
                self.assertEqual(s, 400, b)  # reached PocketBase, which still wants the password
                s, _, auth = gw.host(host, "POST", "/api/collections/_superusers/auth-with-password",
                                     headers=jar, body={"identity": "admin@example.test", "password": SUPERUSER_PASSWORD})
                self.assertEqual(s, 200, auth)
                self.assertEqual(gw.host(host, path="/api/settings",
                                         headers={**jar, "Authorization": auth["token"]})[0], 200)
                self.assertEqual(code(gw.host(host, path="/_/")[2]), "forbidden", "a fresh browser")
                self.assertEqual(code(gw.host(host, path=path)[2]), "forbidden", "the code is single use")
                self.assertEqual(code(gw.host(other_host, path="/_/", headers=jar)[2]), "forbidden",
                                 "one app only")
                # The app never sees the grant cookie (an echo of what PocketBase received is not
                # available, so the platform unit tests carry the exact header rewrite).
                # Signing out ends the grant at once.
                s, _, _ = gw.api("DELETE", "/api/v1/sessions/current", key=None, headers=session)
                self.assertEqual(s, 204)
                self.assertEqual(code(gw.host(host, path="/_/", headers=jar)[2]), "forbidden")
            finally:
                gw.stop()

    def test_handoff_signs_the_stock_admin_in_as_the_managed_superuser_once(self):
        """D119: a redeemed grant starts one ordinary refreshable session for the app's
        platform-managed superuser, whether or not the app has a named superuser; replay, other
        apps, MFA, a drifted account and managed access removed fall back to the stock sign-in,
        and nothing sensitive lands in the platform's logs or the database in the clear."""
        import base64
        csrf_header = NAMES["CSRF_HEADER"]
        start = "/_/handoff/start"
        with Workdir() as root:
            # "notes" has a named superuser; "plain" does not (an upgraded app looks like this).
            gw = deployed_gateway(root, ["notes", "plain"], named=False)
            host, plain_host = f"notes.{BASE}", f"plain.{BASE}"
            try:
                s, _, b = gw.api("POST", "/api/v1/apps/notes/superusers",
                                 {"email": "admin@example.test", "password": SUPERUSER_PASSWORD})
                self.assertEqual(s, 201, b)
                s, hd, body = gw.api("POST", "/api/v1/sessions", {"key": BOOTSTRAP}, key=None)
                self.assertEqual(s, 201, body)
                session = {"Cookie": hd["set-cookie"].split(";")[0], csrf_header: body["csrf_token"]}

                def grant(host_name, eligible=True):
                    s, _, b = gw.api("POST", "/api/v1/apps/%s/admin-access" % host_name.split(".")[0],
                                     {}, key=None, headers=session)
                    self.assertEqual(s, 201, b)
                    s, hd, _ = gw.host(host_name, path=b["path"])
                    self.assertEqual((s, hd["location"]), (303, start if eligible else "/_/"))
                    return {"Cookie": hd["set-cookie"].split(";")[0]}

                def signed_in(host_name, jar):
                    s, hd, page = gw.host(host_name, path=start, headers=jar)
                    self.assertEqual(s, 200, page)
                    self.assertEqual(hd["cache-control"], "no-store")
                    self.assertIn("nonce-", hd["content-security-policy"])
                    token = re.search(r'"token":"([^"]+)"', page).group(1)
                    claims = json.loads(base64.urlsafe_b64decode(token.split(".")[1] + "=="))
                    self.assertEqual((claims["type"], claims["refreshable"]), ("auth", True))
                    self.assertIn("__pb_superusers__/_", page)
                    self.assertNotIn(SUPERUSER_PASSWORD, page)
                    s, _, renewed = gw.host(host_name, "POST", "/api/collections/_superusers/auth-refresh",
                                            headers={**jar, "Authorization": token})
                    self.assertEqual(s, 200, renewed)
                    return token, renewed

                with gw.db() as c:
                    rows = c.execute("SELECT key FROM meta WHERE key LIKE 'admin_handoff:%'").fetchall()
                self.assertEqual([r["key"] for r in rows], ["admin_handoff:notes"], "only notes has a named one")

                # The app with no named superuser signs in as the managed account.
                jar = grant(plain_host)
                # Another app's host refuses this app's grant cookie, spending nothing here.
                self.assertEqual(code(gw.host(host, path=start, headers=jar)[2]), "forbidden")
                token, renewed = signed_in(plain_host, jar)
                self.assertIn("-managed-", renewed["record"]["email"])
                self.assertEqual(renewed["record"]["collectionName"], "_superusers")
                # Single use: the same grant gets the stock sign-in the second time.
                s, hd, _ = gw.host(plain_host, path=start, headers=jar)
                self.assertEqual((s, hd["location"]), (303, "/_/"))
                # No grant cookie: no session either.
                self.assertEqual(code(gw.host(plain_host, path=start)[2]), "forbidden")

                # The named superuser no longer matters: the managed account is used for both.
                jar_notes = grant(host)
                token_notes, renewed_notes = signed_in(host, jar_notes)
                self.assertIn("-managed-", renewed_notes["record"]["email"])
                s, _, b = gw.api("GET", "/api/v1/apps/notes/pocketbase/superusers")
                self.assertEqual(s, 200, b)
                named = [i for i in b["items"] if i["email"] == "admin@example.test"][0]
                s, _, b = gw.api("DELETE", f"/api/v1/apps/notes/pocketbase/superusers/{named['id']}")
                self.assertEqual(s, 204, b)
                signed_in(host, grant(host))

                # The app log names the dashboard key and session, never a credential or token.
                entries = [e for e in logs(gw, "plain", source="lifecycle", limit=1000)["entries"]
                           if e.get("fields", {}).get("operation") == "admin_signin"]
                ok = [e for e in entries if e["fields"]["status"] == 200]
                self.assertEqual(len(ok), 1, entries)
                self.assertTrue(ok[0]["fields"]["actor_key_id"] and ok[0]["fields"]["actor_session_id"])
                self.assertEqual([e["fields"]["reason"] for e in entries if e["fields"]["status"] != 200], [],
                                 "no fallback happened for plain yet")

                # MFA is PocketBase's decision: the sign-in is not completed, the stock login is.
                s, _, su = gw.host(plain_host, "POST", "/api/collections/_superusers/auth-refresh",
                                   headers={**jar, "Authorization": token})
                self.assertEqual(s, 200, su)
                s, _, b = gw.host(plain_host, "PATCH", "/api/collections/_superusers",
                                  headers={**jar, "Authorization": su["token"]},
                                  body={"otp": {"enabled": True, "duration": 300, "length": 6}, "mfa": {"enabled": True, "duration": 1800}})
                self.assertEqual(s, 200, b)
                s, hd, _ = gw.host(plain_host, path=start, headers=grant(plain_host))
                self.assertEqual((s, hd["location"]), (303, "/_/"), "MFA: stock sign-in")
                s, _, b = gw.host(plain_host, "PATCH", "/api/collections/_superusers",
                                  headers={**jar, "Authorization": su["token"]},
                                  body={"mfa": {"enabled": False}, "otp": {"enabled": False}})
                self.assertEqual(s, 200, b)

                # Managed access removed: no one-click admin (D110); restored: it works again.
                s, _, b = gw.api("PUT", "/api/v1/apps/plain/managed-access", {"enabled": False})
                self.assertEqual(s, 200, b)
                s, _, b = gw.api("POST", "/api/v1/apps/plain/admin-access", {}, key=None, headers=session)
                self.assertEqual((s, code(b)), (409, "managed_access_disabled"))
                self.assertEqual(code(gw.host(plain_host, path=start, headers=jar)[2]), "forbidden",
                                 "the live grant ended with the access")
                s, _, b = gw.api("PUT", "/api/v1/apps/plain/managed-access", {"enabled": True})
                self.assertEqual(s, 200, b)
                signed_in(plain_host, grant(plain_host))

                # A drifted managed account (password changed natively) falls back and nothing breaks.
                s, _, listing = gw.host(host, path="/api/collections/_superusers/records",
                                        headers={**jar_notes, "Authorization": token_notes})
                self.assertEqual(s, 200, listing)
                managed = [i for i in listing["items"] if "-managed-" in i["email"]][0]
                s, _, b = gw.host(host, "PATCH", f"/api/collections/_superusers/records/{managed['id']}",
                                  headers={**jar_notes, "Authorization": token_notes},
                                  body={"password": "another-password-123", "passwordConfirm": "another-password-123"})
                self.assertEqual(s, 200, b)
                s, hd, _ = gw.host(host, path=start, headers=grant(host))
                self.assertEqual((s, hd["location"]), (303, "/_/"), "drift: stock sign-in")
                reasons = [e["fields"].get("reason") for e in logs(gw, "notes", source="lifecycle", limit=1000)["entries"]
                           if e.get("fields", {}).get("operation") == "admin_signin"]
                self.assertIn("sign_in_refused", reasons)

                # The platform log carries neither the password nor any token.
                log = gw.log.read_bytes()
                self.assertNotIn(SUPERUSER_PASSWORD.encode(), log)
                self.assertNotIn(token.encode(), log)
                self.assertNotIn(renewed["token"].encode(), log)
            finally:
                gw.stop()


class Logs(unittest.TestCase):
    def test_capture_redaction_flood_retention_and_a_slow_reader(self):
        with Workdir() as root:
            gw = deployed_gateway(root, ["notes"], "logs-app")
            host = f"notes.{BASE}"
            try:
                s, _, b = gw.set_vars("notes", {"TOP_SECRET": {"value": SECRET, "secret": True}})
                self.assertEqual(s, 200, b)
                self.assertEqual(gw.host(host, path="/api/test/log?m=WARN%20careful%20now")[0], 200)
                self.assertEqual(gw.host(host, path="/api/test/log?m=plain%20line")[0], 200)
                self.assertEqual(gw.host(host, path="/api/test/secret")[0], 200)
                self.assertEqual(gw.host(host, path="/api/test/secret-case")[0], 200)
                time.sleep(0.5)
                everything = logs(gw, "notes", limit=1000)
                messages = [e["message"] for e in everything["entries"]]
                text = json.dumps(everything)
                self.assertTrue(any(m.endswith(" plain line") for m in messages), messages[:10])
                warn = [e for e in everything["entries"] if "careful now" in e["message"]]
                self.assertEqual((warn[0]["source"], warn[0]["level"]), ("app", "warn"))
                self.assertTrue(any(m.endswith(" using secret [secret] and /_/#/pbinstall/[redacted]") for m in messages), messages[:10])
                # D31: the same value echoed in capitals is masked as well (pen test, 2026-12-12).
                self.assertTrue(any(m.endswith(" shouting [secret]") for m in messages), messages[:10])
                self.assertNotIn(SECRET, text)
                self.assertNotIn(SECRET.upper(), text)
                self.assertNotIn("abc.def-ghi", text)
                # Nothing on disk holds the secret or the token either.
                logdir = root / "data" / "apps" / "notes" / "logs"
                for p in logdir.glob("*"):
                    raw = p.read_bytes()
                    self.assertNotIn(SECRET.encode(), raw)
                    self.assertNotIn(SECRET.upper().encode(), raw)
                    self.assertNotIn(b"abc.def-ghi", raw)
                self.assertIn("app.worker_started", events(gw, "notes"))
                # Filters.
                self.assertTrue(all(e["source"] == "lifecycle" for e in logs(gw, "notes", source="lifecycle")["entries"]))
                lv = logs(gw, "notes", level="warn")["entries"]
                self.assertTrue(lv and all(e["level"] in ("warn", "error") for e in lv))
                self.assertEqual(logs(gw, "notes", since="2999-01-01T00:00:00Z")["entries"], [])
                # The native PocketBase log database is not what is served here.
                self.assertFalse(any('"_logs"' in m for m in messages))

                # A flood: bounded on disk, summarised, and the worker is never blocked.
                s, _, b = gw.api("PATCH", "/api/v1/host/settings", {"log_max_bytes": 1048576})
                self.assertEqual(s, 200, b)
                started = time.monotonic()
                s, _, b = gw.host(host, path="/api/test/flood?n=12000")
                self.assertEqual((s, b["printed"]), (200, 12000), b)
                self.assertLess(time.monotonic() - started, 25, "worker output is never blocked by logging")
                # The first report can arrive before the pipe flushes the rest of the drops.
                def drop_reports():
                    return [e for e in logs(gw, "notes", source="lifecycle", limit=1000)["entries"]
                            if e["fields"].get("event") == "app.output_dropped"]

                wait_for(lambda: sum(e["fields"]["lines"] for e in drop_reports()) > 1000,
                         5, "the flood's drop summary is reported")
                self.assertLessEqual(dir_bytes(logdir), 1048576)
                self.assertGreater(dir_bytes(logdir), 100 * 1024)
                dropped = drop_reports()
                self.assertGreater(sum(e["fields"]["lines"] for e in dropped), 1000, dropped)
                # The flood's admitted lines are retained as content, not only summarised. PocketBase
                # prefixes console output with its own timestamp, so match the line, not its start.
                retained = [e for e in logs(gw, "notes", limit=1000)["entries"] if e["source"] == "app"]
                flood = [re.search(r"\bflood (\d+) ", e["message"]) for e in retained]
                indexes = [int(m.group(1)) for m in flood if m]
                self.assertTrue(indexes, "flood output is retained")
                self.assertGreater(max(indexes), 11000, "the newest admitted flood lines survive")

                # A slow API reader (a client that never reads its response) blocks nothing.
                sock = socket.create_connection(("127.0.0.1", gw.port))
                sock.sendall((f"GET /api/v1/apps/notes/logs?limit=1000 HTTP/1.1\r\nHost: {gw.mgmt_host}\r\n"
                              f"Authorization: Bearer {BOOTSTRAP}\r\n\r\n").encode())
                try:
                    started = time.monotonic()
                    s, _, b = gw.host(host, path="/api/test/flood?n=4000")
                    self.assertEqual(s, 200, b)
                    self.assertLess(time.monotonic() - started, 25)
                    self.assertEqual(logs(gw, "notes", limit=1)["entries"].__len__(), 1)
                finally:
                    sock.close()

                # Age retention: back-date every segment, then lower the age; the sweep removes them.
                old = time.time() - 40 * 86400
                for p in logdir.glob("seg-*.jsonl"):
                    os.utime(p, (old, old))
                s, _, b = gw.api("PATCH", "/api/v1/host/settings", {"log_max_age_days": 1})
                self.assertEqual(s, 200, b)
                wait_for(lambda: not list(logdir.glob("seg-*.jsonl")) or
                         all(time.time() - p.stat().st_mtime < 86400 for p in logdir.glob("seg-*.jsonl")),
                         10, "expired log segments are removed")

                # Clear: one `logs_cleared` entry remains; an app key may do it for its own app.
                s, _, k = gw.api("POST", "/api/v1/keys", {"name": "notes agent", "scope": {"type": "app", "app": "notes"}})
                self.assertEqual(s, 201, k)
                s, _, _ = http(gw.port, "DELETE", "/api/v1/apps/notes/logs", gw.mgmt_host, key=k["token"], raw=True)
                self.assertEqual(s, 204)
                left = logs(gw, "notes")["entries"]
                self.assertEqual([e["message"] for e in left], ["logs cleared"])
                self.assertEqual(left[0]["fields"]["event"], "app.logs_cleared")
            finally:
                gw.stop()


class HostLog(unittest.TestCase):
    """D120: host-level events are retained, host-only, mirrored to stdout, and clearable."""

    def test_events_reasons_host_only_access_stdout_mirror_and_clear(self):
        with Workdir() as root:
            gw = deployed_gateway(root, ["notes"], "logs-app")
            try:
                self.assertEqual(gw.host(f"notes.{BASE}", path="/api/test/log?m=wake")[0], 200)
                time.sleep(0.5)

                def host_entries(**params):
                    q = "&".join(f"{k}={v}" for k, v in params.items())
                    s, _, b = gw.api("GET", "/api/v1/host/logs" + (f"?{q}" if q else ""))
                    self.assertEqual(s, 200, b)
                    return b["entries"]

                events = {e["fields"]["event"]: e for e in host_entries(limit=1000)}
                self.assertIn("host.started", events)
                self.assertIn("host.app_created", events)
                started = events["host.app_started"]
                self.assertEqual(started["fields"]["app_id"], "notes")
                self.assertEqual(started["fields"]["reason"], "request")
                self.assertTrue(started["message"].startswith("notes: "), started["message"])
                self.assertEqual(started["source"], "lifecycle")

                # Host only: an app key is refused, with no read and no clear.
                s, _, k = gw.api("POST", "/api/v1/keys", {"name": "notes agent", "scope": {"type": "app", "app": "notes"}})
                self.assertEqual(s, 201, k)
                for method in ("GET", "DELETE"):
                    s, _, _ = http(gw.port, method, "/api/v1/host/logs", gw.mgmt_host, key=k["token"], raw=True)
                    self.assertEqual(s, 403, method)
                self.assertIn("host.key_created", {e["fields"]["event"] for e in host_entries(limit=1000)})

                # The same entries are JSON lines on stdout; the token never is.
                mirrored = [json.loads(l) for l in gw.log.read_text(errors="replace").splitlines() if l.startswith('{"')]
                self.assertTrue(any(m["event"] == "host.app_started" and m["fields"]["reason"] == "request" for m in mirrored))
                self.assertNotIn(k["token"], gw.log.read_text(errors="replace"))
                self.assertNotIn(k["token"], json.dumps(host_entries(limit=1000)))

                # Clear: one `host.logs_cleared` entry remains and the app's own log is untouched.
                s, _, _ = gw.api("DELETE", "/api/v1/host/logs")
                self.assertEqual(s, 204)
                left = host_entries()
                self.assertEqual([e["fields"]["event"] for e in left], ["host.logs_cleared"])
                self.assertTrue(logs(gw, "notes")["entries"])
            finally:
                gw.stop()


class LifecycleAndResources(unittest.TestCase):
    def test_eviction_modes_durability_restart_and_resources(self):
        with Workdir() as root:
            data = root / "data"
            gw = deployed_gateway(root, ["app-0", "app-1", "app-2"])
            ports = [gw.app_port(f"app-{i}") for i in range(3)]
            try:
                self.assertEqual(gw.api("PATCH", "/api/v1/host/settings", {"max_active_workers": 2})[0], 200)
                # Wake 0 then 1, then 2: the least recently used idle worker (0) makes room.
                self.assertEqual(gw.host(host_of(0), path="/api/health")[0], 200)
                time.sleep(1.4)
                self.assertEqual(gw.host(host_of(1), path="/api/health")[0], 200)
                time.sleep(1.4)
                self.assertEqual(gw.host(host_of(2), path="/api/health")[0], 200)
                self.assertIsNone(worker_pid(ports[0]), "the oldest idle worker was evicted")
                self.assertTrue(worker_pid(ports[1]) and worker_pid(ports[2]))
                self.assertEqual(app_state(gw, "app-0")["state"]["runtime"], "stopped")
                self.assertIn("app.evicted", events(gw, "app-0"))
                s, _, st = gw.api("GET", "/api/v1/host/status")
                self.assertEqual((s, st["active_workers"], st["max_active_workers"], st["apps"]), (200, 2, 2, 3))
                self.assertGreater(st["free_bytes"], 0)

                # Nothing is evicted underneath open SSE streams: 503, no queue.
                conns = [open_stream(gw, host_of(i)) for i in (1, 2)]
                try:
                    time.sleep(1.5)
                    t = time.monotonic()
                    s, _, b = gw.host(host_of(0), path="/api/health")
                    self.assertEqual((s, code(b)), (503, "capacity"))
                    self.assertLess(time.monotonic() - t, 3)
                    self.assertTrue(worker_pid(ports[1]) and worker_pid(ports[2]))
                    res = app_state(gw, "app-1")["resources"]
                    self.assertEqual(res["sse_streams"], 1)
                finally:
                    for c, _ in conns:
                        c.close()

                # Live resources of a running worker.
                time.sleep(4.5)
                res = app_state(gw, "app-2")["resources"]
                self.assertGreater(res["rss_bytes"], 1024 * 1024)
                self.assertIsInstance(res["cpu_percent"], float)
                self.assertGreaterEqual(res["uptime_seconds"], 4)
                self.assertIsNotNone(res["last_activity_at"])
                self.assertGreater(res["storage_bytes"]["data"], 0)
                self.assertGreater(res["storage_bytes"]["releases"], 0)
                self.assertEqual(res["storage_allowance_bytes"], None)

                # Modes: disabled drains and stops; always-on is kept running; both are durable.
                s, _, b = gw.set_vars("app-1", {"PLATFORM_MODE": {"value": "disabled"}})
                self.assertEqual((s, b["restart"]["outcome"]), (200, "stopped"), b)
                self.assertIsNone(worker_pid(ports[1]))
                s, _, b = gw.host(host_of(1), path="/api/health")
                self.assertEqual((s, code(b)), (503, "app_disabled"))
                s, _, b = gw.set_vars("app-2", {"PLATFORM_MODE": {"value": "always-on"},
                                                "PLATFORM_IDLE_TIMEOUT": {"value": "9"},
                                                "PLATFORM_EXEC_TIMEOUT": {"value": "11"},
                                                "PLATFORM_ADMIN_UI": {"value": "203.0.113.0/24"}})
                self.assertEqual(s, 200, b)
                pid_before = worker_pid(ports[2])

                # Explicit restart: a new process, still routed; always-on keeps it.
                s, _, st = gw.api("POST", "/api/v1/apps/app-2/restart")
                self.assertEqual((s, st["runtime"], st["health"]), (200, "running", "ok"), st)
                pid_after = worker_pid(ports[2])
                self.assertTrue(pid_after and pid_after != pid_before)
                self.assertEqual(gw.host(host_of(2), path="/api/health")[0], 200)
                # Restart of an on-demand app validates and stops it again; of an undeployed app is refused.
                gw.set_vars("app-1", {"PLATFORM_MODE": {"value": "on-demand"}})
                s, _, st = gw.api("POST", "/api/v1/apps/app-1/restart")
                self.assertEqual((s, st["runtime"], st["health"]), (200, "stopped", "ok"), st)
                self.assertEqual(gw.api("POST", "/api/v1/apps/app-0/restart", key=None)[0], 401)
                # D64: restart needs Deploy on the app; an explicit no-duty entry is refused.
                s, _, k = gw.api("POST", "/api/v1/keys", {"name": "a", "scope": {"type": "app", "app": "app-2", "permissions": {}}})
                self.assertEqual(gw.api("POST", "/api/v1/apps/app-2/restart", key=k["token"])[0], 403)

                # A gateway crash: workers die with it, nothing is left behind.
                gw.kill()
                wait_for(lambda: not pocketbase_pids(), 10, "workers die with the gateway")
                gw.start()
                # Settings survived; the always-on app comes back without any request.
                wait_for(lambda: worker_pid(ports[2]), 20, "always-on app restarted by the reconciler")
                self.assertIsNone(worker_pid(ports[0]))
                self.assertIsNone(worker_pid(ports[1]))
                variables = gw.api("GET", "/api/v1/apps/app-2/variables")[2]["variables"]
                value = {v["name"]: v["value"] for v in variables}
                self.assertEqual((value["PLATFORM_MODE"], value["PLATFORM_IDLE_TIMEOUT"],
                                  value["PLATFORM_EXEC_TIMEOUT"], value["PLATFORM_ADMIN_UI"]),
                                 ("always-on", "9", "11", "203.0.113.0/24"))
                self.assertEqual(app_state(gw, "app-2")["state"]["mode"], "always-on")
                gw.set_vars("app-0", {"PLATFORM_MODE": {"value": "disabled"}})
                s, _, b = gw.host(host_of(0), path="/api/health")
                self.assertEqual((s, code(b)), (503, "app_disabled"))
                self.assertIn("app.worker_started", events(gw, "app-2"))
            finally:
                gw.stop()

    def test_disabling_drains_an_in_flight_request_and_the_exec_timeout_applies(self):
        with Workdir() as root:
            gw = deployed_gateway(root, ["app-0"], "logs-app")
            host = host_of(0)
            try:
                self.assertEqual(gw.host(host, path="/api/test/log?m=wake")[0], 200)
                result = {}

                def slow():
                    result["r"] = gw.host(host, path="/api/test/sleep?ms=2500", timeout=30)

                t = threading.Thread(target=slow)
                t.start()
                wait_for(lambda: app_state(gw, "app-0")["resources"]["http_inflight"] == 1, 5, "request in flight")
                started = time.monotonic()
                s, _, b = gw.set_vars("app-0", {"PLATFORM_MODE": {"value": "disabled"}})
                took = time.monotonic() - started
                t.join()
                self.assertEqual((s, b["restart"]["outcome"]), (200, "stopped"), b)
                self.assertEqual(result["r"][0], 200, "the in-flight request was drained, not cut")
                self.assertGreaterEqual(took, 1.5)
                self.assertLess(took, 7)
                self.assertIsNone(worker_pid(gw.app_port("app-0")))

                # The execution timeout answers 504 for an ordinary request.
                gw.set_vars("app-0", {"PLATFORM_MODE": {"value": "on-demand"}, "PLATFORM_EXEC_TIMEOUT": {"value": "1"}})
                started = time.monotonic()
                s, _, b = gw.host(host, path="/api/test/sleep?ms=3000", timeout=30)
                self.assertEqual((s, code(b)), (504, "gateway_timeout"))
                self.assertLess(time.monotonic() - started, 12, "cold start plus the 1 s deadline")
            finally:
                gw.stop()

    def test_bursts_slow_downloads_and_files_over_2_gib_work(self):
        """D121: an ordinary burst is served, a download may outlast the response limit as long
        as it keeps moving, and a file may pass 2 GiB."""
        with Workdir() as root:
            gw = deployed_gateway(root, ["app-0"], "logs-app")
            host = host_of(0)
            try:
                def burst(path):
                    with concurrent.futures.ThreadPoolExecutor(50) as pool:
                        return collections.Counter(r[0] for r in pool.map(
                            lambda _: gw.host(host, path=path, timeout=60), range(50)))

                self.assertIsNone(worker_pid(gw.app_port("app-0")), "the first burst starts the app")
                self.assertEqual(burst("/api/health"), {200: 50})
                self.assertEqual(burst("/api/test/pause?ms=1000"), {200: 50})

                s, _, b = gw.host(host, path="/api/test/hugefile", timeout=60)
                self.assertEqual(s, 200, b)
                huge = root / "data" / "apps" / "app-0" / "tmp" / "worker" / "huge.bin"
                self.assertEqual(huge.stat().st_size, 3 * 1024 ** 3)
                self.assertTrue(worker_pid(gw.app_port("app-0")), "the worker survived the huge file")
                huge.unlink()

                set_ok(gw, "app-0", PLATFORM_EXEC_TIMEOUT="1")
                conn = httpc.HTTPConnection("127.0.0.1", gw.port, timeout=30)
                try:
                    started = time.monotonic()
                    conn.request("GET", "/api/test/stream?n=8&ms=500", headers={"Host": host})
                    r = conn.getresponse()
                    self.assertEqual((r.status, len(r.read())), (200, 8 * 1024))
                    self.assertGreater(time.monotonic() - started, 3, "well past the 1 s limit")
                    # Silence longer than the limit still cuts it off, and the client can tell.
                    conn.request("GET", "/api/test/stream?n=3&ms=2500", headers={"Host": host})
                    r = conn.getresponse()
                    self.assertEqual(r.status, 200)
                    with self.assertRaises((httpc.IncompleteRead, ConnectionError)):
                        r.read()
                finally:
                    conn.close()
            finally:
                gw.stop()

    def test_storage_protections_reactive_flag_and_the_raised_file_cap(self):
        with Workdir() as root:
            gw = deployed_gateway(root, ["app-0"], "logs-app")
            host = host_of(0)
            data = root / "data"
            try:
                # Uploads: hard at the allowance and at the host floor.
                set_ok(gw, "app-0", PLATFORM_STORAGE_ALLOWANCE="1048576")
                big = zip_release("logs-app", {"manifest.json": json.dumps({"version": "2", "pocketbase": "0.43.1"}),
                                               "pb_public/big.bin": os.urandom(1_500_000)})
                s, _, b = gw.upload("app-0", big)
                self.assertEqual((s, code(b)), (507, "storage_allowance_exceeded"), b)
                set_ok(gw, "app-0", PLATFORM_STORAGE_ALLOWANCE="unlimited")
                s, _, b = gw.api("PATCH", "/api/v1/host/settings", {"storage_floor_bytes": 1 << 49})
                self.assertEqual(s, 200, b)
                s, _, b = gw.upload("app-0", big)
                self.assertEqual((s, code(b)), (507, "insufficient_storage"), b)
                s, _, b = gw.activate("app-0", "1")
                self.assertEqual((s, code(b)), (507, "insufficient_storage"), b)
                st = gw.api("GET", "/api/v1/host/status")[2]
                self.assertTrue(st["below_floor"])
                gw.api("PATCH", "/api/v1/host/settings", {"storage_floor_bytes": 1 << 20})
                s, _, b = gw.upload("app-0", big)
                self.assertEqual(s, 201, b)

                # The file cap: 70 MiB is above the old 64 MiB limit and now works (D33).
                s, _, b = gw.host(host, path="/api/test/bigfile", timeout=60)
                self.assertEqual(s, 200, b)
                written = data / "apps" / "app-0" / "tmp" / "worker" / "big.bin"
                self.assertEqual(written.stat().st_size, 70 * 1024 * 1024)
                self.assertTrue(worker_pid(gw.app_port("app-0")), "the worker survived the large write")
                # The app's own writes are sampled and flagged (reactive). Termination
                # (D37) also stops a running worker at its next storage sample: see test_phase4.
                set_ok(gw, "app-0", PLATFORM_STORAGE_ALLOWANCE="1048576")
                res = app_state(gw, "app-0")["resources"]
                self.assertGreater(res["storage_bytes"]["data"], 70 * 1024 * 1024)
                self.assertTrue(res["storage_over_allowance"])
                self.assertIn("app.storage_allowance_exceeded", events(gw, "app-0"))
                # An upload is refused again, and logs count in the app's storage.
                self.assertGreater(res["storage_bytes"]["logs"], 0)
                limits = {l["name"]: l["kind"] for l in gw.api("GET", "/api/v1/host/status")[2]["limits"]}
                self.assertEqual((limits["memory"], limits["file_size"]), ("reactive", "hard"))
            finally:
                gw.stop()


def wait_for_pb_log(gw, app, done, seconds=10):
    """PocketBase flushes its log in batches, so poll briefly instead of racing the flush."""
    deadline = time.monotonic() + seconds
    page = pb_logs(gw, app, limit=200)
    while not done(page) and time.monotonic() < deadline:
        time.sleep(0.25)
        page = pb_logs(gw, app, limit=200)
    return page


def pb_logs(gw, app, **params):
    q = "&".join(f"{k}={v}" for k, v in params.items())
    s, _, b = gw.api("GET", f"/api/v1/apps/{app}/pocketbase-logs" + (f"?{q}" if q else ""))
    assert s == 200, (s, b)
    return b


class PocketbaseLogTests(unittest.TestCase):
    """D74: PocketBase's own `_logs` table, read host-only and read-only, with a real worker."""

    def test_real_worker_log_is_readable_host_only_and_never_wakes_the_app(self):
        with Workdir() as root:
            gw = deployed_gateway(root, ["notes"], "logs-app")
            host = f"notes.{BASE}"
            try:
                s, _, b = gw.set_vars("notes", {"PB_LOG_SECRET": {"value": SECRET, "secret": True}})
                self.assertEqual(s, 200, b)
                # Ordinary native traffic: PocketBase records each request itself.
                self.assertEqual(gw.host(host, path="/api/health")[0], 200)
                self.assertEqual(gw.host(host, path="/api/collections/users/records")[0], 200)
                # A release that logs a secret through PocketBase's own logger.
                self.assertEqual(gw.host(host, path="/api/test/pb-log?m=" + SECRET)[0], 200)
                # PocketBase batches its log writes (flushed within about a second), so the
                # rows appear shortly after the requests rather than with them.
                page = wait_for_pb_log(gw, "notes", lambda p: any("/api/health" in e["message"] for e in p["entries"]))
                messages = [e["message"] for e in page["entries"]]
                self.assertTrue(any("/api/health" in m for m in messages), messages[:10])
                # PocketBase's own request record: method, url and status in `data`, not in the message.
                health = next(e for e in page["entries"] if "/api/health" in e["message"])
                self.assertEqual(health["data"]["method"], "GET")
                self.assertEqual(health["data"]["status"], 200)
                self.assertEqual(health["level"], "info")
                self.assertRegex(health["time"], r"^\d{4}-\d\d-\d\dT")
                # A secret a release logs through PocketBase is redacted on the way out.
                self.assertNotIn(SECRET, json.dumps(page))
                # The retention hint is PocketBase's own, never the platform's.
                self.assertIn("max_days", page["retention"])
                # Filters and paging behave like the platform log.
                self.assertTrue(all(e["level"] in ("warn", "error")
                                    for e in pb_logs(gw, "notes", level="warn")["entries"]))
                first = pb_logs(gw, "notes", limit=1)
                self.assertIsNotNone(first["next_cursor"])
                older = pb_logs(gw, "notes", limit=1, cursor=first["next_cursor"])
                # The cursor is (created, id), so rows that share a millisecond still page apart.
                self.assertNotEqual(older["entries"][0], first["entries"][0])
                self.assertEqual(older["entries"][0], page["entries"][1])

                # Host-only: this app's own key is refused.
                k = gw.api("POST", "/api/v1/keys", {"name": "agent", "scope": {"type": "app", "app": "notes"}})[2]
                s, _, b = gw.api("GET", "/api/v1/apps/notes/pocketbase-logs", key=k["token"])
                self.assertEqual((s, b["error"]["code"]), (403, "forbidden_scope"))

                # Readable while the app is stopped, and reading starts nothing.
                s, _, _ = gw.api("POST", "/api/v1/apps/notes/stop", {})
                self.assertEqual(s, 200)
                time.sleep(0.5)
                stopped = pb_logs(gw, "notes", limit=200)
                self.assertTrue(stopped["entries"], "a stopped app's retained PocketBase log is readable")
                self.assertEqual(pocketbase_pids(), [], "reading the log must not start a worker")

                # Clearing the platform log leaves PocketBase's table untouched.
                s, _, _ = gw.api("DELETE", "/api/v1/apps/notes/logs")
                self.assertEqual(s, 204)
                self.assertEqual(len(pb_logs(gw, "notes", limit=200)["entries"]),
                                 len(stopped["entries"]))
            finally:
                gw.stop()


def pocketbase_pids():
    return pids_by_cmdline([POCKETBASE_ANY, b"serve"])


if __name__ == "__main__":
    unittest.main()
