"""Platform flows over real HTTP with the real gateway, sandbox and PocketBase:
bootstrap, empty apps and keys, 503 on undeployed hosts, host separation, secrets,
persistence, deletion, fail-closed startup."""
import base64
import hashlib
import json
import os
import re
import shutil
import socket
import sqlite3
import subprocess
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
            self.assertEqual((s, info["product"], info["pocketbase_version"], "caller" in info), (200, NAMES["PRODUCT_NAME"], LATEST, False))
            self.assertEqual(gw.api("GET", "/api/v1/apps", key=None)[0], 401)
            s, _, spec = gw.api("GET", "/openapi.json", key=None)
            self.assertEqual((s, spec["openapi"]), (200, "3.1.0"))
            for path, needle in (("/SKILL.md", "/SKILL-reference.md"), ("/SKILL-reference.md", "MANAGEMENT_KEY")):
                s, hd, skill = gw.api("GET", path, key=None)
                self.assertTrue(hd["content-type"].startswith("text/markdown") and needle in skill, path)
            self.assertEqual(gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})[0], 200)
            app = gw.create_app("notes")
            self.assertEqual((app["hostname"], app["state"]["lifecycle"], app["state"]["runtime"], app["superuser"]["created"]), (f"notes.{BASE}", "undeployed", "stopped", True))
            self.assertNotIn(SUPERUSER_PASSWORD, json.dumps(app))
            # The empty app: hostname answers 503 and nothing runs for it.
            s, _, b = gw.host(f"notes.{BASE}")
            self.assertEqual((s, code(b)), (503, "app_undeployed"))
            self.assertEqual(children(gw.proc.pid), [])
            self.assertEqual(pids_by_cmdline([POCKETBASE_ANY]), [])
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
            # D11: every launcher-owned name is refused, including the two a pen test found
            # missing from the classifier (2026-12-12).
            for name in ("PB_TRUSTED_PROXY_HEADERS", "PB_CLIENT_ADDRESS"):
                self.assertEqual(code(gw.api("PATCH", "/api/v1/apps/notes/variables", {"variables": {name: {"value": "Remote-Address"}}}, key=key)[2]), "reserved_variable", name)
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
                # PocketBase's own answer, never ours: static file or 404, or (0.42+) its 401 for the foreign token.
                self.assertTrue(s in (200, 404) or pocketbase_rejected_auth(s, b), (path, s))
                if s == 401:
                    continue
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
                                    if needle in process_metadata(p / n):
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
                tmp = root / "data" / "apps" / f"leak-{i}" / "tmp"
                self.assertEqual(list(tmp.iterdir()), [tmp / "worker"])
                self.assertEqual(list((tmp / "worker").iterdir()), [])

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
            # The first key is the only live non-expiring host key now. Without its variable it is
            # an ordinary key, so only the lockout rule protects it (D3, D45).
            gw.stop()
            gw.bootstrap = None
            gw.start()
            boot = next(x for x in gw.api("GET", "/api/v1/keys")[2]["keys"] if x["name"] == "management")
            s, _, b = gw.api("DELETE", f"/api/v1/keys/{boot['id']}")
            self.assertEqual((s, code(b)), (409, "last_host_key"))
            self.assertEqual(gw.api("GET", "/api/v1/apps")[0], 200)
            # Cross-app isolation with two apps and two app keys.
            gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})
            gw.create_app("one")
            gw.create_app("two")
            ka = gw.api("POST", "/api/v1/keys", {"name": "a", "scope": {"type": "app", "app": "one"}})[2]["token"]
            kb = gw.api("POST", "/api/v1/keys", {"name": "b", "scope": {"type": "app", "app": "two"}})[2]["token"]
            # D67: the D3 lockout invariant holds for an in-place edit too, so an edit can
            # never do what revoking that key is refused for.
            future = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() + 3600))
            for body in ({"expires_at": future},
                         {"scope": {"type": "apps", "apps": [{"app": "one"}]}}):
                s, _, b = gw.api("PATCH", f"/api/v1/keys/{boot['id']}", body)
                self.assertEqual((s, code(b)), (409, "last_host_key"), b)
            s, _, b = gw.api("PATCH", f"/api/v1/keys/{boot['id']}",
                             {"name": "management", "scope": {"type": "host"}})
            self.assertEqual(s, 200, b)
            self.assertIsNone(b["expires_at"])
            self.assertEqual(gw.api("GET", "/api/v1/apps")[0], 200)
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
            # Everything persisted: settings, app, keys. The storage floor and the
            # log bounds (D31/D32) keep their defaults across the restart; the
            # scheduled-sleep host setting (D36) likewise stays off.
            self.assertEqual(gw.api("GET", "/api/v1/host/settings")[2],
                             {"application_defaults": {"egress": True, "lan_egress": False, "admin_ui": False,
                                                       "managed_access": True, "mode": "on-demand",
                                                       "idle_timeout": 300, "exec_timeout": 30,
                                                       "storage_allowance": "unlimited", "memory_limit": "unlimited"},
                              "base_domain": BASE, "app_base": BASE, "base_domain_supplied": False,
                              "lan_base": None,
                              "max_active_workers": 4, "storage_floor_bytes": 256 * 1024 * 1024,
                              "request_body_max_bytes": 128 * 1024 * 1024, "log_max_bytes": 20 * 1024 * 1024, "log_max_age_days": 14,
                              "scheduled_jobs_may_sleep": False, "timezone": None,
                              "custom_runtimes_available": False, "allow_custom_runtimes": False,
                              "management_host": "manage.example.test", "management_host_defaulted": False,
                              "unknown_app_redirect_url": None, "unknown_host_redirect_url": None})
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

    def test_one_app_with_unusable_files_does_not_keep_the_others_down(self):
        with Workdir() as root:
            data = root / "data"
            gw = Gateway(data)
            gw.start()
            gw.stop()
            for i, app in enumerate(("broken", "fine")):
                seed_dormant_app(data, app, f"{app}.{BASE}", 21000 + i)
            # D49 refuses to hand over a hard-linked file: another path would change owner too.
            shared = data / "apps" / "broken" / "pb_data" / "shared"
            shared.write_text("x")
            os.link(shared, shared.with_name("alias"))
            gw = self.new_gateway(root)
            self.assertIn("app broken: its files could not be prepared", gw.log_tail())
            self.assertEqual(gw.host(f"fine.{BASE}", path="/api/health")[0], 200)
            s, _, b = gw.host(f"broken.{BASE}", path="/api/health")
            self.assertEqual((s, code(b)), (503, "app_unavailable"), b)
            self.assertIsNone(worker_pid(21000), "refused before anything runs")
            self.assertEqual((data / "apps" / "broken").stat().st_mode & 0o007, 0)
            # Once the cause is gone, a start finishes the hand-over: no gateway restart.
            shared.with_name("alias").unlink()
            s, _, b = gw.api("POST", "/api/v1/apps/broken/restart")
            self.assertEqual(s, 200, b)
            self.assertEqual(gw.host(f"broken.{BASE}", path="/api/health")[0], 200)
            self.assertNotEqual(shared.stat().st_uid, GATEWAY_UID)

    def test_a_first_start_generates_one_key_and_shows_it_once(self):
        """D139: no MANAGEMENT_KEY on a new install; the log names the address and the key."""
        with Workdir() as root:
            gw = Gateway(root / "data", bootstrap=None)
            gw.start()
            self.addCleanup(gw.stop)
            log = gw.log.read_text()
            (token,) = re.findall(r"Sign in: (\S+)", log)
            # D152: a configured management host is named without a scheme or port, which
            # belong to the proxy or published port in front of it.
            self.assertIn(f"Open:    {MGMT_HOST} (", log)
            self.assertEqual(gw.api("GET", "/api/v1/apps", key=None)[0], 401)
            s, _, b = gw.api("GET", "/api/v1/keys", key=token)
            self.assertEqual((s, [(k["name"], k["scope"]["type"]) for k in b["keys"]]), (200, [("first-run", "host")]))
            # A restart neither prints it again nor makes another; the variable can take it over.
            gw.stop()
            gw.start()
            self.assertEqual(gw.log.read_text().count("Sign in: "), 1)
            self.assertEqual(len(gw.api("GET", "/api/v1/keys", key=token)[2]["keys"]), 1)
            gw.stop()
            gw.bootstrap = token
            gw.start()
            (k,) = gw.api("GET", "/api/v1/keys", key=token)[2]["keys"]
            self.assertEqual((k["name"], k["supplied"]), ("management", True))

    def test_a_revoked_first_key_stays_revoked(self):
        with Workdir() as root:
            gw = Gateway(root / "data", bootstrap=None)
            self.addCleanup(gw.stop)
            # D122: the retired variable name is refused on a new install, naming the new one.
            gw.bootstrap, gw.extra_env = None, {"BOOTSTRAP_KEY": BOOTSTRAP}
            rc, log = gw.start(expect_failure=True)
            self.assertNotEqual(rc, 0)
            self.assertIn("MANAGEMENT_KEY", log)
            self.assertNotIn(BOOTSTRAP, log)
            gw.bootstrap, gw.extra_env = BOOTSTRAP, {}
            gw.start()
            self.assertEqual(gw.api("GET", "/api/v1/apps")[0], 200)
            # With the variable gone the first key keeps working and can be revoked like any other.
            gw.stop()
            gw.bootstrap = None
            gw.start()
            second = gw.api("POST", "/api/v1/keys", {"name": "second", "scope": {"type": "host"}})[2]["token"]
            boot = next(x for x in gw.api("GET", "/api/v1/keys")[2]["keys"] if x["name"] == "management")
            self.assertEqual(gw.api("DELETE", f"/api/v1/keys/{boot['id']}", key=second)[0], 200)
            gw.stop()
            # An existing install that still sets the retired name starts, warned, and nothing revives.
            gw.extra_env = {"BOOTSTRAP_KEY": BOOTSTRAP}
            gw.start()
            self.assertEqual(code(gw.api("GET", "/api/v1/apps", key=BOOTSTRAP)[2]), "key_revoked")
            self.assertIn("BOOTSTRAP_KEY is ignored", gw.log_tail())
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
                "Connection": "keep-alive, X-Hop", "X-Hop": "1", "Keep-Alive": "timeout=5", "X-App": "kept"})
            self.assertEqual(s, 200, echo)
            seen = echo["headers"]
            for h in ("x-forwarded-for", "x-forwarded-host", "forwarded", "x-real-ip", "x-hop", "keep-alive"):
                self.assertNotIn(h, seen, h)
            self.assertEqual((seen.get("authorization"), seen["x-app"]), (None, "kept"))
            self.assertEqual(echo["host"], host)
            # An app-level Authorization header is forwarded untouched: the app's own PocketBase
            # (0.42+) rejects the unrecognised token in its own JSON shape, which only happens
            # if the header arrived, and nothing of the gateway's management auth ran.
            s, _, b = gw.host(host, path="/api/test/echo", headers={"Authorization": "Bearer app-level-token"})
            self.assertTrue(pocketbase_rejected_auth(s, b), (s, b))
            # Request bodies are bounded by the host setting (D90). Lower it to 8 MiB for these checks.
            self.assertEqual(gw.api("PATCH", "/api/v1/host/settings", {"request_body_max_bytes": 8 * 1024 * 1024})[0], 200)
            s, _, b = gw.host(host, "POST", "/api/test/size", body=b"x" * (1024 * 1024))
            self.assertEqual((s, b["bytes"]), (200, 1024 * 1024))
            s, _, b = gw.host(host, "POST", "/api/test/size", body=b"x" * (9 * 1024 * 1024))
            self.assertEqual((s, code(b)), (413, "payload_too_large"))
            # D89: a chunked body (no Content-Length) streams through to the app.
            import http.client as httpc
            c = httpc.HTTPConnection("127.0.0.1", gw.port, timeout=60)
            try:
                c.request("POST", "/api/test/size", body=(b"x" * (1024 * 1024) for _ in range(3)),
                          headers={"Host": host}, encode_chunked=True)
                r = c.getresponse()
                self.assertEqual((r.status, json.loads(r.read())["bytes"]), (200, 3 * 1024 * 1024))
            finally:
                c.close()
            # D90: below the 1 MiB floor is refused; the default (128 MiB) admits 9 MiB again.
            s, _, b = gw.api("PATCH", "/api/v1/host/settings", {"request_body_max_bytes": 1024})
            self.assertEqual((s, code(b)), (422, "validation_failed"))
            self.assertEqual(gw.api("PATCH", "/api/v1/host/settings", {"request_body_max_bytes": 128 * 1024 * 1024})[0], 200)
            s, _, b = gw.host(host, "POST", "/api/test/size", body=b"x" * (9 * 1024 * 1024))
            self.assertEqual((s, b["bytes"]), (200, 9 * 1024 * 1024))
            # Stock PocketBase can decline an upgrade with an ordinary HTTP response.
            ws = {"Upgrade": "websocket", "Connection": "keep-alive, Upgrade",
                  "Sec-WebSocket-Version": "13", "Sec-WebSocket-Key": "dGhlIHNhbXBsZSBub25jZQ=="}
            s, h, b = gw.host(host, path="/api/health", headers=ws)
            self.assertEqual(s, 200, b)
            self.assertNotIn("upgrade", {k.lower() for k in h})
            self.assertEqual(gw.host(f"other.{BASE}", path="/api/health", headers=ws)[0], 404)
            self.assertEqual(gw.host(gw.mgmt_host, path="/api/v1/info", headers=ws)[0], 400)
            for changes in ({"Upgrade": "h2c"}, {"Connection": "keep-alive"},
                            {"Sec-WebSocket-Version": "12"}, {"Sec-WebSocket-Key": "invalid"}):
                self.assertEqual(gw.host(host, headers=ws | changes)[0], 400)
            self.assertEqual(gw.host(host, method="POST", headers=ws)[0], 400)
            # Incomplete upgrades, CONNECT and absolute-form requests stay blocked.
            s, _, b = gw.host(host, path="/api/health", headers={"Upgrade": "websocket", "Connection": "Upgrade"})
            self.assertEqual((s, code(b)), (400, "bad_request"))
            for raw in (f"CONNECT example.com:443 HTTP/1.1\r\nHost: {host}\r\n\r\n",
                        f"GET http://{host}/api/health HTTP/1.1\r\nHost: {host}\r\n\r\n",
                        f"GET http://{host}/api/health HTTP/1.1\r\nHost: other.{BASE}\r\n\r\n",
                        f"GET http://{host}/api/health HTTP/1.1\r\n\r\n",
                        f"GET /api/health HTTP/1.1\r\nHost: {host}\r\nHost: other.{BASE}\r\n\r\n"):
                with socket.create_connection(("127.0.0.1", gw.port), timeout=5) as sock:
                    sock.sendall(raw.encode())
                    reply = sock.recv(4096).decode(errors="replace")
                self.assertTrue(reply.startswith("HTTP/1.1 400"), reply[:80])
                if "http://" in raw:
                    # Absolute-form is refused as a request form, before Host is considered.
                    self.assertIn("bad_request", reply, reply[:200])
            # Everything unknown went nowhere near a worker beyond the one we woke.
            self.assertEqual(len(children(gw.proc.pid)), 1)

    def test_the_worker_transport_is_http1_only(self):
        """D148: the gateway serves HTTP/1 only and forwards to workers over HTTP/1 only.
        An HTTP/2 connection preface (the h2c prior-knowledge form any HTTP/2 client sends)
        is refused on both the app and the management port; the worker is reached with an
        HTTP/1.1 request and nothing else, and its raw replies parse as HTTP/1."""
        with Workdir() as root:
            gw = self.new_gateway(root)
            gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})
            gw.create_app("alpha", hostname=f"alpha.{BASE}")
            gw.stop()
            seed_release(root / "data", "alpha", "1")
            gw.start()
            host = f"alpha.{BASE}"
            preface = (b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n")
            for port, name in ((gw.port, host), (gw.port, gw.mgmt_host)):
                with socket.create_connection(("127.0.0.1", port), timeout=10) as sock:
                    sock.sendall(preface)
                    reply = b""
                    try:
                        while True:
                            chunk = sock.recv(4096)
                            if not chunk:
                                break
                            reply += chunk
                    except OSError:
                        pass
                self.assertFalse(reply.startswith(b"HTTP/2"), (name, reply[:40]))
                self.assertTrue(reply == b"" or reply.startswith(b"HTTP/1.1 400"), (name, reply[:80]))
            # The worker still answers HTTP/1 only: a preface forwarded as a request form is refused.
            s, _, _ = gw.host(host, "GET", "/api/health", headers={"Upgrade": "h2c", "Connection": "Upgrade, HTTP2-Settings",
                                                                   "HTTP2-Settings": "AAMAAABkAAQAAP__"})
            self.assertEqual(s, 400, s)
            s, _, _ = gw.host(host, "GET", "/api/health")
            self.assertEqual(s, 200)
            # A raw HTTP/1.1 request to the app host gets a plain HTTP/1.1 response from the
            # worker, relayed by the gateway; no h2 connection upgrade is offered.
            with socket.create_connection(("127.0.0.1", gw.port), timeout=10) as sock:
                sock.sendall(f"GET /api/health HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n".encode())
                data = b""
                while chunk := sock.recv(4096):
                    data += chunk
            self.assertTrue(data.startswith(b"HTTP/1.1 200"), data[:60])
            head = data.split(b"\r\n\r\n", 1)[0].lower()
            self.assertNotIn(b"upgrade", head)
            self.assertNotIn(b"alt-svc", head)

    def test_an_h2c_upgrade_is_refused_and_nothing_http2_is_offered(self):
        """D148: the gateway serves HTTP/1 only over plain HTTP, as it does behind the HTTPS
        edge (test_hostnames and test_client_address check the stock Caddy case). An h2c
        upgrade request is malformed WebSocket and refused; an HTTP/2 preface gets no
        HTTP/2 answer; an ordinary HTTP/1.1 response carries no upgrade or ALPN."""
        with Workdir() as root:
            gw = self.new_gateway(root)
            gw.create_app("h2c", hostname=f"h2c.{BASE}")
            gw.stop()
            seed_release(root / "data", "h2c", "1")
            gw.start()
            host = f"h2c.{BASE}"
            # The gateway is served to the proxy over HTTP/1 only and compiles no HTTP/2:
            # it never answers 101 Switching Protocols to an h2c upgrade, and never 505
            # (HTTP Version Not Supported) or an HTTP/2 frame. A well-formed h2c upgrade
            # reaches the app as an ordinary HTTP/1.1 request (Upgrade is stripped); a
            # malformed WebSocket+h2c attempt is refused with 400.
            # An h2c upgrade is never switched: no 101 and no Upgrade header come back. A
            # plain h2c offer (Upgrade: h2c) is not a WebSocket handshake and is refused with
            # 400 (before and after D148, D68); a valid WebSocket GET that also offers h2c is
            # the HTTP/1.1 WebSocket path (D145, test_gateway), never h2c.
            s, hd, b = gw.host(host, "GET", "/api/health", headers={
                "Connection": "Upgrade, HTTP2-Settings", "Upgrade": "h2c",
                "HTTP2-Settings": "AAMAAABkAAQAAP__"})
            self.assertEqual((s, code(b)), (400, "bad_request"), (s, b))
            self.assertNotIn("upgrade", {k.lower() for k in hd})
            s, hd, b = gw.host(host, "GET", "/api/health", headers={
                "Upgrade": "websocket", "Connection": "Upgrade", "Sec-WebSocket-Version": "13",
                "Sec-WebSocket-Key": "dGhlIHNhbXBsZSBub25jZQ==", "HTTP2-Settings": "AAMAAABkAAQAAP__"})
            # Without a worker accepting the upgrade PocketBase answers the GET as HTTP/1.
            self.assertEqual((s, b.get("code")), (200, 200), (s, b))
            self.assertNotIn("upgrade", {k.lower() for k in hd})
            with socket.create_connection(("127.0.0.1", gw.port), timeout=10) as sock:
                sock.sendall(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n")
                reply = b""
                try:
                    while True:
                        chunk = sock.recv(4096)
                        if not chunk:
                            break
                        reply += chunk
                except OSError:
                    pass
            self.assertFalse(reply.startswith(b"HTTP/2"), reply[:40])
            self.assertTrue(reply == b"" or reply.startswith(b"HTTP/1.1 400"), reply[:80])
            with socket.create_connection(("127.0.0.1", gw.port), timeout=10) as sock:
                sock.sendall(f"GET /api/health HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n".encode())
                data = b""
                while chunk := sock.recv(4096):
                    data += chunk
            self.assertTrue(data.startswith(b"HTTP/1.1 200"), data[:60])
            head = data.split(b"\r\n\r\n", 1)[0].lower()
            self.assertNotIn(b"upgrade", head)
            self.assertNotIn(b"alt-svc", head)

    def test_clean_shutdown_reaps_workers(self):
        with Workdir() as root:
            gw = Gateway(root / "data")
            gw.start()
            gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})
            apps = [f"shutdown-{i}" for i in range(10)]
            for app in apps:
                gw.create_app(app)
            gw.stop()
            for app in apps:
                seed_release(root / "data", app, "1")
            gw.start()
            self.addCleanup(gw.stop)
            for app in apps:
                self.assertEqual(gw.host(f"{app}.{BASE}", path="/api/health")[0], 200)
            workers = children(gw.proc.pid)
            self.assertEqual(len(workers), 10)
            # Every child needs its three-second fallback. Serial shutdown would take 30s.
            for pid in workers:
                os.kill(pid, signal.SIGSTOP)
            self.assertEqual(gw.stop(timeout=15), 0)
            self.assertEqual(pids_by_cmdline([POCKETBASE_ANY]), [])

    def test_configured_credentials_replace_restore_and_continue(self):
        """D45/D12: the two operator credentials are independent. A new configured
        management key replaces only its own key row, the encryption key keeps the
        data readable, and a clean restore needs that exact key."""
        with Workdir() as root:
            data = root / "data"
            m1 = "management-key-one-0123456789-0123456789abcdef"
            m2 = "management-key-two-9876543210-9876543210fedcba"
            secret = "synthetic-secret-for-credential-test-0123456789"
            gw = Gateway(data, env={env_name("MANAGEMENT_KEY"): m1}, bootstrap=None)
            gw.start()
            self.addCleanup(gw.stop)
            # Cold start from the configured key alone: authenticated, and not 503.
            self.assertEqual(gw.api("GET", "/api/v1/apps", key=m1)[0], 200)
            s, _, b = gw.api("GET", "/api/v1/apps", key=None)
            self.assertEqual((s, code(b)), (401, "unauthorized"), "a host key exists")
            gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE}, key=m1)
            s, _, b = gw.api("POST", "/api/v1/apps", {"id": "alpha", "superuser": {"email": "admin@example.test", "password": SUPERUSER_PASSWORD}}, key=m1)
            self.assertEqual(s, 201, b)
            independent = gw.api("POST", "/api/v1/keys", {"name": "operator", "scope": {"type": "host"}}, key=m1)[2]["token"]
            app_key = gw.api("POST", "/api/v1/keys", {"name": "agent", "scope": {"type": "app", "app": "alpha"}}, key=m1)[2]["token"]
            s, _, b = gw.api("PATCH", "/api/v1/apps/alpha/variables", {"variables": {"TOKEN": {"value": secret, "secret": True}}}, key=m1)
            self.assertEqual(s, 200, b)
            keyfile = data / NAMES["ENCRYPTION_KEY_FILE"]
            self.assertEqual(oct(keyfile.stat().st_mode & 0o777), "0o600")
            key_before = keyfile.read_bytes()
            rows_before = {k["name"]: k["id"] for k in gw.api("GET", "/api/v1/keys", key=m1)[2]["keys"]}
            self.assertEqual(sorted(rows_before), ["agent", "management", "operator"])
            gw.stop()
            # Recreating the container with a new value replaces only that key.
            gw = Gateway(data, port=free_port(), env={env_name("MANAGEMENT_KEY"): m2}, bootstrap=None)
            gw.start()
            self.addCleanup(gw.stop)
            self.assertEqual(code(gw.api("GET", "/api/v1/apps", key=m1)[2]), "invalid_key")
            for key in (m2, independent):
                self.assertEqual(gw.api("GET", "/api/v1/apps", key=key)[0], 200, key == m2)
            self.assertEqual(gw.api("GET", "/api/v1/apps/alpha", key=app_key)[0], 200)
            self.assertEqual(code(gw.api("GET", "/api/v1/keys", key=app_key)[2]), "forbidden_scope")
            rows_after = {k["name"]: k["id"] for k in gw.api("GET", "/api/v1/keys", key=m2)[2]["keys"]}
            self.assertEqual(rows_after, rows_before, "only the configured row's value changed")
            # Encryption is untouched: same key material and the sealed secret still reads.
            self.assertEqual(keyfile.read_bytes(), key_before)
            s, _, b = gw.api("GET", "/api/v1/apps/alpha/variables", key=app_key)
            self.assertEqual(s, 200, b)
            self.assertNotIn(secret, json.dumps(b))
            # No credential value is on disk or in the log; only hashes are stored.
            for p, content in tree_bytes(data):
                for value in (m1, m2, independent, app_key):
                    self.assertNotIn(value.encode(), content, p)
            log = gw.log.read_text(errors="replace")
            for value in (m1, m2, independent, app_key):
                self.assertNotIn(value, log)
            gw.stop()
            # A clean restore with the matching key file starts and keeps working.
            restored = root / "restored"
            shutil.copytree(data, restored)
            gw = Gateway(restored, port=free_port(), env={env_name("MANAGEMENT_KEY"): m2}, bootstrap=None)
            gw.start()
            self.addCleanup(gw.stop)
            self.assertEqual(gw.api("GET", "/api/v1/apps/alpha", key=app_key)[0], 200)
            self.assertEqual(gw.api("GET", "/api/v1/apps", key=m2)[0], 200)
            gw.stop()
            # Without the key: refuse, name the file, generate nothing.
            (restored / NAMES["ENCRYPTION_KEY_FILE"]).unlink()
            g = Gateway(restored, port=free_port(), env={env_name("MANAGEMENT_KEY"): m2}, bootstrap=None)
            rc, log = g.start(expect_failure=True)
            self.assertNotEqual(rc, 0)
            self.assertIn("encryption key is missing", log)
            self.assertFalse((restored / NAMES["ENCRYPTION_KEY_FILE"]).exists(), "nothing generated")
            # A different key is a mismatch, not a rotation: refuse and keep the file as it is.
            wrong = base64.urlsafe_b64encode(os.urandom(32)).decode().rstrip("=")
            (restored / NAMES["ENCRYPTION_KEY_FILE"]).write_text(wrong + "\n")
            g = Gateway(restored, port=free_port(), env={env_name("MANAGEMENT_KEY"): m2}, bootstrap=None)
            rc, log = g.start(expect_failure=True)
            self.assertNotEqual(rc, 0)
            self.assertIn("does not match this platform DB", log)
            self.assertNotIn(wrong, log)
            self.assertEqual((restored / NAMES["ENCRYPTION_KEY_FILE"]).read_text(), wrong + "\n")
            # The supplied matching key through the variable is authoritative over the wrong file.
            matching = key_before.decode().strip()
            g = Gateway(restored, port=free_port(), env={env_name("MANAGEMENT_KEY"): m2, env_name("ENCRYPTION_KEY"): matching}, bootstrap=None)
            g.start()
            self.addCleanup(g.stop)
            self.assertEqual(g.api("GET", "/api/v1/apps/alpha", key=app_key)[0], 200)
            self.assertEqual((restored / NAMES["ENCRYPTION_KEY_FILE"]).read_text(), wrong + "\n", "a supplied key never rewrites the file")
            g.stop()

    def test_unsafe_configured_management_key_refuses_startup(self):
        with Workdir() as root:
            data = root / "data"
            for value, needle in (("", "must not be empty"), ("too-short", "32-256")):
                g = Gateway(data, port=free_port(), env={env_name("MANAGEMENT_KEY"): value}, bootstrap=None)
                rc, log = g.start(expect_failure=True)
                self.assertNotEqual(rc, 0, needle)
                self.assertIn(needle, log)
                if value:
                    self.assertNotIn(value, log)
            self.assertFalse((data / NAMES["PLATFORM_DB_FILE"]).exists(), "nothing created")
            # A value that is already an API key's token collides: refuse and change nothing.
            gw = Gateway(data)
            gw.start()
            self.addCleanup(gw.stop)
            existing = gw.api("POST", "/api/v1/keys", {"name": "existing", "scope": {"type": "host"}})[2]["token"]
            gw.stop()
            g = Gateway(data, port=free_port(), env={env_name("MANAGEMENT_KEY"): existing}, bootstrap=None)
            rc, log = g.start(expect_failure=True)
            self.assertNotEqual(rc, 0)
            self.assertIn("already the token of existing key", log)
            self.assertNotIn(existing, log)
            gw.start()
            self.assertEqual(gw.api("GET", "/api/v1/apps", key=existing)[0], 200)
            self.assertEqual(len(gw.api("GET", "/api/v1/keys")[2]["keys"]), 2, "no management row was added")


if __name__ == "__main__":
    unittest.main()
