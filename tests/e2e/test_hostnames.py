"""D51: generated and custom hostnames against stock PocketBase.

Real workers, real PocketBase, ordinary clients. The HTTPS case uses stock Caddy exactly as
the documented Caddyfile does (a site per name, `reverse_proxy` to the gateway's plain-HTTP
port) and, like the client-address lane, is skipped and reported when no Caddy binary is
supplied. Everything else is hermetic.
"""

import hashlib
import json
import os
import shutil
import socket
import ssl
import subprocess
import unittest
from pathlib import Path

from harness import (MGMT_HOST, SUPERUSER_PASSWORD, Gateway, Workdir, code, free_port, http, note,
                     wait_for, worker_pid, zip_release)
from test_client_address import CADDY, Procs, _Proc
from test_phase5 import BASE, export, import_app
from test_backups import read_data as read_marker
from test_backups import write_data as write_marker

HOST = f"notes.{BASE}"
CUSTOM = "notes.custom.example.org"
AUTH = "/api/collections/_superusers/auth-with-password"
CREDENTIALS = {"identity": "admin@example.test", "password": SUPERUSER_PASSWORD}


def settings_fingerprint(gw, host):
    """PocketBase's own settings as its superuser sees them, minus the fields that change
    on every read. Equal fingerprints mean the platform changed nothing in PocketBase."""
    s, _, auth = http(gw.port, "POST", AUTH, host, CREDENTIALS)
    assert s == 200, (s, auth)
    s, _, body = http(gw.port, "GET", "/api/settings", host, headers={"Authorization": auth["token"]})
    assert s == 200, (s, body)
    body.pop("updated", None)
    return hashlib.sha256(json.dumps(body, sort_keys=True).encode()).hexdigest(), body


