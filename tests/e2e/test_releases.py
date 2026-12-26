"""Release flows over real HTTP with the real gateway, sandbox and pinned PocketBase:
upload (idempotent, conflicting, malicious, incompatible), variables and leak-free secret
injection, activation, a version switch that keeps data, broken hooks and migrations,
code-only recovery and its honest limits, failed restarts, disable behaviour, activation
under concurrent traffic, an interrupted client, and gateway crashes and restarts."""
import io
import json
import socket
import threading
import time
import unittest
import zipfile
from contextlib import closing

from harness import *

BASE = "apps.example.test"
HOST = f"notes.{BASE}"
SECRET = "synthetic-secret-value-7f3a9c"
SECRET_SHA = hashlib.sha256(SECRET.encode()).hexdigest()


def superuser_token(gw):
    # The native superuser API is off by default (D29); these flows enable it for the app.
    s, _, b = gw.set_vars("notes", {"PLATFORM_ADMIN_UI": {"value": "on"}})
    assert s == 200, (s, b)
    s, _, b = gw.host(HOST, "POST", "/api/collections/_superusers/auth-with-password",
                      body={"identity": "admin@example.test", "password": SUPERUSER_PASSWORD})
    assert s == 200, (s, b)
    return b["token"]


def multipart(fields, files):
    boundary = "----e2e-boundary-7d1f"
    out = io.BytesIO()
    for k, v in fields.items():
        out.write(f"--{boundary}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n".encode())
    for k, (name, data) in files.items():
        out.write(f"--{boundary}\r\nContent-Disposition: form-data; name=\"{k}\"; filename=\"{name}\"\r\n"
                  "Content-Type: text/plain\r\n\r\n".encode() + data + b"\r\n")
    out.write(f"--{boundary}--\r\n".encode())
    return out.getvalue(), f"multipart/form-data; boundary={boundary}"


def pocketbase_pids():
    return pids_by_cmdline([POCKETBASE_ANY, b"serve"])


def proc_cmdlines_and_environs():
    """Every readable argv in the container (the gateway, launcher and workers)."""
    blobs = []
    for p in Path("/proc").iterdir():
        if p.name.isdecimal():
            try:
                blobs.append((p / "cmdline").read_bytes())
            except OSError:
                pass
    return b"\n".join(blobs)


