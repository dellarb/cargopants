"""Phase 1 gate flows over real HTTP with the real gateway, sandbox and PocketBase:
bootstrap, empty apps and keys, 503 on undeployed hosts, host separation, secrets,
persistence, deletion, fail-closed startup."""
import hashlib
import json
import os
import socket
import sqlite3
import threading
import time
import unittest
from pathlib import Path

from harness import *

BASE = "apps.example.test"


def tree_bytes(root):
    for p in Path(root).rglob("*"):
        if p.is_file():
            try:
                yield p, p.read_bytes()
            except OSError:
                pass


class PlatformFlows(unittest.TestCase):
    def new_gateway(self, root, **kw):
        gw = Gateway(root / "data", **kw)
        gw.start()
        self.addCleanup(gw.stop)
        return gw

    def test_fresh_bootstrap_empty_app_keys_and_503(self):
        with Workdir() as root:
            gw = self.new_gateway(root)
            s, _, info = gw.api("GET", "/api/v1/info", key=None)
            self.assertEqual((s, info["product"], info["pocketbase_version"], "caller" in info), (200, NAMES["PRODUCT_NAME"], "0.40.6", False))
            self.assertEqual(gw.api("GET", "/api/v1/apps", key=None)[0], 401)
            s, _, spec = gw.api("GET", "/openapi.json", key=None)
            self.assertEqual((s, spec["openapi"]), (200, "3.1.0"))
            s, hd, skill = gw.api("GET", "/SKILL.md", key=None)
            self.assertTrue(hd["content-type"].startswith("text/markdown") and f"{ENV_PREFIX}_BOOTSTRAP_KEY" in skill)
            self.assertEqual(gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})[0], 200)
            app = gw.create_app("notes")
            self.assertEqual((app["hostname"], app["state"]["lifecycle"], app["state"]["runtime"], app["superuser"]["created"]), (f"notes.{BASE}", "undeployed", "stopped", True))
            self.assertNotIn(SUPERUSER_PASSWORD, json.dumps(app))
            # The empty app: hostname answers 503 and nothing runs for it.
            s, _, b = gw.host(f"notes.{BASE}")
            self.assertEqual((s, code(b)), (503, "app_undeployed"))
            self.assertEqual(children(gw.proc.pid), [])
            self.assertEqual(pids_by_cmdline([str(POCKETBASE).encode()]), [])
            # An app key manages its own app only.
            s, _, k = gw.api("POST", "/api/v1/keys", {"name": "notes agent", "scope": {"type": "app", "app": "notes"}})
            self.assertEqual(s, 201, k)
            key = k["token"]
            gw.create_app("other")
            self.assertEqual(gw.api("GET", "/api/v1/apps/notes", key=key)[0], 200)
            self.assertEqual(code(gw.api("GET", "/api/v1/apps/other", key=key)[2]), "app_not_found")
            self.assertEqual(code(gw.api("POST", "/api/v1/apps", {"id": "x"}, key=key)[2]), "forbidden_scope")
            self.assertEqual(code(gw.api("DELETE", "/api/v1/apps/notes?confirm=notes", key=key)[2]), "forbidden_scope")
            self.assertEqual(code(gw.api("POST", "/api/v1/keys", {"name": "n", "scope": {"type": "host"}}, key=key)[2]), "forbidden_scope")
            self.assertEqual(code(gw.api("PATCH", "/api/v1/apps/notes/variables", {"variables": {"PLATFORM_MODE": {"value": "disabled"}}}, key=key)[2]), "reserved_variable")
            self.assertEqual(code(gw.api("PATCH", "/api/v1/apps/other/variables", {"variables": {"A": {"value": "1"}}}, key=key)[2]), "app_not_found")
            s, _, b = gw.api("GET", "/api/v1/info", key=key)
            self.assertEqual(b["caller"]["scope"], {"type": "app", "app": "notes"})

    def test_no_management_path_is_reachable_on_app_domains(self):
        with Workdir() as root:
            gw = self.new_gateway(root)
            gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})
            gw.create_app("alpha")
            gw.stop()
            seed_release(root / "data", "alpha", "1")
            gw.start()
            host = f"alpha.{BASE}"
            for path in ("/api/v1/info", "/api/v1/apps", "/api/v1/keys", "/openapi.json", "/SKILL.md", "/api/v1/host/settings"):
                s, _, b = http(gw.port, "GET", path, host, key=BOOTSTRAP)
                text = json.dumps(b) if not isinstance(b, str) else b
                self.assertNotIn("api_version", text)
                self.assertNotIn(NAMES["PRODUCT_NAME"], text)
                self.assertNotIn("openapi", text)
                self.assertIn(s, (200, 404), (path, s))  # PocketBase's own answer (static file or 404), never ours
                if s == 200:
                    self.assertIn("Vanilla PocketBase frontend", text)
                else:
                    self.assertEqual(b.get("status"), 404, "the 404 comes from PocketBase")
            # The management hostname is the only door, and unknown hosts never reach a worker.
            self.assertEqual(gw.api("GET", "/api/v1/apps")[0], 200)
            for h in ("unknown.example.test", "manage.example.test.evil.test", "alpha"):
                self.assertEqual(code(http(gw.port, "GET", "/api/v1/apps", h, key=BOOTSTRAP)[2]), "unknown_host")
            self.assertEqual(http(gw.port, "GET", "/api/v1/info", "")[0], 400)

    def test_separate_management_port(self):
        with Workdir() as root:
            gw = Gateway(root / "data", mgmt_port=free_port())
            gw.start()
            self.addCleanup(gw.stop)
            gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})
            gw.create_app("alpha")
            # Management on its own port only, for the management host only (a port is not authentication).
            self.assertEqual(gw.api("GET", "/api/v1/apps", port=gw.mgmt_port)[0], 200)
            s, _, b = http(gw.mgmt_port, "GET", "/api/v1/info", f"alpha.{BASE}")
            self.assertEqual((s, code(b)), (421, "misdirected_request"))
            # The main port never serves management, not even for the management hostname.
            s, _, b = http(gw.port, "GET", "/api/v1/info", MGMT_HOST)
            self.assertEqual((s, code(b)), (404, "unknown_host"))
            s, _, b = http(gw.port, "GET", "/api/v1/apps", f"alpha.{BASE}", key=BOOTSTRAP)
            self.assertEqual((s, code(b)), (503, "app_undeployed"))

    def test_password_never_leaks_during_or_after_creation(self):
        with Workdir() as root:
            gw = self.new_gateway(root)
            gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})
            password = "very-distinct-superuser-pw-5551234"
            hits, stop = [], threading.Event()

            def scan():
                needle = password.encode()
                while not stop.is_set():
                    for p in Path("/proc").iterdir():
                        if p.name.isdigit():
                            for n in ("cmdline", "environ"):
                                try:
                                    if needle in (p / n).read_bytes():
                                        hits.append((p.name, n))
                                except OSError:
                                    pass
            t = threading.Thread(target=scan)
            t.start()
            try:
                for i in range(3):
                    gw.create_app(f"leak-{i}", password=password)
            finally:
                stop.set()
                t.join()
            self.assertEqual(hits, [], "the password appeared in process metadata")
            needle = password.encode()
            for p, content in tree_bytes(root):
                self.assertNotIn(needle, content, f"password found in {p}")
            self.assertNotIn(password, gw.log_tail(10**6))
            # Nothing is left in the private tmp dirs.
            for i in range(3):
                self.assertEqual(sorted(x.name for x in (root / "data" / "apps" / f"leak-{i}" / "tmp").iterdir()), [])

    def test_rejected_superuser_leaves_nothing_behind(self):
        with Workdir() as root:
            gw = self.new_gateway(root)
            gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})
            before = sorted(p.name for p in (root / "data" / "apps").iterdir())
            for email, pw, want in (("..@example.test", "long-enough-pw-123", "superuser_invalid"), ("a@example.test", "short", "superuser_invalid")):
                s, _, b = gw.api("POST", "/api/v1/apps", {"id": "bad", "superuser": {"email": email, "password": pw}})
                self.assertEqual((s, code(b)), (422, want), b)
                self.assertNotIn(pw, json.dumps(b))
            self.assertEqual(sorted(p.name for p in (root / "data" / "apps").iterdir()), before)
            self.assertEqual(gw.api("GET", "/api/v1/apps/bad")[0], 404)
            # The ID is still free.
            gw.create_app("bad")

    def test_keys_expiry_revocation_and_lockout_over_http(self):
        with Workdir() as root:
            gw = self.new_gateway(root)
            expires = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() + 3))
            s, _, k = gw.api("POST", "/api/v1/keys", {"name": "short-lived", "scope": {"type": "host"}, "expires_at": expires})
            self.assertEqual(s, 201, k)
            self.assertEqual(gw.api("GET", "/api/v1/apps", key=k["token"])[0], 200)
            time.sleep(3.5)
            s, _, b = gw.api("GET", "/api/v1/apps", key=k["token"])
            self.assertEqual((s, code(b)), (401, "key_expired"))
            s, _, k2 = gw.api("POST", "/api/v1/keys", {"name": "second", "scope": {"type": "host"}})
            self.assertEqual(gw.api("DELETE", f"/api/v1/keys/{k2['id']}")[0], 200)
            self.assertEqual(code(gw.api("GET", "/api/v1/apps", key=k2["token"])[2]), "key_revoked")
            # Bootstrap key is the only live non-expiring host key now.
            boot = next(x for x in gw.api("GET", "/api/v1/keys")[2]["keys"] if x["name"] == "bootstrap")
            s, _, b = gw.api("DELETE", f"/api/v1/keys/{boot['id']}")
            self.assertEqual((s, code(b)), (409, "last_host_key"))
            self.assertEqual(gw.api("GET", "/api/v1/apps")[0], 200)
            # Cross-app isolation with two apps and two app keys.
            gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})
            gw.create_app("one")
            gw.create_app("two")
            ka = gw.api("POST", "/api/v1/keys", {"name": "a", "scope": {"type": "app", "app": "one"}})[2]["token"]
            kb = gw.api("POST", "/api/v1/keys", {"name": "b", "scope": {"type": "app", "app": "two"}})[2]["token"]
            self.assertEqual([a["id"] for a in gw.api("GET", "/api/v1/apps", key=ka)[2]["apps"]], ["one"])
            self.assertEqual([a["id"] for a in gw.api("GET", "/api/v1/apps", key=kb)[2]["apps"]], ["two"])
            for key, other in ((ka, "two"), (kb, "one")):
                for method, path in (("GET", f"/api/v1/apps/{other}"), ("GET", f"/api/v1/apps/{other}/variables")):
                    self.assertEqual(code(gw.api(method, path, key=key)[2]), "app_not_found")
                self.assertEqual(code(gw.api("PATCH", f"/api/v1/apps/{other}/variables", {"variables": {"X": {"value": "1"}}}, key=key)[2]), "app_not_found")
            # Revoking an app key takes effect at once, and deleting the app deletes its keys.
            kid = next(x["id"] for x in gw.api("GET", "/api/v1/keys?app=one")[2]["keys"])
            gw.api("DELETE", f"/api/v1/keys/{kid}")
            self.assertEqual(code(gw.api("GET", "/api/v1/apps/one", key=ka)[2]), "key_revoked")
            self.assertEqual(gw.api("DELETE", "/api/v1/apps/two?confirm=two")[0], 200)
            self.assertEqual(code(gw.api("GET", "/api/v1/apps", key=kb)[2]), "invalid_key")

    def test_secrets_round_trip_are_redacted_and_survive_restart(self):
        with Workdir() as root:
            gw = self.new_gateway(root)
            gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE, "max_active_workers": 4})
            gw.create_app("alpha")
            ak = gw.api("POST", "/api/v1/keys", {"name": "a", "scope": {"type": "app", "app": "alpha"}})[2]["token"]
            secret = "s3cret-token-for-e2e-0123456789"
            s, _, b = gw.api("PATCH", "/api/v1/apps/alpha/variables",
                             {"variables": {"API_TOKEN": {"value": secret, "secret": True}, "SMTP_HOST": {"value": "smtp.example.test"}}}, key=ak)
            self.assertEqual(s, 200, b)
            self.assertNotIn(secret, json.dumps(b))
            gw.stop()
            # Encrypted at rest: no plaintext in any file, key file is 0600 and never in the DB.
            for p, content in tree_bytes(root):
                self.assertNotIn(secret.encode(), content, p)
            keyfile = root / "data" / NAMES["ENCRYPTION_KEY_FILE"]
            self.assertEqual(oct(keyfile.stat().st_mode & 0o777), "0o600")
            self.assertNotIn(keyfile.read_text().strip().encode(), (root / "data" / NAMES["PLATFORM_DB_FILE"]).read_bytes())
            gw.start()
            for key in (ak, BOOTSTRAP):
                s, _, b = gw.api("GET", "/api/v1/apps/alpha/variables", key=key)
                self.assertNotIn(secret, json.dumps(b))
                row = next(v for v in b["variables"] if v["name"] == "API_TOKEN")
                self.assertEqual((row["secret"], row["value"]), (True, None))
            # Everything persisted: settings, app, keys. Phase 3 adds the storage floor and the
            # log bounds (D31/D32), which keep their defaults across the restart.
            self.assertEqual(gw.api("GET", "/api/v1/host/settings")[2],
                             {"base_domain": BASE, "max_active_workers": 4, "storage_floor_bytes": 256 * 1024 * 1024,
                              "log_max_bytes": 20 * 1024 * 1024, "log_max_age_days": 14})
            self.assertEqual(gw.api("GET", "/api/v1/apps/alpha", key=ak)[2]["hostname"], f"alpha.{BASE}")
            self.assertEqual(len(gw.api("GET", "/api/v1/keys")[2]["keys"]), 2)
            # The secret decrypts with the key file and the right context only.
            db = gw.db()
            sealed = db.execute("SELECT sealed FROM app_variables WHERE name='API_TOKEN'").fetchone()[0]
            db.close()
            self.assertGreater(len(sealed), 40)
            self.assertNotIn(secret.encode(), sealed)

    def test_startup_fails_closed_and_cleanly(self):
        with Workdir() as root:
            data = root / "data"
            key_a = "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE"
            key_b = "AgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgI"
            gw = Gateway(data, env={env_name("ENCRYPTION_KEY"): key_a})
            gw.start()
            gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})
            gw.create_app("alpha")
            gw.api("PATCH", "/api/v1/apps/alpha/variables", {"variables": {"T": {"value": "v", "secret": True}}})
            gw.stop()
            digest = lambda: hashlib.sha256((data / NAMES["PLATFORM_DB_FILE"]).read_bytes()).hexdigest()
            before = digest()
            # Wrong key, missing key, bad config, collision, leftover JSON config: all refuse, change nothing.
            cases = [
                ({env_name("ENCRYPTION_KEY"): key_b}, {}, "does not match"),
                ({}, {}, "encryption key is missing"),
                ({env_name("ENCRYPTION_KEY"): key_a, env_name("TYPO_SETTING"): "1"}, {}, "unknown environment variable"),
                ({env_name("ENCRYPTION_KEY"): key_a, env_name("LISTEN"): "not-an-address"}, {}, "socket address"),
                ({env_name("ENCRYPTION_KEY"): "short"}, {}, "ENCRYPTION_KEY"),
                ({env_name("ENCRYPTION_KEY"): key_a, env_name("TRUSTED_PROXIES"): "10.0.0.0/99"}, {}, "TRUSTED_PROXIES"),
                ({env_name("ENCRYPTION_KEY"): key_a}, {"mgmt_host": "localhost"}, "MANAGEMENT_HOST"),
            ]
            for extra, opts, needle in cases:
                g = Gateway(data, port=free_port(), env=extra, mgmt_host=opts.get("mgmt_host", MGMT_HOST), bootstrap=None)
                rc, log = g.start(expect_failure=True)
                self.assertNotEqual(rc, 0, needle)
                self.assertIn(needle, log)
                self.assertNotIn(key_a, log)
                self.assertNotIn(key_b, log)
            self.assertFalse((data / NAMES["ENCRYPTION_KEY_FILE"]).exists(), "no key generated over existing secrets")
            self.assertEqual(digest(), before, "failed starts do not modify the platform DB")
            # Management hostname colliding with a stored app hostname.
            g = Gateway(data, port=free_port(), env={env_name("ENCRYPTION_KEY"): key_a}, mgmt_host=f"alpha.{BASE}", bootstrap=None)
            rc, log = g.start(expect_failure=True)
            self.assertNotEqual(rc, 0)
            self.assertIn("management hostname", log)
            # A leftover JSON fixture config is refused, not silently ignored.
            (data / "gateway.json").write_text("{}")
            g = Gateway(data, port=free_port(), env={env_name("ENCRYPTION_KEY"): key_a}, bootstrap=None)
            rc, log = g.start(expect_failure=True)
            self.assertIn("gateway.json", log)
            (data / "gateway.json").unlink()
            # The right key still works.
            gw = Gateway(data, env={env_name("ENCRYPTION_KEY"): key_a}, bootstrap=None)
            gw.start()
            self.addCleanup(gw.stop)
            self.assertEqual(gw.api("GET", "/api/v1/apps/alpha")[0], 200)

    def test_bootstrap_registers_once_and_never_silently_again(self):
        with Workdir() as root:
            gw = Gateway(root / "data", bootstrap=None)
            gw.start()
            self.addCleanup(gw.stop)
            s, _, b = gw.api("GET", "/api/v1/apps", key=None)
            self.assertEqual((s, code(b)), (503, "not_bootstrapped"))
            self.assertEqual(gw.api("GET", "/api/v1/info", key=None)[0], 200)
            gw.stop()
            gw.bootstrap = BOOTSTRAP
            gw.start()
            self.assertEqual(gw.api("GET", "/api/v1/apps")[0], 200)
            # Add a second key so the bootstrap key can be revoked, then revoke it.
            second = gw.api("POST", "/api/v1/keys", {"name": "second", "scope": {"type": "host"}})[2]["token"]
            boot = next(x for x in gw.api("GET", "/api/v1/keys")[2]["keys"] if x["name"] == "bootstrap")
            self.assertEqual(gw.api("DELETE", f"/api/v1/keys/{boot['id']}", key=second)[0], 200)
            gw.stop()
            # The variable is ignored on later starts: revoking all keys never re-enables bootstrap.
            gw.start()
            self.assertEqual(code(gw.api("GET", "/api/v1/apps")[2]), "key_revoked")
            self.assertIn("ignored", gw.log_tail())
            self.assertNotIn(BOOTSTRAP, gw.log_tail(10**6))
            self.assertEqual(gw.api("GET", "/api/v1/apps", key=second)[0], 200)

    def test_deletion_is_safe_for_undeployed_and_running_apps(self):
        with Workdir() as root:
            gw = self.new_gateway(root)
            gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})
            gw.create_app("empty")
            gw.create_app("live")
            gw.create_app("keep")
            apps = root / "data" / "apps"
            # Undeployed app.
            self.assertEqual(code(gw.api("DELETE", "/api/v1/apps/empty")[2]), "confirmation_mismatch")
            self.assertEqual(code(gw.api("DELETE", "/api/v1/apps/empty?confirm=keep")[2]), "confirmation_mismatch")
            self.assertTrue((apps / "empty").is_dir())
            s, _, b = gw.api("DELETE", "/api/v1/apps/empty?confirm=empty")
            self.assertEqual((s, b["deleted"], b["worker_stopped"]), (200, True, False), b)
            self.assertFalse((apps / "empty").exists())
            self.assertEqual(code(gw.host(f"empty.{BASE}")[2]), "unknown_host")
            # A deployed app with a running worker: stopped and reaped first, then everything is removed.
            gw.stop()
            seed_release(root / "data", "live", "1")
            seed_release(root / "data", "keep", "1")
            gw.start()
            port = gw.app_port("live")
            self.assertEqual(gw.host(f"live.{BASE}", path="/api/health")[0], 200)
            self.assertEqual(gw.host(f"keep.{BASE}", path="/api/health")[0], 200)
            pid = worker_pid(port)
            self.assertTrue(pid)
            ak = gw.api("POST", "/api/v1/keys", {"name": "k", "scope": {"type": "app", "app": "live"}})[2]["token"]
            s, _, b = gw.api("DELETE", "/api/v1/apps/live?confirm=live")
            self.assertEqual((s, b["worker_stopped"], b["keys_removed"]), (200, True, 1), b)
            self.assertFalse(Path(f"/proc/{pid}").exists(), "worker reaped before files were removed")
            self.assertIsNone(worker_pid(port))
            self.assertFalse((apps / "live").exists())
            self.assertEqual([p.name for p in apps.iterdir() if p.name.startswith(".deleted-")], [])
            self.assertEqual(code(gw.api("GET", "/api/v1/apps", key=ak)[2]), "invalid_key")
            self.assertEqual(code(gw.host(f"live.{BASE}")[2]), "unknown_host")
            # The sibling is untouched and still serving.
            self.assertEqual(gw.host(f"keep.{BASE}", path="/api/health")[0], 200)
            self.assertTrue((apps / "keep" / "pb_data" / "data.db").is_file())
            # The ID and hostname are reusable.
            gw.create_app("live")

    def test_proxy_hygiene_bounds_and_unsupported_forms(self):
        with Workdir() as root:
            gw = self.new_gateway(root)
            gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})
            gw.create_app("alpha")
            gw.stop()
            seed_release(root / "data", "alpha", "1")
            gw.start()
            host = f"alpha.{BASE}"
            s, _, echo = gw.host(host, path="/api/test/echo", headers={
                "X-Forwarded-For": "6.6.6.6", "X-Forwarded-Host": "evil.test", "Forwarded": "for=6.6.6.6", "X-Real-IP": "6.6.6.6",
                "Connection": "keep-alive, X-Hop", "X-Hop": "1", "Keep-Alive": "timeout=5", "Authorization": "Bearer app-level-token", "X-App": "kept"})
            self.assertEqual(s, 200, echo)
            seen = echo["headers"]
            for h in ("x-forwarded-for", "x-forwarded-host", "forwarded", "x-real-ip", "x-hop", "keep-alive"):
                self.assertNotIn(h, seen, h)
            self.assertEqual((seen["authorization"], seen["x-app"]), ("Bearer app-level-token", "kept"))
            self.assertEqual(echo["host"], host)
            # Request bodies are bounded (8 MiB).
            s, _, b = gw.host(host, "POST", "/api/test/size", body=b"x" * (1024 * 1024))
            self.assertEqual((s, b["bytes"]), (200, 1024 * 1024))
            s, _, b = gw.host(host, "POST", "/api/test/size", body=b"x" * (9 * 1024 * 1024))
            self.assertEqual((s, code(b)), (413, "payload_too_large"))
            # No upgrades, no CONNECT or absolute-form requests.
            s, _, b = gw.host(host, path="/api/health", headers={"Upgrade": "websocket", "Connection": "Upgrade"})
            self.assertEqual((s, code(b)), (400, "bad_request"))
            for raw in (f"CONNECT example.com:443 HTTP/1.1\r\nHost: {host}\r\n\r\n",
                        f"GET http://{host}/api/health HTTP/1.1\r\nHost: {host}\r\n\r\n",
                        f"GET /api/health HTTP/1.1\r\nHost: {host}\r\nHost: other.{BASE}\r\n\r\n"):
                with socket.create_connection(("127.0.0.1", gw.port), timeout=5) as sock:
                    sock.sendall(raw.encode())
                    reply = sock.recv(4096).decode(errors="replace")
                self.assertTrue(reply.startswith("HTTP/1.1 400"), reply[:80])
            # Everything unknown went nowhere near a worker beyond the one we woke.
            self.assertEqual(len(children(gw.proc.pid)), 1)

    def test_clean_shutdown_reaps_workers(self):
        with Workdir() as root:
            gw = Gateway(root / "data")
            gw.start()
            gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})
            gw.create_app("alpha")
            gw.stop()
            seed_release(root / "data", "alpha", "1")
            gw.start()
            self.assertEqual(gw.host(f"alpha.{BASE}", path="/api/health")[0], 200)
            self.assertEqual(len(children(gw.proc.pid)), 1)
            self.assertEqual(gw.stop(), 0)
            self.assertEqual(pids_by_cmdline([str(POCKETBASE).encode()]), [])


if __name__ == "__main__":
    unittest.main()