class Hostnames(unittest.TestCase):
    def setUp(self):
        self.work = Workdir()
        self.root = self.work.__enter__()
        self.procs = Procs()

    def tearDown(self):
        self.procs.stop_all()
        self.work.__exit__()

    def deploy(self, name="gw", env=None, hostnames=None, base=BASE):
        gw = self.procs.add(Gateway(self.root / name, env=env))
        gw.start()
        if base:
            self.assertEqual(gw.api("PATCH", "/api/v1/host/settings", {"base_domain": base})[0], 200)
        body = {"id": "notes", "superuser": {"email": "admin@example.test", "password": SUPERUSER_PASSWORD}}
        if hostnames:
            body["hostnames"] = hostnames
        s, _, app = gw.api("POST", "/api/v1/apps", body)
        self.assertEqual(s, 201, app)
        self.assertEqual(gw.upload("notes", zip_release("notes-v1"))[0], 201)
        self.assertEqual(gw.set_vars("notes", {"NOTES_GREETING": {"value": "hostnames"}, "PLATFORM_ADMIN_UI": {"value": "on"}})[0], 200)
        s, _, b = gw.activate("notes", "1.0.0")
        self.assertEqual(s, 200, b)
        return gw, app

    def test_base_layouts_and_one_app_on_every_name(self):
        """Without an app base the management hostname is the base; with one, that is."""
        gw, app = self.deploy(base=None, hostnames=[CUSTOM])
        generated = "notes." + gw.mgmt_host
        self.assertEqual((app["hostname"], [h["kind"] for h in app["hostnames"]]),
                         (generated, ["generated", "custom"]))
        # Both names reach the same PocketBase: one login works on either.
        for host in (generated, CUSTOM):
            s, _, b = http(gw.port, "POST", AUTH, host, CREDENTIALS)
            self.assertEqual(s, 200, (host, b))
        # An explicit app base adds its own name beside it; nothing already routed breaks.
        self.assertEqual(gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})[0], 200)
        for host in (generated, HOST, CUSTOM):
            self.assertEqual(http(gw.port, "GET", "/api/health", host)[0], 200, host)
        s, _, app = gw.api("GET", "/api/v1/apps/notes")
        self.assertEqual([(h["hostname"], h["kind"]) for h in app["hostnames"]],
                         [(generated, "retained"), (HOST, "generated"), (CUSTOM, "custom")])
        self.assertEqual(app["hostname"], generated, "the primary does not move on its own")
        # The documented way to retire a retained name.
        s, _, b = gw.api("PUT", "/api/v1/apps/notes/primary-hostname", {"hostname": HOST})
        self.assertEqual((s, b["hostname"]), (200, HOST), b)
        s, _, b = gw.api("DELETE", f"/api/v1/apps/notes/hostnames/{generated}")
        self.assertEqual(s, 200, b)
        s, _, b = http(gw.port, "GET", "/api/health", generated)
        self.assertEqual((s, code(b)), (404, "unknown_host"))

    def test_primary_switch_leaves_pocketbase_and_the_worker_alone(self):
        gw, app = self.deploy(hostnames=[CUSTOM])
        self.assertEqual(app["hostname"], HOST)
        before, settings = settings_fingerprint(gw, HOST)
        pid = worker_pid(gw.app_port("notes"))
        self.assertIsNotNone(pid, "the login woke the worker")
        s, _, b = gw.api("PUT", "/api/v1/apps/notes/primary-hostname", {"hostname": CUSTOM})
        self.assertEqual((s, b["hostname"]), (200, CUSTOM), b)
        self.assertEqual(worker_pid(gw.app_port("notes")), pid, "no restart")
        # Both names still serve, nothing is redirected, and PocketBase's own settings
        # (Application URL, hooks, OAuth, mail) are byte-for-byte what they were.
        for host in (HOST, CUSTOM):
            s, headers, _ = http(gw.port, "GET", "/api/health", host)
            self.assertEqual(s, 200, host)
            self.assertFalse(headers.get("location"), "no redirect")
            self.assertEqual(settings_fingerprint(gw, host)[0], before, host)
        s, _, b = gw.api("PUT", "/api/v1/apps/notes/primary-hostname", {"hostname": "unrouted.example.org"})
        self.assertEqual((s, code(b)), (404, "hostname_not_found"))
        # Adding and removing another name does not restart it either.
        self.assertEqual(gw.api("POST", "/api/v1/apps/notes/hostnames", {"hostname": "x.example.org"})[0], 200)
        self.assertEqual(gw.api("DELETE", "/api/v1/apps/notes/hostnames/x.example.org")[0], 200)
        self.assertEqual(worker_pid(gw.app_port("notes")), pid)
        self.assertEqual(settings_fingerprint(gw, HOST)[0], before)
        note(self, f"appURL stays {settings['meta'].get('appURL')!r}")

    def test_deploy_key_manages_external_names_and_never_the_base_range(self):
        """D92: through the normal API against a real PocketBase worker. A Create-enabled
        app-set key creates and deploys an app, adds an external name, promotes it, and
        removes it — the generated name stays live throughout and becomes primary again.
        The base apex, its subdomains, a non-Deploy key and another app's key are refused;
        the host key keeps every right."""
        gw = self.procs.add(Gateway(self.root / "gw"))
        gw.start()
        self.assertEqual(gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})[0], 200)
        self.assertEqual(gw.api("POST", "/api/v1/apps", {"id": "other"})[0], 201)

        s, _, b = gw.api("POST", "/api/v1/keys", {"name": "creator", "scope": {
            "type": "apps", "apps": [], "app_management": {"create_apps": True, "max_apps": 1}}})
        self.assertEqual(s, 201, b)
        key = b["token"]
        s, _, app = gw.api("POST", "/api/v1/apps", {"id": "shop"}, key=key)
        self.assertEqual(s, 201, app)
        # The app-creating key cannot set a superuser; the host adds one after creation.
        s, _, b = gw.api("POST", "/api/v1/apps/shop/superusers", {"email": "admin@example.test",
                                                                   "password": SUPERUSER_PASSWORD})
        self.assertEqual(s, 201, b)
        generated = "shop." + BASE
        self.assertEqual(app["hostname"], generated)

        # The key uploads and activates a release: it holds the Deploy bundle on its app.
        self.assertEqual(gw.set_vars("shop", {"NOTES_GREETING": {"value": "d92"}}, key=key)[0], 200)
        # The host enables the native admin UI for the PocketBase login below.
        self.assertEqual(gw.set_vars("shop", {"PLATFORM_ADMIN_UI": {"value": "on"}})[0], 200)
        s, _, b = gw.upload("shop", zip_release("notes-v1"), key=key)
        self.assertEqual(s, 201, b)
        s, _, b = gw.activate("shop", "1.0.0", key=key)
        self.assertEqual(s, 200, b)
        for host in (generated,):
            self.assertEqual(http(gw.port, "GET", "/api/health", host)[0], 200, host)

        # Add an external name through the normal hostname API.
        s, _, b = gw.api("POST", "/api/v1/apps/shop/hostnames", {"hostname": "Shop.External.Org."}, key=key)
        self.assertEqual(s, 200, b)
        self.assertEqual([(h["hostname"], h["kind"], h["primary"]) for h in b["hostnames"]],
                         [(generated, "generated", True), ("shop.external.org", "custom", False)])
        # Both names serve the same live PocketBase worker.
        for host in (generated, "shop.external.org"):
            s, _, auth = http(gw.port, "POST", AUTH, host, CREDENTIALS)
            self.assertEqual(s, 200, (host, auth))

        # Promote the external name: both names stay live, no redirect.
        s, _, b = gw.api("PUT", "/api/v1/apps/shop/primary-hostname", {"hostname": "shop.external.org"}, key=key)
        self.assertEqual((s, b["hostname"]), (200, "shop.external.org"), b)
        for host in (generated, "shop.external.org"):
            s, headers, _ = http(gw.port, "GET", "/api/health", host)
            self.assertEqual(s, 200, host)
            self.assertFalse(headers.get("location"), host)

        # The base apex, its subdomains and the generated name are refused to the key.
        for host in (BASE, "anything." + BASE, "deep.sub." + BASE, generated):
            for method, path, body in [
                ("POST", "/api/v1/apps/shop/hostnames", {"hostname": host}),
                ("PUT", "/api/v1/apps/shop/primary-hostname", {"hostname": host}),
                ("DELETE", f"/api/v1/apps/shop/hostnames/{host}", None),
            ]:
                s, _, b = gw.api(method, path, body, key=key)
                self.assertEqual((s, code(b)), (403, "forbidden_scope"), (method, path, b))
        # A lookalike suffix is an ordinary external name.
        s, _, b = gw.api("POST", "/api/v1/apps/shop/hostnames", {"hostname": "not" + BASE}, key=key)
        self.assertEqual(s, 200, b)
        self.assertEqual(gw.api("DELETE", f"/api/v1/apps/shop/hostnames/not{BASE}", key=key)[0], 200)

        # Another app's Deploy key cannot reach shop.
        s, _, b = gw.api("POST", "/api/v1/keys", {"name": "other", "scope": {"type": "app", "app": "other"}})
        self.assertEqual(s, 201, b)
        other = b["token"]
        for method, path, body in [
            ("POST", "/api/v1/apps/shop/hostnames", {"hostname": "x.example.org"}),
            ("PUT", "/api/v1/apps/shop/primary-hostname", {"hostname": "shop.external.org"}),
            ("DELETE", "/api/v1/apps/shop/hostnames/shop.external.org", None),
        ]:
            s, _, b = gw.api(method, path, body, key=other)
            self.assertEqual((s, code(b)), (404, "app_not_found"), (method, path, b))

        # Remove the primary external name: the generated name becomes primary and keeps live.
        s, _, b = gw.api("DELETE", "/api/v1/apps/shop/hostnames/shop.external.org", key=key)
        self.assertEqual((s, b["hostname"]), (200, generated), b)
        self.assertEqual([(h["hostname"], h["kind"], h["primary"]) for h in b["hostnames"]],
                         [(generated, "generated", True)])
        s, _, b = http(gw.port, "GET", "/api/health", generated)
        self.assertEqual(s, 200, b)
        s, _, b = http(gw.port, "GET", "/api/health", "shop.external.org")
        self.assertEqual((s, code(b)), (404, "unknown_host"), b)

        # A key on the app without Deploy (Upload Releases only) is refused everywhere.
        s, _, b = gw.api("POST", "/api/v1/keys", {"name": "uploader", "scope": {
            "type": "apps", "apps": [{"app": "shop", "permissions": {"upload_releases": True, "deploy": False}}]}})
        self.assertEqual(s, 201, b)
        uploader = b["token"]
        for method, path, body in [
            ("POST", "/api/v1/apps/shop/hostnames", {"hostname": "x.example.org"}),
            ("PUT", "/api/v1/apps/shop/primary-hostname", {"hostname": "shop.external.org"}),
            ("DELETE", "/api/v1/apps/shop/hostnames/shop.external.org", None),
        ]:
            s, _, b = gw.api(method, path, body, key=uploader)
            self.assertEqual((s, code(b)), (403, "forbidden_scope"), (method, path, b))

        # The host key keeps every right: a name in the base range, and the existing
        # refusal to remove a primary until it is reset.
        s, _, b = gw.api("POST", "/api/v1/apps/shop/hostnames", {"hostname": "hosts." + BASE})
        self.assertEqual(s, 200, b)
        self.assertEqual(http(gw.port, "GET", "/api/health", "hosts." + BASE)[0], 200)
        s, _, b = gw.api("PUT", "/api/v1/apps/shop/primary-hostname", {"hostname": "hosts." + BASE})
        self.assertEqual((s, b["hostname"]), (200, "hosts." + BASE), b)
        s, _, b = gw.api("DELETE", f"/api/v1/apps/shop/hostnames/hosts.{BASE}")
        self.assertEqual((s, code(b)), (409, "hostname_primary"), b)
        self.assertEqual(gw.api("DELETE", f"/api/v1/apps/shop/hostnames/{generated}")[0], 409,
                         "the generated name cannot be removed by the host either")
        self.assertEqual(gw.api("PUT", "/api/v1/apps/shop/primary-hostname", {"hostname": generated})[0], 200)
        self.assertEqual(gw.api("DELETE", f"/api/v1/apps/shop/hostnames/hosts.{BASE}")[0], 200)

    def test_import_reports_every_conflict_and_claims_nothing(self):
        gw, _ = self.deploy()
        s, _, other = gw.api("POST", "/api/v1/apps", {"id": "other", "hostnames": ["copy." + BASE, "other.example.org"]})
        self.assertEqual(s, 201, other)
        s, _, blob = export(gw, key=gw.bootstrap, host=gw.mgmt_host)
        self.assertEqual((s, blob[:2]), (200, b"PK"))
        before = gw.api("GET", "/api/v1/apps")[2]
        counter = "SELECT value FROM meta WHERE key = 'next_app_uid'"
        with gw.db() as c:
            next_uid = c.execute(counter).fetchone()[0]
        # The id derives `copy.<base>`, which `other` owns, and a custom name is `other`'s too.
        s, _, b = import_app(gw, blob, key=gw.bootstrap, id="copy",
                             hostnames=["other.example.org", gw.mgmt_host])
        self.assertEqual((s, code(b)), (409, "hostname_taken"), b)
        conflicts = sorted((c["hostname"], c["reason"], c["owner"]) for c in b["error"]["details"]["conflicts"])
        self.assertEqual(conflicts, sorted([
            ("copy." + BASE, "owned_by_app", "other"),
            ("other.example.org", "owned_by_app", "other"),
            (gw.mgmt_host, "management_host", None)]), b)
        self.assertEqual(gw.api("GET", "/api/v1/apps")[2], before, "nothing was imported or claimed")
        self.assertFalse((gw.data / "apps" / "copy").exists())
        with gw.db() as c:
            self.assertEqual(c.execute(counter).fetchone()[0], next_uid, "known conflicts must not burn an identity")
        # The exported names are never claimed: importing under a free id works, and a name
        # the source app held does not follow it.
        s, _, b = import_app(gw, blob, key=gw.bootstrap, id="fresh", hostnames=["fresh.example.org"])
        self.assertEqual((s, b["hostname"]), (201, "fresh." + BASE), b)
        self.assertEqual([h["hostname"] for h in b["hostnames"]], ["fresh." + BASE, "fresh.example.org"])
        self.assertEqual(code(http(gw.port, "GET", "/", "ghost." + BASE)[2]), "unknown_host")

    def test_upgrade_keeps_existing_routes(self):
        """A database written by the previous version (one hostname per app) keeps every route."""
        gw, _ = self.deploy(hostnames=[CUSTOM])
        gw.stop()
        with gw.db() as c:
            # Put the schema back as the previous version had it: one `apps.hostname`, the old
            # setting row, no routing table, no later release column. Everything else is untouched.
            c.execute("UPDATE apps SET hostname = ? WHERE id = 'notes'", (CUSTOM,))
            c.execute("DROP TABLE storage_samples")
            c.execute("DROP TABLE app_hostnames")
            c.execute("ALTER TABLE releases DROP COLUMN activated_at")  # D85, migration 19
            c.execute("ALTER TABLE releases DROP COLUMN notes")
            c.execute("DROP TRIGGER assign_app_uuid")
            c.execute("DROP TRIGGER immutable_app_uuid")
            c.execute("DROP INDEX apps_uuid")
            c.execute("ALTER TABLE apps DROP COLUMN app_uuid")
            c.execute("ALTER TABLE apps DROP COLUMN pocketbase")  # D84, migration 18
            c.execute("ALTER TABLE apps DROP COLUMN custom_runtime")  # D135
            # Later migrations' tables must not survive the rewind either: a real version 7
            # database never had them (nor D60's key_app_scopes), and a truthful user_version
            # is what migration assumes.
            c.execute("DROP TABLE IF EXISTS app_restore_state")
            c.execute("DROP TABLE IF EXISTS app_backups")
            c.execute("DROP TABLE IF EXISTS app_backup_settings")
            c.execute("DROP TABLE IF EXISTS backup_schedules")
            c.execute("DROP TABLE IF EXISTS backup_policy")
            c.execute("DROP TABLE IF EXISTS key_app_management")
            c.execute("DROP TABLE IF EXISTS key_app_scopes")
            c.execute("DROP TABLE IF EXISTS admin_grants")
            c.execute("DROP TABLE IF EXISTS app_mail")
            c.execute("DROP TABLE IF EXISTS host_mail")
            c.execute("PRAGMA user_version = 7")
            c.execute("INSERT INTO app_variables(app_id,name,value,secret,updated_at) VALUES('notes','PLATFORM_HOSTNAME',?,0,'t')", (CUSTOM,))
            # Pre-pin apps ran 0.43.1, the one bundled version before pins (D84).
            for v, m in c.execute("SELECT version, manifest FROM releases WHERE app_id='notes'").fetchall():
                d = json.loads(m)
                d["pocketbase"] = "0.43.1"
                c.execute("UPDATE releases SET manifest=? WHERE app_id='notes' AND version=?", (json.dumps(d), v))
        gw.start()
        s, _, app = gw.api("GET", "/api/v1/apps/notes")
        self.assertEqual((app["hostname"], [(h["hostname"], h["kind"]) for h in app["hostnames"]]),
                         (CUSTOM, [(CUSTOM, "custom"), (HOST, "generated")]), app)
        for host in (CUSTOM, HOST):
            self.assertEqual(http(gw.port, "POST", AUTH, host, CREDENTIALS)[0], 200, host)
        s, _, b = gw.api("PATCH", "/api/v1/apps/notes/variables", {"variables": {"PLATFORM_HOSTNAME": {"value": "x.example.org"}}})
        self.assertEqual((s, code(b)), (422, "unsupported_setting"))

    def test_stock_caddy_https_generated_and_custom_names(self):
        """Two HTTPS sites to one app; the generated URL signs in while the custom name is
        not reachable (no DNS for it) and not yet known to the platform."""
        if not CADDY or not (os.path.exists(CADDY) or shutil.which(CADDY)):
            note(self, "no Caddy (E2E_CADDY_BIN): the stock-HTTPS case did not run")
            raise unittest.SkipTest("no Caddy binary (E2E_CADDY_BIN); the HTTPS case did not run")
        gw, _ = self.deploy("caddy")
        port, http_port = free_port(), free_port()
        # The proxy is configured ahead of the platform: a site per name, as an operator
        # would have done before the custom name exists anywhere.
        # This is the shipped examples/Caddyfile. Only what a test host needs is added to its global
        # options: certificates from Caddy's own CA and a free port for the HTTP redirect.
        shipped = Path("/opt/tests/Caddyfile").read_text()
        self.assertEqual(shipped.count("\n{\n\tservers {"), 1)
        caddyfile = self.root / "Caddyfile"
        caddyfile.write_text(shipped.replace(
            "\n{\n\tservers {", "\n{\n\tlocal_certs\n\thttp_port %d\n\tservers {" % http_port))
        log = open(self.root / "caddy.log", "wb")
        proxy = subprocess.Popen(
            [CADDY, "run", "--config", str(caddyfile), "--adapter", "caddyfile"], stdout=log, stderr=log,
            env={"PATH": "/usr/bin:/bin", "HOME": str(self.root), "XDG_DATA_HOME": str(self.root / "xdg"),
                 "XDG_CONFIG_HOME": str(self.root / "cfg"), "TMPDIR": str(self.root),
                 "GATEWAY": f"127.0.0.1:{gw.port}", "MANAGEMENT_HOST": f"https://{MGMT_HOST}:{port}",
                 "APP_HOSTS": f"https://{HOST}:{port}, https://{CUSTOM}:{port}"})
        self.procs.add(_Proc(proxy))

        def tls_get(sni, method="GET", path="/api/health", body=None):
            # Only the generated name is ever connected by name: the client reaches the proxy
            # by address with the site name in SNI and Host, as a browser would after DNS.
            ctx = ssl.create_default_context()
            ctx.check_hostname = False
            ctx.verify_mode = ssl.CERT_NONE
            sock = ctx.wrap_socket(socket.create_connection(("127.0.0.1", port), timeout=15), server_hostname=sni)
            payload = json.dumps(body).encode() if body is not None else b""
            head = f"{method} {path} HTTP/1.1\r\nHost: {sni}\r\nConnection: close\r\n"
            if body is not None:
                head += f"Content-Type: application/json\r\nContent-Length: {len(payload)}\r\n"
            sock.sendall(head.encode() + b"\r\n" + payload)
            data = b""
            while chunk := sock.recv(65536):
                data += chunk
            sock.close()
            top, _, rest = data.partition(b"\r\n\r\n")
            status = int(top.split(b" ", 2)[1])
            if b"transfer-encoding: chunked" in top.lower():
                body, out = rest, b""
                while body:
                    size, _, body = body.partition(b"\r\n")
                    n = int(size.split(b";")[0] or b"0", 16)
                    if not n:
                        break
                    out, body = out + body[:n], body[n + 2:]
                rest = out
            try:
                return status, json.loads(rest)
            except ValueError:
                return status, rest

        def serving():
            if proxy.poll() is not None:
                note(self, (self.root / "caddy.log").read_text(errors="replace")[-1500:])
                self.fail("Caddy exited before serving")
            try:
                ctx = ssl.create_default_context()
                ctx.check_hostname = False
                ctx.verify_mode = ssl.CERT_NONE
                ctx.wrap_socket(socket.create_connection(("127.0.0.1", port), timeout=5), server_hostname=HOST).close()
                return True
            except OSError:
                return False
        wait_for(serving, 40, "Caddy is proxying")

        # 1. A fresh sign-in through the generated HTTPS URL, with the custom name unreachable.
        s, auth = tls_get(HOST, "POST", AUTH, CREDENTIALS)
        self.assertEqual(s, 200, auth)
        self.assertTrue(auth.get("token"))
        # The custom site exists in the proxy but the platform does not route it yet.
        s, b = tls_get(CUSTOM)
        self.assertEqual((s, code(b)), (404, "unknown_host"), b)
        # 2. Add the custom name: the same app now answers on both HTTPS routes.
        self.assertEqual(gw.api("POST", "/api/v1/apps/notes/hostnames", {"hostname": CUSTOM})[0], 200)
        for sni in (HOST, CUSTOM):
            s, b = tls_get(sni)
            self.assertEqual(s, 200, (sni, b))
        s, auth2 = tls_get(CUSTOM, "POST", AUTH, CREDENTIALS)
        self.assertEqual(s, 200, auth2)
        # 3. The edge requirement of docs/proxy.md: a request whose target names another
        # host than the TLS server name, and CONNECT, are refused by the proxy (stock Caddy would
        # otherwise route an absolute-form target by its authority and the gateway would never see
        # the absolute form), while a matching authority is just an ordinary request.
        def tls_raw(sni, request):
            ctx = ssl.create_default_context()
            ctx.check_hostname = False
            ctx.verify_mode = ssl.CERT_NONE
            sock = ctx.wrap_socket(socket.create_connection(("127.0.0.1", port), timeout=15), server_hostname=sni)
            sock.sendall(request.encode())
            data = b""
            try:
                while chunk := sock.recv(65536):
                    data += chunk
            except OSError:
                pass
            sock.close()
            return data.decode(errors="replace")
        # The management site works on its own name, and only there.
        self.assertEqual(tls_get(MGMT_HOST, path="/api/v1/info")[0], 200)
        for request in (f"GET https://{MGMT_HOST}:{port}/api/v1/info HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\r\n",
                        f"GET /api/v1/info HTTP/1.1\r\nHost: {MGMT_HOST}\r\nConnection: close\r\n\r\n",
                        f"GET https://{CUSTOM}:{port}/api/v1/info HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\r\n",
                        f"GET /api/v1/info HTTP/1.1\r\nHost: {CUSTOM}\r\nConnection: close\r\n\r\n",
                        f"CONNECT example.com:443 HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\r\n"):
            reply = tls_raw(HOST, request)
            self.assertTrue(reply.startswith(("HTTP/1.1 400", "HTTP/1.1 421")) or reply == "", reply[:120])
        reply = tls_raw(HOST, f"GET https://{HOST}:{port}/api/health HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\r\n")
        self.assertTrue(reply.startswith("HTTP/1.1 200"), reply[:120])
        # D148: the HTTPS edge offers HTTP/2 to clients, and the gateway behind it is HTTP/1
        # only. Stock Caddy accepts the h2 connection and speaks HTTP/2 itself (its SETTINGS
        # frame comes back, not an HTTP/1 answer): every forward hop to the gateway and the
        # worker stays HTTP/1.1.
        ctx = ssl.create_default_context()
        ctx.check_hostname = False
        ctx.verify_mode = ssl.CERT_NONE
        ctx.set_alpn_protocols(["h2", "http/1.1"])
        with socket.create_connection(("127.0.0.1", port), timeout=15) as raw:
            with ctx.wrap_socket(raw, server_hostname=HOST) as tls:
                self.assertEqual(tls.selected_alpn_protocol(), "h2",
                                 "stock Caddy offers HTTP/2 to HTTPS clients")
                tls.sendall(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n")
                frames = b""
                try:
                    while len(frames) < 9:
                        chunk = tls.recv(64)
                        if not chunk:
                            break
                        frames += chunk
                except OSError:
                    pass
                self.assertFalse(frames.startswith(b"HTTP/1."), frames[:16])
                self.assertTrue(frames == b"" or frames[3] == 4, frames[:16])  # a SETTINGS frame
        # The same app still answers a plain HTTPS request (HTTP/1.1) through the same edge.
        s, b = tls_get(HOST)
        self.assertEqual(s, 200, b)

    def test_wildcard_caddy_serves_an_app_created_later(self):
        """examples/Caddyfile.wildcard: with a base domain set, the app ID becomes the address and a
        new app is served over HTTPS without touching the proxy or its certificate."""
        if not CADDY or not (os.path.exists(CADDY) or shutil.which(CADDY)):
            note(self, "no Caddy (E2E_CADDY_BIN): the wildcard-HTTPS case did not run")
            raise unittest.SkipTest("no Caddy binary (E2E_CADDY_BIN); the wildcard case did not run")
        # D151: no MANAGEMENT_HOST, so BASE_DOMAIN also names the dashboard,
        # cargopants.<BASE>, which the one wildcard covers with every app.
        dashboard = f"cargopants.{BASE}"
        gw = self.procs.add(Gateway(self.root / "wild", mgmt_host=None, env={"BASE_DOMAIN": BASE}))
        gw.mgmt_host = dashboard
        gw.start()
        port, http_port = free_port(), free_port()
        # The shipped file, with one line replaced: the certificate comes from Caddy's own CA,
        # not from a DNS challenge.
        shipped = Path("/opt/tests/Caddyfile.wildcard").read_text()
        dns = "\tacme_dns cloudflare {env.CLOUDFLARE_API_TOKEN}\n"
        self.assertEqual(shipped.count(dns), 1)
        caddyfile = self.root / "Caddyfile.wildcard"
        caddyfile.write_text(shipped.replace(dns, f"\tlocal_certs\n\thttp_port {http_port}\n"))
        log = open(self.root / "caddy.log", "wb")
        proxy = subprocess.Popen(
            [CADDY, "run", "--config", str(caddyfile), "--adapter", "caddyfile"], stdout=log, stderr=log,
            env={"PATH": "/usr/bin:/bin", "HOME": str(self.root), "XDG_DATA_HOME": str(self.root / "xdg"),
                 "XDG_CONFIG_HOME": str(self.root / "cfg"), "TMPDIR": str(self.root),
                 "GATEWAY": f"127.0.0.1:{gw.port}", "MANAGEMENT_HOST": f"https://{dashboard}:{port}",
                 "APP_WILDCARD": f"https://*.{BASE}:{port}"})
        self.procs.add(_Proc(proxy))
        ca = self.root / "xdg/caddy/pki/authorities/local/root.crt"

        def get(sni, path="/api/health", host=None):
            # Verified: the certificate must really cover the name.
            context = ssl.create_default_context(cafile=str(ca))
            with context.wrap_socket(socket.create_connection(("127.0.0.1", port), timeout=30),
                                     server_hostname=sni) as sock:
                sock.sendall(f"GET {path} HTTP/1.1\r\nHost: {host or sni}\r\nConnection: close\r\n\r\n".encode())
                data = b""
                while chunk := sock.recv(65536):
                    data += chunk
            return int(data.split(b" ", 2)[1]), data.decode(errors="replace")

        def serving():
            if proxy.poll() is not None:
                note(self, (self.root / "caddy.log").read_text(errors="replace")[-1500:])
                self.fail("Caddy exited before serving")
            try:
                return get(f"shop.{BASE}")[0] == 404
            except OSError:  # no CA file or certificate yet
                return False
        wait_for(serving, 40, "Caddy serves the wildcard; no app has the name yet")

        gw.create_app("shop")
        self.assertEqual(gw.set_vars("shop", {"NOTES_GREETING": {"value": "wildcard hello"}})[0], 200)
        self.assertEqual(gw.upload("shop", zip_release("notes-v1"))[0], 201)
        s, _, b = gw.activate("shop", "1.0.0")
        self.assertEqual(s, 200, b)
        self.assertEqual(get(f"shop.{BASE}")[0], 200)
        # The management API stays on its own name.
        self.assertEqual(get(dashboard, "/api/v1/info")[0], 200)
        self.assertEqual(get(f"shop.{BASE}", "/api/v1/info", host=dashboard)[0], 421)


if __name__ == "__main__":
    unittest.main()