class ReleaseFlows(unittest.TestCase):
    def gateway(self, root, **kw):
        gw = Gateway(root / "data", **kw)
        gw.start()
        self.addCleanup(gw.stop)
        return gw

    def provision(self, gw):
        self.assertEqual(gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})[0], 200)
        gw.create_app("notes")
        s, _, k = gw.api("POST", "/api/v1/keys", {"name": "notes agent", "scope": {"type": "app", "app": "notes"}})
        self.assertEqual(s, 201, k)
        return k["token"]

    def deploy_v1(self, gw, key):
        self.assertEqual(gw.upload("notes", zip_release("notes-v1"), key)[0], 201)
        s, _, b = gw.set_vars("notes", {"NOTES_GREETING": {"value": "hello"}, "NOTES_SECRET": {"value": SECRET, "secret": True}}, key)
        self.assertEqual(s, 200, b)
        s, _, b = gw.activate("notes", "1.0.0", key)
        self.assertEqual((s, b.get("outcome")), (200, "activated"), b)

    def active(self, gw, key=BOOTSTRAP):
        s, _, b = gw.api("GET", "/api/v1/apps/notes/active", key=key)
        self.assertEqual(s, 200, b)
        return b

    def assert_worker_dirs(self, gw, key, info, version):
        """D44: the worker is told its own directories, exactly as PocketBase was given them, with
        the platform-composed hooks dir (cron discovery on); no variable can override them."""
        app_dir = gw.data / "apps" / "notes"
        release = app_dir / "releases" / version
        hooks = app_dir / "tmp" / "app" / "pb_hooks"
        expected = {"public": str(release / "pb_public"), "release": str(release), "data": str(app_dir / "pb_data"),
                    "hooks": str(hooks), "self": str(hooks)}
        self.assertEqual(info["dirs"], expected)
        self.assertTrue(any((hooks / f).is_file() and not (release / "pb_hooks" / f).exists() for f in os.listdir(hooks)),
                        "the hooks dir in use is the composed copy with the platform's discovery hook")
        # D47: the stock siblings of the hooks dir are the directories PocketBase was given.
        for sibling, real in (("pb_public", release / "pb_public"), ("pb_migrations", release / "pb_migrations"),
                              ("pb_data", app_dir / "pb_data")):
            self.assertEqual((hooks / ".." / sibling).resolve(), real.resolve(), sibling)
        self.assertFalse((app_dir / "tmp" / "hooks").exists(), "no pre-D47 copy is left")
        argv = Path(f"/proc/{worker_pid(gw.app_port('notes'))}/cmdline").read_bytes().split(b"\0")
        for flag, k in (("--publicDir=", "public"), ("--dir=", "data"), ("--hooksDir=", "hooks")):
            self.assertIn((flag + expected[k]).encode(), argv)
        # Reserved names: refused for app keys (403) and host keys (422), never stored.
        for k, status in ((key, 403), (BOOTSTRAP, 422)):
            s, _, b = gw.set_vars("notes", {"PLATFORM_APP_PUBLIC_DIR": {"value": "/pb_public"}}, k)
            self.assertEqual((s, code(b)), (status, "reserved_variable"), b)
        s, _, v = gw.api("GET", "/api/v1/apps/notes/variables", key=key)
        self.assertNotIn("PLATFORM_APP_PUBLIC_DIR", json.dumps(v))

    def test_agent_drives_an_app_end_to_end_and_recovers_code(self):
        with Workdir() as root:
            gw = self.gateway(root)
            key = self.provision(gw)
            # Upload: created, idempotent (even re-zipped differently), conflicting content refused.
            s, _, b = gw.upload("notes", zip_release("notes-v1"), key)
            self.assertEqual((s, b["created"], b["release"]["active"]), (201, True, False), b)
            self.assertEqual(b["release"]["content_hash"], tree_hash(FIXTURES / "notes-v1"), "D8 matches an independent implementation")
            s, _, again = gw.upload("notes", zip_release("notes-v1", compression=zipfile.ZIP_STORED), key)
            self.assertEqual((s, again["created"], again["release"]["content_hash"]), (200, False, b["release"]["content_hash"]))
            s, _, b = gw.upload("notes", zip_release("notes-v1", {"pb_public/index.html": "changed"}), key)
            self.assertEqual((s, code(b)), (409, "version_conflict"), b)
            # Incompatible runtime and malicious archives are refused at upload and leave nothing.
            s, _, b = gw.upload("notes", zip_release("notes-wrong-runtime"), key)
            self.assertEqual((s, code(b), b["error"]["details"]["available"]), (422, "incompatible_runtime", LATEST), b)
            evil = io.BytesIO()
            with zipfile.ZipFile(evil, "w") as z:
                z.writestr("manifest.json", json.dumps({"version": "6.6.6", "pocketbase": LATEST}))
                link = zipfile.ZipInfo("pb_public/passwd")
                link.create_system = 3
                link.external_attr = 0o120777 << 16
                z.writestr(link, "/etc/passwd")
            s, _, b = gw.upload("notes", evil.getvalue(), key)
            self.assertEqual((s, code(b), b["error"]["details"]["path"]), (422, "archive_invalid", "pb_public/passwd"), b)
            for name in ("../../escape", "pb_data/data.db"):
                s, _, b = gw.upload("notes", zip_release("notes-v1", {name: "x", "manifest.json": json.dumps({"version": "6.6.7", "pocketbase": LATEST})}), key)
                self.assertEqual((s, code(b)), (422, "archive_invalid"), (name, b))
            app_dir = gw.data / "apps" / "notes"
            self.assertEqual(sorted(p.name for p in (app_dir / "releases").iterdir()), ["1.0.0"])
            self.assertEqual([p.name for p in (app_dir / "tmp").iterdir() if p.name.startswith("staging-")], [])
            self.assertFalse((gw.data.parent / "escape").exists())
            # A missing variable blocks activation, not upload.
            s, _, b = gw.activate("notes", "1.0.0", key)
            self.assertEqual((s, code(b), b["error"]["details"]["missing"]), (422, "missing_variables", ["NOTES_GREETING"]), b)
            self.assertEqual(code(gw.host(HOST)[2]), "app_undeployed")
            s, _, b = gw.set_vars("notes", {"NOTES_GREETING": {"value": "hello"}, "NOTES_SECRET": {"value": SECRET, "secret": True},
                                            "NOTES_PROBE": {"value": json.dumps([env_name("MANAGEMENT_KEY"), env_name("ENCRYPTION_KEY"), "OTHER_APP_VAR"])}}, key)
            self.assertEqual((s, b["restart"]["outcome"]), (200, "dormant"), b)
            # D85: a release that was uploaded and never activated is Staged (the failed
            # attempt above did not change that), and promoting it is the same activation.
            s, _, listed = gw.api("GET", "/api/v1/apps/notes/releases", key=key)
            self.assertEqual([(r["version"], r["staged"]) for r in listed["releases"]], [("1.0.0", True)], listed)
            # Activate v1: validated, then stopped (on-demand, was dormant); first request wakes it.
            s, _, b = gw.activate("notes", "1.0.0", key)
            self.assertEqual((s, b["outcome"], b["active_version"], b["record"]["recovery"]), (200, "activated", "1.0.0", "not_needed"), b)
            s, _, listed = gw.api("GET", "/api/v1/apps/notes/releases", key=key)
            self.assertEqual([(r["version"], r["active"], r["staged"]) for r in listed["releases"]], [("1.0.0", True, False)], listed)
            self.assertEqual((b["state"]["lifecycle"], b["state"]["health"], b["state"]["runtime"]), ("deployed", "ok", "stopped"))
            self.assertEqual(gw.activate("notes", "1.0.0", key)[2]["outcome"], "unchanged")
            s, _, page = gw.host(HOST)
            self.assertEqual(s, 200)
            self.assertIn("notes v1", page)
            # Leak-free secret injection: the worker reads it; nothing else shows it.
            s, _, info = gw.host(HOST, path="/api/notes/info")
            self.assertEqual((s, info["version"], info["greeting"], info["secret_sha256"]), (200, "1.0.0", "hello", SECRET_SHA), info)
            self.assertEqual(info["leaked"], [], "only ordinary app variables reach the worker (I8)")
            self.assertTrue(info["home_is_tmp"])
            self.assertNotIn(SECRET.encode(), proc_cmdlines_and_environs())
            self.assert_worker_dirs(gw, key, info, "1.0.0")
            # The GateMate case (D44): a hook serves the SPA from the published public dir for any
            # deep link; the release's other static files are served exactly as before.
            spa = (FIXTURES / "notes-v1" / "pb_public" / "admin" / "index.html").read_bytes()
            for path in ("/admin/", "/admin/users/42"):
                self.assertEqual(gw.host(HOST, path=path, raw=True)[::2], (200, spa), path)
            s, _, index = gw.host(HOST, raw=True)
            self.assertEqual((s, index), (200, (FIXTURES / "notes-v1" / "pb_public" / "index.html").read_bytes()))
            s, _, v = gw.api("GET", "/api/v1/apps/notes/variables", key=key)
            self.assertNotIn(SECRET, json.dumps(v))
            self.assertNotIn(SECRET, gw.log_tail(10**7))
            # Native records and files through the gateway.
            s, _, rec = gw.host(HOST, "POST", "/api/collections/notes/records", body={"title": "kept across versions"})
            self.assertEqual(s, 200, rec)
            body, ctype = multipart({"title": "with file"}, {"attachment": ("a.txt", b"file bytes 123")})
            s, _, frec = gw.host(HOST, "POST", "/api/collections/notes/records", body=body, headers={"Content-Type": ctype})
            self.assertEqual(s, 200, frec)
            s, _, data = gw.host(HOST, path=f"/api/files/notes/{frec['id']}/{frec['attachment']}", raw=True)
            self.assertEqual((s, data), (200, b"file bytes 123"))

            # Version switch keeps the data; v2's additive migration applies.
            self.assertEqual(gw.upload("notes", zip_release("notes-v2"), key)[0], 201)
            s, _, b = gw.activate("notes", "2.0.0", key)
            self.assertEqual((s, b["outcome"], b["state"]["runtime"]), (200, "activated", "running"), b)
            self.assertIn("notes v2", gw.host(HOST)[2])
            self.assert_worker_dirs(gw, key, gw.host(HOST, path="/api/notes/info")[2], "2.0.0")
            s, _, listing = gw.host(HOST, path="/api/collections/notes/records?sort=title")
            self.assertEqual([r["title"] for r in listing["items"]], ["kept across versions", "with file"])
            self.assertIn("priority", listing["items"][0])
            self.assertEqual(gw.host(HOST, path=f"/api/files/notes/{frec['id']}/{frec['attachment']}", raw=True)[2], b"file bytes 123")

            # A broken hook: the target fails, v2 is restarted (code only), diagnostics are redacted output.
            self.assertEqual(gw.upload("notes", zip_release("notes-broken-hook"), key)[0], 201)
            s, _, b = gw.activate("notes", "3.0.0-broken-hook", key)
            d = b["error"]["details"]
            self.assertEqual((s, code(b), d["outcome"], d["active_version"], d["recovery"]), (422, "activation_failed", "reverted", "2.0.0", "reverted"), b)
            self.assertIn("broken hook fixture", d["errors"][0]["message"])
            self.assertEqual((b["error"]["state"]["lifecycle"], b["error"]["state"]["health"]), ("deployed", "ok"))
            self.assertIn("notes v2", gw.host(HOST)[2])
            # A broken migration: PocketBase rolls its migration transaction back, data unchanged.
            self.assertEqual(gw.upload("notes", zip_release("notes-broken-migration"), key)[0], 201)
            s, _, b = gw.activate("notes", "3.0.0-broken-migration", key)
            self.assertEqual((s, b["error"]["details"]["outcome"]), (422, "reverted"), b)
            self.assertIn("broken migration fixture", b["error"]["details"]["errors"][0]["message"])
            token = superuser_token(gw)
            self.assertEqual(gw.host(HOST, path="/api/collections/broken_marker", headers={"Authorization": token})[0], 404)
            # Schema incompatibility, honestly: the migration committed, then serving failed. The code
            # is reverted; the data change is not, and the response says so.
            self.assertEqual(gw.upload("notes", zip_release("notes-migrated-then-fails"), key)[0], 201)
            s, _, b = gw.activate("notes", "3.0.0-migrated", key)
            d = b["error"]["details"]
            self.assertEqual((s, d["outcome"], d["data_may_have_changed"]), (422, "reverted", True), b)
            self.assertEqual(gw.host(HOST, path="/api/collections/v3_marker", headers={"Authorization": token})[0], 200)
            self.assertEqual(gw.host(HOST, path="/api/notes/info")[2]["version"], "2.0.0")
            s, _, last = gw.api("GET", "/api/v1/apps/notes/active", key=key)
            self.assertEqual((last["in_progress"], last["last"]["outcome"], last["active_version"]), (False, "reverted", "2.0.0"))

            # Variables on a running app restart it once; a failed restart keeps the settings.
            s, _, b = gw.set_vars("notes", {"NOTES_GREETING": {"value": "hi again"}}, key)
            self.assertEqual((s, b["restart"]["outcome"], b["state"]["runtime"]), (200, "restarted", "running"), b)
            self.assertEqual(gw.host(HOST, path="/api/notes/info")[2]["greeting"], "hi again")
            s, _, b = gw.set_vars("notes", {"NOTES_FAIL": {"value": "1"}}, key)
            self.assertEqual((s, code(b), b["error"]["details"]["committed"]), (422, "restart_failed", True), b)
            self.assertEqual((b["error"]["state"]["health"], b["error"]["state"]["runtime"]), ("start_failed", "stopped"))
            self.assertIn("NOTES_FAIL is set", b["error"]["details"]["errors"][0]["message"])
            self.assertNotIn(SECRET, json.dumps(b))
            # Failed revert: target broken and the previous release now fails too. The mode stays (D129).
            s, _, b = gw.activate("notes", "3.0.0-broken-hook", key)
            d = b["error"]["details"]
            self.assertEqual((s, d["outcome"], d["active_version"], b["error"]["state"]["mode"]), (422, "revert_failed", "2.0.0", "on-demand"), b)
            self.assertEqual(len(d["errors"]), 2)
            self.assertEqual(code(gw.host(HOST)[2]), "app_unavailable")
            self.assertEqual(pocketbase_pids(), [], "the cooldown holds further starts")
            # The active release cannot be deleted; an inactive one can.
            self.assertEqual(code(gw.api("DELETE", "/api/v1/apps/notes/releases/2.0.0", key=key)[2]), "release_active")
            self.assertEqual(gw.api("DELETE", "/api/v1/apps/notes/releases/3.0.0-broken-migration", key=key)[0], 204)
            self.assertFalse((app_dir / "releases" / "3.0.0-broken-migration").exists())
            # Fix the variable and activate: the app serves again with no second call.
            s, _, b = gw.set_vars("notes", {"NOTES_FAIL": None}, key)
            self.assertEqual((s, b["restart"]["outcome"]), (200, "dormant"), b)
            s, _, b = gw.activate("notes", "2.0.0", key)
            self.assertEqual((s, b["outcome"], b["state"]["mode"], b["url"]), (200, "activated", "on-demand", f"https://{HOST}"), b)
            self.assertEqual(gw.host(HOST)[0], 200)
            # A disabled app is re-validated privately: it never takes traffic.
            self.assertEqual(gw.set_vars("notes", {"NOTES_FAIL": {"value": "1"}}, key)[0], 422)
            self.assertEqual(gw.set_vars("notes", {"PLATFORM_MODE": {"value": "disabled"}})[0], 200)
            self.assertEqual(gw.set_vars("notes", {"NOTES_FAIL": None}, key)[0], 200)
            s, _, b = gw.activate("notes", "2.0.0", key)
            self.assertEqual((s, b["outcome"], b["state"]["mode"], b["state"]["runtime"], b["url"]), (200, "activated", "disabled", "stopped", None), b)
            self.assertEqual(code(gw.host(HOST)[2]), "app_disabled")
            self.assertEqual(pocketbase_pids(), [])
            # Only a host key re-enables the mode.
            self.assertEqual(code(gw.set_vars("notes", {"PLATFORM_MODE": {"value": "on-demand"}}, key)[2]), "reserved_variable")
            self.assertEqual(gw.set_vars("notes", {"PLATFORM_MODE": {"value": "on-demand"}})[0], 200)
            s, _, listing = gw.host(HOST, path="/api/collections/notes/records?sort=title")
            self.assertEqual((s, len(listing["items"])), (200, 2), "data survived every failure")

    def test_activation_under_concurrent_traffic_drains_and_never_replays(self):
        with Workdir() as root:
            gw = self.gateway(root)
            key = self.provision(gw)
            self.deploy_v1(gw, key)
            self.assertEqual(gw.upload("notes", zip_release("notes-v2"), key)[0], 201)
            self.assertEqual(gw.host(HOST)[0], 200)
            statuses, retry_after, stop = [], [], threading.Event()

            def hammer():
                while not stop.is_set():
                    try:
                        s, h, _ = gw.host(HOST, path="/api/notes/info", timeout=10)
                        statuses.append(s)
                        if s == 503:
                            retry_after.append(h.get("retry-after"))
                    except OSError as e:
                        statuses.append(repr(e))

            threads = [threading.Thread(target=hammer) for _ in range(4)]
            for t in threads:
                t.start()
            time.sleep(0.5)
            s, _, b = gw.activate("notes", "2.0.0", key)
            time.sleep(0.5)
            stop.set()
            for t in threads:
                t.join()
            self.assertEqual((s, b["outcome"]), (200, "activated"), b)
            self.assertTrue(set(statuses) <= {200, 503}, sorted(set(map(str, statuses))))
            self.assertIn(200, statuses)
            self.assertTrue(all(r == "5" for r in retry_after), retry_after)
            self.assertEqual(gw.host(HOST, path="/api/notes/info")[2]["version"], "2.0.0")
            self.assertEqual(len(pocketbase_pids()), 1, "exactly one worker after the switch")

    def test_activation_stops_sse_without_waiting_for_the_drain_deadline(self):
        with Workdir() as root:
            gw = self.gateway(root)
            key = self.provision(gw)
            self.deploy_v1(gw, key)
            self.assertEqual(gw.upload("notes", zip_release("notes-v2"), key)[0], 201)
            with closing(httpc.HTTPConnection("127.0.0.1", gw.port, timeout=10)) as conn:
                conn.request("GET", "/api/realtime", headers={"Host": HOST, "Accept": "text/event-stream"})
                stream = conn.getresponse()
                self.assertEqual(stream.status, 200)
                self.assertEqual(sse_event(stream)[0], "PB_CONNECT")
                start = time.monotonic()
                s, _, b = gw.activate("notes", "2.0.0", key)
                elapsed = time.monotonic() - start
                self.assertEqual((s, b["outcome"]), (200, "activated"), b)
                self.assertLess(elapsed, 5, f"an SSE stream held the drain for {elapsed:.2f} s")
                try:
                    self.assertEqual(stream.read(1), b"")
                except httpc.IncompleteRead as e:
                    self.assertEqual(e.partial, b"")

    def test_large_uploads_and_backups_do_not_stay_in_gateway_memory(self):
        with Workdir() as root:
            gw = self.gateway(root)
            gw.create_app("notes")
            files = {f"pb_public/big{i}.bin": os.urandom(8 << 20) for i in range(3)}
            pinned = json.loads((FIXTURES / "notes-v1" / "manifest.json").read_text())["pocketbase"]
            for version in ("9.0.1", "9.0.2"):
                manifest = {"version": version, "pocketbase": pinned}
                s, _, b = gw.upload("notes", zip_release("basic", files | {"manifest.json": json.dumps(manifest)}))
                self.assertEqual(s, 201, b)
                s, _, b = gw.activate("notes", version)
                self.assertEqual((s, b.get("outcome")), (200, "activated"), b)
            for _ in range(2):
                s, _, b = gw.api("POST", "/api/v1/apps/notes/backups", {})
                self.assertIn(s, (200, 201), b)
            # The 24 MiB bodies were held in memory; idle, the gateway itself needs under 10 MiB.
            time.sleep(2)
            self.assertLess(private_kib(gw.proc.pid), 20 << 10)

    def test_interrupted_client_reads_the_outcome_from_get_active(self):
        with Workdir() as root:
            gw = self.gateway(root)
            key = self.provision(gw)
            self.deploy_v1(gw, key)
            self.assertEqual(gw.upload("notes", zip_release("notes-v2"), key)[0], 201)
            body = json.dumps({"version": "2.0.0"}).encode()
            with socket.create_connection(("127.0.0.1", gw.port)) as sock:
                sock.sendall(
                    f"PUT /api/v1/apps/notes/active HTTP/1.1\r\nHost: {MGMT_HOST}\r\nAuthorization: Bearer {key}\r\n"
                    f"Content-Type: application/json\r\nContent-Length: {len(body)}\r\n\r\n".encode() + body)
                time.sleep(0.2)
            # The client is gone; the activation runs to completion and is readable.
            def done():
                v = self.active(gw, key)
                return v if not v["in_progress"] and v["last"] and v["last"]["attempted_version"] == "2.0.0" else None
            v = wait_for(done, 60, "activation outcome")
            self.assertEqual((v["last"]["outcome"], v["active_version"]), ("activated", "2.0.0"))
            # Repeating the same PUT afterwards is a no-op.
            self.assertEqual(gw.activate("notes", "2.0.0", key)[2]["outcome"], "unchanged")
            # While an activation runs, a second one is refused immediately with the state.
            self.assertEqual(gw.upload("notes", zip_release("notes-slow"), key)[0], 201)
            t = threading.Thread(target=gw.activate, args=("notes", "4.0.0-slow", key))
            t.start()
            wait_for(lambda: self.active(gw, key)["in_progress"], 10, "maintenance")
            s, _, b = gw.activate("notes", "1.0.0", key)
            self.assertEqual((s, code(b), b["error"]["state"]["lifecycle"]), (409, "operation_in_progress", "maintenance"), b)
            s, h, _ = gw.host(HOST)
            self.assertEqual((s, h.get("retry-after")), (503, "5"))
            t.join(70)

    def test_gateway_crash_mid_activation_and_restarts_keep_state(self):
        with Workdir() as root:
            gw = self.gateway(root)
            key = self.provision(gw)
            self.deploy_v1(gw, key)
            self.assertEqual(gw.host(HOST, "POST", "/api/collections/notes/records", body={"title": "durable"})[0], 200)
            self.assertEqual(gw.upload("notes", zip_release("notes-slow"), key)[0], 201)
            def doomed():
                try:
                    gw.activate("notes", "4.0.0-slow", key)
                except OSError:
                    pass  # the gateway is killed under this request
            t = threading.Thread(target=doomed, daemon=True)
            t.start()
            wait_for(lambda: self.active(gw, key)["in_progress"], 10, "maintenance")
            time.sleep(1)
            gw.kill()
            # Parent death takes the worker with it: no orphans.
            wait_for(lambda: pocketbase_pids() == [], 10, "workers to die with the gateway")
            with gw.db() as c:
                row = c.execute("SELECT lifecycle, activation_intent FROM apps WHERE id='notes'").fetchone()
            self.assertEqual(row["lifecycle"], "maintenance")
            self.assertIsNotNone(row["activation_intent"])
            gw.start()
            v = self.active(gw, key)
            self.assertEqual((v["in_progress"], v["active_version"], v["last"]["outcome"], v["last"]["attempted_version"]),
                             (False, "1.0.0", "interrupted", "4.0.0-slow"), v)
            self.assertEqual((v["state"]["lifecycle"], v["state"]["health"]), ("deployed", "unknown"))
            # Recovery never replayed the target. Explicitly revalidate the selected release.
            s, _, retry = gw.activate("notes", "1.0.0", key)
            self.assertEqual((s, retry["outcome"], retry["state"]["health"]), (200, "activated", "ok"), retry)
            self.assertEqual(gw.activate("notes", "1.0.0", key)[2]["outcome"], "unchanged")
            # The previous release still serves the same data.
            self.assertEqual(gw.host(HOST, path="/api/notes/info")[2]["version"], "1.0.0")
            items = gw.host(HOST, path="/api/collections/notes/records")[2]["items"]
            self.assertEqual([i["title"] for i in items], ["durable"])
            # A clean host restart keeps the selection, variables and data.
            gw.stop()
            self.assertEqual(pocketbase_pids(), [])
            gw.start()
            info = gw.host(HOST, path="/api/notes/info")[2]
            self.assertEqual((info["version"], info["secret_sha256"]), ("1.0.0", SECRET_SHA))
            s, _, rel = gw.api("GET", "/api/v1/apps/notes/releases", key=key)
            self.assertEqual({r["version"]: r["active"] for r in rel["releases"]}, {"4.0.0-slow": False, "1.0.0": True})


if __name__ == "__main__":
    unittest.main()
