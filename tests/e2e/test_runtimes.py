"""D84 per-app PocketBase runtimes with the real gateway, sandbox and every bundled runtime:
two apps on different versions at once with independent lifecycles, a pin surviving a
gateway restart (an image upgrade keeps the data dir and the pins), a checkpointed runtime
upgrade that succeeds and one that fails after its migration committed (everything put back),
archives carrying their runtime across hosts, and the security regressions run against every
supported runtime."""
import base64
import concurrent.futures
import functools
import http.client as httpc
import json
import os
import socket
import sqlite3
import threading
import time
import unittest

from harness import *
from test_phase5 import import_body

BASE = "apps.example.test"
OLDEST = RUNTIMES[0]
PASSWORD_USER = "synthetic-native-user-12345"
PROBE = """
routerAdd("GET", "/api/test/fetch", (e) => {
    try {
        const r = $http.send({ url: e.request.url.query().get("url"), method: "GET", timeout: 4 });
        return e.json(200, { status: r.statusCode });
    } catch (err) {
        return e.json(200, { error: String(err) });
    }
});
routerAdd("GET", "/api/test/tz", (e) => e.json(200, {
    perth: new DateTime("2026-01-15 00:00:00.000Z").time().in(new Timezone("Australia/Perth")).format("15:04"),
}));
cronAdd("runtime-tick", "0 0 1 1 *", () => {});
routerAdd("GET", "/api/runtime/ping", (e) => e.json(200, { pong: true }));
"""


FIRES = """
cronAdd("runtime-every-minute", "* * * * *", () => {
    $app.logger().info("runtime-tick-fired");
    console.log("TICK-CONSOLE");
});
"""


def version_at_least(version, floor):
    return tuple(int(x) for x in version.split(".")) >= floor


def tick_fired(gw, app):
    """The every-minute job ran: PocketBase logged it (batched, flushed within a few
    seconds) or its console output reached the app's retained worker log."""
    s, _, b = gw.api("GET", f"/api/v1/apps/{app}/pocketbase-logs?limit=200")
    if s == 200 and any("runtime-tick-fired" in (r.get("message") or "") for r in b.get("items", [])):
        return True
    s, _, b = gw.api("GET", f"/api/v1/apps/{app}/logs?limit=200")
    return s == 200 and any("TICK-CONSOLE" in (r.get("message") or "") for r in b.get("entries", []))


def release(pocketbase, version, fixture="notes-v1", extra=None):
    manifest = {"version": version, "pocketbase": pocketbase, "required_variables": ["NOTES_GREETING"]}
    return zip_release(fixture, {"manifest.json": json.dumps(manifest), "pb_hooks/probe.pb.js": PROBE, **(extra or {})})


def binary_of(pid):
    """The PocketBase executable a worker process runs (its argv[0])."""
    return Path(f"/proc/{pid}/cmdline").read_bytes().split(b"\0")[0].decode()


def app_pid(port):
    """The app's worker, whatever executable it runs (a custom release has its own)."""
    pids = pids_by_cmdline([f"--http=127.0.0.1:{port}".encode()])
    return pids[0] if pids else None


def status_fields(pid):
    return dict(line.split(":\t", 1) for line in Path(f"/proc/{pid}/status").read_text().splitlines() if ":\t" in line)


def collections(pb_data):
    c = sqlite3.connect(f"file:{pb_data / 'data.db'}?mode=ro", uri=True)
    try:
        return {r[0] for r in c.execute("SELECT name FROM _collections")}
    finally:
        c.close()


class Runtimes(unittest.TestCase):
    def gateway(self, root, name="data", **kw):
        gw = Gateway(root / name, **kw)
        gw.start()
        self.addCleanup(gw.stop)
        self.assertEqual(gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})[0], 200)
        return gw

    def deploy(self, gw, app, pocketbase, version="1"):
        s, _, b = gw.api("POST", "/api/v1/apps", {"id": app, "pocketbase": pocketbase,
                                                  "superuser": {"email": "admin@example.test", "password": SUPERUSER_PASSWORD}})
        self.assertEqual((s, b.get("pocketbase")), (201, pocketbase), b)
        self.assertEqual(gw.set_vars(app, {"NOTES_GREETING": {"value": f"hi {app}"}})[0], 200)
        s, _, b = gw.upload(app, release(pocketbase, version))
        self.assertEqual(s, 201, b)
        s, _, b = gw.activate(app, version)
        self.assertEqual((s, b.get("outcome")), (200, "activated"), b)

    def worker(self, gw, app):
        """Wake the app with a request and answer its worker's PocketBase binary."""
        s, _, b = gw.host(f"{app}.{BASE}", path="/api/health")
        self.assertEqual(s, 200, b)
        pid = wait_for(lambda: app_pid(gw.app_port(app)), 10, f"{app} worker")
        # The process exists before the start operation has finished; until the
        # runtime is `running` the start still holds the app's operation lock,
        # and an immediately following operation (a policy PUT) is answered
        # 409 operation_in_progress. Wait for the start to settle first — under
        # e2e fan-out load the start takes longer than the caller's next line.
        wait_for(lambda: gw.api("GET", f"/api/v1/apps/{app}")[2]["state"]["runtime"] == "running",
                 10, f"{app} worker running")
        return pid, binary_of(pid)

    def settled(self, gw, app):
        """Wait until no start/activation operation can hold the app's operation lock."""
        wait_for(lambda: (lambda st: st["lifecycle"] != "maintenance"
                          and st["runtime"] not in ("starting", "stopping"))(self.app(gw, app)["state"]),
                 10, f"{app} settled")

    def note(self, gw, app, title):
        s, _, b = gw.host(f"{app}.{BASE}", "POST", "/api/collections/notes/records", body={"title": title})
        self.assertEqual(s, 200, b)

    def titles(self, gw, app):
        s, _, b = gw.host(f"{app}.{BASE}", path="/api/collections/notes/records")
        self.assertEqual(s, 200, b)
        return sorted(r["title"] for r in b["items"])

    def app(self, gw, app):
        s, _, b = gw.api("GET", f"/api/v1/apps/{app}")
        self.assertEqual(s, 200, b)
        return b

    def switch(self, gw, app, on):
        s, _, b = gw.api("PUT", f"/api/v1/apps/{app}/custom-runtime", {"enabled": on})
        self.assertEqual((s, b.get("custom_runtime"), b.get("custom_runtime_allowed")), (200, on, on), b)

    def allow(self, gw, on):
        s, _, b = gw.api("PATCH", "/api/v1/host/settings", {"allow_custom_runtimes": on})
        self.assertEqual((s, b.get("allow_custom_runtimes")), (200, on), b)

    def assert_stopped(self, gw, app):
        """No worker, and a request starts none: in particular not a stock one."""
        self.assertIsNone(app_pid(gw.app_port(app)))
        self.assertNotEqual(gw.host(f"{app}.{BASE}", path="/api/health")[0], 200)
        self.assertIsNone(app_pid(gw.app_port(app)))

    def test_an_empty_cache_offline_fails_visibly_and_a_cached_runtime_needs_no_network(self):
        """D137: this container has no network, so a runtime is here only if it is cached."""
        with Workdir() as root:
            gw = self.gateway(root, seed=False)
            s, _, b = gw.api("POST", "/api/v1/apps", {"id": "alpha", "superuser": {
                "email": "admin@example.test", "password": SUPERUSER_PASSWORD}})
            self.assertEqual((s, code(b)), (503, "runtime_unavailable"), b)
            self.assertEqual(gw.api("GET", "/api/v1/apps/alpha")[0], 404)
            s, _, b = gw.api("POST", "/api/v1/apps", {"id": "alpha", "managed_access": False})
            self.assertEqual(s, 201, b)
            self.assertEqual(gw.api("PATCH", "/api/v1/apps/alpha/variables",
                                    {"variables": {"NOTES_GREETING": {"value": "hi"}}})[0], 200)
            self.assertEqual(gw.upload("alpha", release(LATEST, "1"))[0], 201)
            s, _, b = gw.activate("alpha", "1")
            self.assertEqual((s, code(b)), (503, "runtime_unavailable"), b)
            self.assertIsNone(self.app(gw, "alpha")["state"]["active_version"])
            self.assertFalse(gw.runtime(LATEST).exists())
            self.assertEqual(list(gw.runtime(LATEST).parents[1].glob(".*.part")), [])
            gw.seed_runtimes()
            s, _, b = gw.activate("alpha", "1")
            self.assertEqual((s, b.get("outcome")), (200, "activated"), b)
            gw.stop()
            gw.start()
            self.note(gw, "alpha", "offline")
            self.assertEqual(self.worker(gw, "alpha")[1], str(gw.runtime(LATEST)))

    def test_custom_release(self):
        import hashlib
        import platform
        binary = POCKETBASE.read_bytes()
        manifest = {"version": "native", "pocketbase": LATEST,
                    "runtime": {"kind": "custom", "architecture": {"aarch64": "arm64", "x86_64": "amd64"}[platform.machine()],
                                "sha256": hashlib.sha256(binary).hexdigest()}}
        @functools.cache
        def package(blob):
            return release(LATEST, "native", extra={"manifest.json": json.dumps(manifest), "pb_runtime/pocketbase": blob})

        with tempfile.TemporaryDirectory(dir="/native-test") as work:
            root = Path(work)
            root.chmod(0o711)
            gw = self.gateway(root)
            self.deploy(gw, "alpha", LATEST)
            self.deploy(gw, "beta", LATEST)
            # The server gate is off: both switches are read-only.
            self.assertEqual(gw.upload("alpha", package(binary))[0], 422)
            self.assertEqual(gw.api("PUT", "/api/v1/apps/alpha/custom-runtime", {"enabled": True})[0], 422)
            self.assertEqual(gw.api("PATCH", "/api/v1/host/settings", {"allow_custom_runtimes": True})[0], 422)
            gw.stop()
            gw.extra_env["APPS_CUSTOM_RUNTIME"] = "true"
            gw.start()
            s, _, b = gw.api("GET", "/api/v1/host/settings")
            self.assertEqual((b["custom_runtimes_available"], b["allow_custom_runtimes"]), (True, True), b)
            # Opting the server in grants existing apps nothing.
            self.assertFalse(self.app(gw, "alpha")["custom_runtime"])
            self.assertEqual(gw.upload("alpha", package(binary))[0], 422)
            self.switch(gw, "alpha", True)
            self.assertFalse(self.app(gw, "beta")["custom_runtime_allowed"])
            self.assertEqual(gw.upload("beta", package(binary))[0], 422)
            self.assertEqual(gw.upload("alpha", package(b"bad"))[0], 422)
            def key(name, **permissions):
                s, _, b = gw.api("POST", "/api/v1/keys", {"name": name, "scope": {
                    "type": "apps", "apps": [{"app": "alpha", "permissions": permissions}]}})
                self.assertEqual(s, 201, b)
                return b["token"]

            uploader = key("uploader", upload_releases=True)
            deployer = key("deployer", deploy=True)
            self.assertEqual(gw.upload("alpha", package(b"bad"), key=deployer)[0], 403)
            s, _, b = gw.upload("alpha", package(binary), key=uploader)
            self.assertEqual(s, 201, b)
            self.assertEqual(gw.activate("alpha", "native", key=uploader)[0], 403)
            artifact = gw.data / "apps/alpha/releases/native/pb_runtime/pocketbase"
            self.assertEqual(artifact.stat().st_mode & 0o777, 0o400)
            s, _, b = gw.activate("alpha", "native", key=deployer)
            self.assertEqual(s, 200, (b, gw.log.read_text()[-1600:]))
            self.note(gw, "alpha", "custom")
            # The app switch stops the custom worker at once; stock apps keep running.
            self.assertIn("staging-launch-", self.worker(gw, "alpha")[1])
            # D140: a custom binary reads named zones under the same Landlock rule.
            s, _, b = gw.host(f"alpha.{BASE}", path="/api/test/tz")
            self.assertEqual((s, b), (200, {"perth": "08:00"}))
            stock, _ = self.worker(gw, "beta")
            self.switch(gw, "alpha", False)
            self.assert_stopped(gw, "alpha")
            self.assertEqual(worker_pid(gw.app_port("beta")), stock)
            self.switch(gw, "alpha", True)
            self.assertEqual(self.titles(gw, "alpha"), ["custom"])
            # So does the host switch, and an admin's off survives a restart.
            self.worker(gw, "alpha")
            self.allow(gw, False)
            self.assert_stopped(gw, "alpha")
            self.assertEqual(worker_pid(gw.app_port("beta")), stock)
            self.assertEqual(gw.api("PUT", "/api/v1/apps/alpha/custom-runtime", {"enabled": False})[0], 422)
            gw.stop()
            gw.start()
            b = self.app(gw, "alpha")
            self.assertEqual((b["custom_runtime"], b["custom_runtime_available"], b["custom_runtime_allowed"]),
                             (True, False, False), b)
            self.assert_stopped(gw, "alpha")
            self.allow(gw, True)
            self.assertEqual(self.titles(gw, "alpha"), ["custom"])
            # A disable racing an activation: whichever wins, no custom worker survives it.
            self.settled(gw, "alpha")
            self.assertEqual(gw.activate("alpha", "1")[0], 200)
            done = []
            racer = threading.Thread(target=lambda: done.append(gw.activate("alpha", "native")))
            racer.start()
            wait_for(lambda: self.app(gw, "alpha")["state"]["lifecycle"] == "maintenance" or done, 10,
                     "activation under way")
            self.switch(gw, "alpha", False)
            racer.join(60)
            self.assertFalse(racer.is_alive())
            pid = app_pid(gw.app_port("alpha"))
            if pid is not None:
                self.assertEqual(binary_of(pid), str(gw.runtime(LATEST)))
            self.switch(gw, "alpha", True)
            self.settled(gw, "alpha")
            self.assertEqual(gw.activate("alpha", "native")[0], 200)
            s, _, made = gw.api("POST", "/api/v1/apps/alpha/backups", {})
            self.assertEqual(s, 201, made)
            # Its scheduled job keeps the app awake: the backup restarts it after replying.
            wait_for(lambda: self.app(gw, "alpha")["state"]["runtime"] == "running", 10, "restart after backup")
            s, _, blob = http(gw.port, "GET", f"/api/v1/apps/alpha/backups/{made['id']}/download",
                              MGMT_HOST, None, BOOTSTRAP, raw=True)
            self.assertEqual(s, 200)
            with zipfile.ZipFile(io.BytesIO(blob)) as z:
                self.assertEqual(hashlib.sha256(z.read("release/pb_runtime/pocketbase")).hexdigest(), manifest["runtime"]["sha256"])
            self.settled(gw, "alpha")
            s, _, b = gw.activate("alpha", "1")
            self.assertEqual(s, 200, b)
            self.assertEqual(gw.api("DELETE", "/api/v1/apps/alpha/releases/native")[0], 204)
            s, _, restored = gw.api("POST", "/api/v1/apps/alpha/restores", {"id": made["id"], "confirm": True})
            self.assertEqual((s, restored.get("release_recovered")), (200, True), restored)
            self.assertEqual(self.titles(gw, "alpha"), ["custom"])
            gw.stop()
            gw.extra_env["APPS_CUSTOM_RUNTIME"] = "false"
            gw.start()
            self.assertFalse(self.app(gw, "alpha")["custom_runtime_allowed"])
            self.assertEqual(gw.activate("alpha", "native")[0], 422)
            self.assertEqual(gw.activate("alpha", "1")[0], 200)
            self.assertEqual(self.titles(gw, "alpha"), ["custom"])
            gw.stop()
            dest = self.gateway(root, "dest")
            body, media = import_body(blob, id="copy")
            s, _, b = http(dest.port, "POST", "/api/v1/imports", MGMT_HOST, body, BOOTSTRAP,
                           {"Content-Type": media}, timeout=60)
            self.assertEqual(s, 201, b)
            self.assertEqual(dest.activate("copy", "native")[0], 422)
            dest.stop()
            dest.extra_env["APPS_CUSTOM_RUNTIME"] = "true"
            dest.start()
            self.assertFalse(self.app(dest, "copy")["custom_runtime"])
            self.switch(dest, "copy", True)
            s, _, b = dest.activate("copy", "native")
            self.assertEqual(s, 200, b)
            self.assertEqual(self.titles(dest, "copy"), ["custom"])
            dest.stop()
            (dest.data / "apps/copy/releases/native/pb_runtime/pocketbase").write_bytes(b"damaged")
            dest.start()
            self.assertNotEqual(dest.host(f"copy.{BASE}", path="/api/health")[0], 200)

    def test_two_apps_run_different_runtimes_with_independent_lifecycles(self):
        self.assertGreaterEqual(len(RUNTIMES), 2, RUNTIMES)
        with Workdir() as root:
            gw = self.gateway(root)
            s, _, info = gw.api("GET", "/api/v1/info", key=None)
            self.assertEqual((info["pocketbase_versions"], info["pocketbase_version"]), (RUNTIMES, LATEST), info)
            self.deploy(gw, "old", OLDEST)
            self.deploy(gw, "new", LATEST)
            old_pid, old_bin = self.worker(gw, "old")
            new_pid, new_bin = self.worker(gw, "new")
            self.assertEqual((old_bin, new_bin), (str(gw.runtime(OLDEST)), str(gw.runtime(LATEST))))
            self.note(gw, "old", "on-old")
            self.note(gw, "new", "on-new")

            # Sleep one: the other keeps serving on its own runtime.
            self.assertEqual(gw.api("POST", "/api/v1/apps/old/stop")[0], 200)
            wait_for(lambda: worker_pid(gw.app_port("old")) is None, 10, "old stopped")
            self.assertEqual(worker_pid(gw.app_port("new")), new_pid)
            # Wake it: the same pinned runtime, never the newest.
            _, again = self.worker(gw, "old")
            self.assertEqual(again, str(gw.runtime(OLDEST)))
            # Restart the other: its own runtime, the first untouched.
            old_pid = worker_pid(gw.app_port("old"))
            s, _, b = gw.api("POST", "/api/v1/apps/new/restart")
            self.assertEqual(s, 200, b)
            self.assertEqual(self.worker(gw, "new")[1], str(gw.runtime(LATEST)))
            self.assertEqual(worker_pid(gw.app_port("old")), old_pid)
            # Deploy a new release on the old runtime; the newer app is not involved.
            new_pid = worker_pid(gw.app_port("new"))
            self.assertEqual(gw.upload("old", release(OLDEST, "2"))[0], 201)
            s, _, b = gw.activate("old", "2")
            self.assertEqual((s, b.get("outcome")), (200, "activated"), b)
            self.assertEqual(self.worker(gw, "old")[1], str(gw.runtime(OLDEST)))
            self.assertEqual(worker_pid(gw.app_port("new")), new_pid)
            self.assertEqual((self.titles(gw, "old"), self.titles(gw, "new")), (["on-old"], ["on-new"]))
            # A release for the newer runtime is stored but never started on the old pin.
            self.assertEqual(gw.upload("old", release(LATEST, "3"))[0], 201)
            s, _, b = gw.activate("old", "3")
            self.assertEqual((s, code(b)), (422, "incompatible_runtime"), b)
            # Older than the pin: refused at upload.
            s, _, b = gw.upload("new", release(OLDEST, "9"))
            self.assertEqual((s, code(b)), (422, "incompatible_runtime"), b)

            # An image upgrade keeps the data dir: every pin, and the binary it selects, holds.
            gw.stop()
            gw.start()
            self.assertEqual((self.app(gw, "old")["pocketbase"], self.app(gw, "new")["pocketbase"]), (OLDEST, LATEST))
            self.assertEqual((self.worker(gw, "old")[1], self.worker(gw, "new")[1]),
                             (str(gw.runtime(OLDEST)), str(gw.runtime(LATEST))))
            self.assertEqual((self.titles(gw, "old"), self.titles(gw, "new")), (["on-old"], ["on-new"]))

    def test_upgrade_succeeds_and_a_failed_upgrade_puts_everything_back(self):
        with Workdir() as root:
            gw = self.gateway(root)
            self.deploy(gw, "alpha", OLDEST)
            self.note(gw, "alpha", "kept")
            pb_data = gw.data / "apps" / "alpha" / "pb_data"

            # D136: every upgrade below is asked for by a scoped app key.
            def key(*grants):
                s, _, k = gw.api("POST", "/api/v1/keys", {"name": "-".join(grants), "scope": {
                    "type": "apps", "apps": [{"app": "alpha", "permissions": dict.fromkeys(grants, True)}]}})
                self.assertEqual(s, 201, k)
                return k["token"]

            deploy, upload = key("deploy"), key("upload_releases")
            for refused in (upload, key("data_access")):
                s, _, b = gw.api("POST", "/api/v1/apps/alpha/runtime-upgrade",
                                 {"pocketbase": LATEST, "confirm": True}, key=refused)
                self.assertEqual((s, code(b)), (403, "forbidden_scope"), b)

            # Failure after the newer runtime committed a migration: the copy it migrated is
            # discarded and the pre-upgrade database, runtime and release come back.
            broken = zip_release("notes-migrated-then-fails", {"manifest.json": json.dumps(
                {"version": "bad", "pocketbase": LATEST})})
            self.assertEqual(gw.upload("alpha", broken, key=upload)[0], 201)
            s, _, b = gw.api("POST", "/api/v1/apps/alpha/runtime-upgrade",
                             {"pocketbase": LATEST, "release": "bad", "confirm": True}, key=deploy)
            self.assertEqual((s, code(b)), (422, "runtime_upgrade_failed"), b)
            self.assertIn("not undone", b["error"]["message"])
            app = self.app(gw, "alpha")
            self.assertEqual((app["pocketbase"], app["state"]["active_version"], app["state"]["lifecycle"]),
                             (OLDEST, "1", "deployed"), app)
            self.assertNotIn("v3_marker", collections(pb_data), "the attempt's migration is gone with its copy")
            self.assertFalse((gw.data / "apps" / "alpha" / ".restore-old").exists())
            self.assertEqual(self.worker(gw, "alpha")[1], str(gw.runtime(OLDEST)))
            self.assertEqual(self.titles(gw, "alpha"), ["kept"])
            s, _, hist = gw.api("GET", "/api/v1/apps/alpha/backups")
            checkpoints = [x for x in hist["backups"] if "checkpoint" in (x["notes"] or "")]
            self.assertEqual([(x["pocketbase"], x["release"], x["data"], x["variables"]) for x in checkpoints],
                             [(OLDEST, "1", True, True)], hist)

            # Success: a verified checkpoint, the newer runtime, the release built for it, data kept.
            self.assertEqual(gw.upload("alpha", release(LATEST, "2"), key=upload)[0], 201)
            s, _, b = gw.api("POST", "/api/v1/apps/alpha/runtime-upgrade",
                             {"pocketbase": LATEST, "release": "2", "confirm": True}, key=deploy)
            self.assertEqual((s, b.get("outcome"), b.get("pocketbase"), b.get("previous_pocketbase"), b.get("release")),
                             (200, "upgraded", LATEST, OLDEST, "2"), b)
            checkpoint = b["id"]
            self.assertEqual(self.worker(gw, "alpha")[1], str(gw.runtime(LATEST)))
            self.assertEqual(self.titles(gw, "alpha"), ["kept"])
            self.note(gw, "alpha", "after-upgrade")
            # No in-place downgrade.
            s, _, b = gw.api("POST", "/api/v1/apps/alpha/runtime-upgrade",
                             {"pocketbase": OLDEST, "release": "1", "confirm": True}, key=deploy)
            self.assertEqual((s, code(b)), (409, "runtime_not_newer"), b)
            # The way back is the checkpoint with its data, and it stays with the host.
            s, _, b = gw.api("POST", "/api/v1/apps/alpha/restores", {"id": checkpoint, "confirm": True}, key=deploy)
            self.assertEqual((s, code(b)), (403, "forbidden_scope"), b)
            s, _, b = gw.api("POST", "/api/v1/apps/alpha/restores", {"id": checkpoint, "confirm": True, "data": False})
            self.assertEqual((s, code(b)), (409, "incompatible_runtime"), b)
            s, _, b = gw.api("POST", "/api/v1/apps/alpha/restores", {"id": checkpoint, "confirm": True})
            self.assertEqual((s, b.get("outcome"), b.get("pocketbase")), (200, "restored", OLDEST), b)
            self.assertEqual(self.worker(gw, "alpha")[1], str(gw.runtime(OLDEST)))
            self.assertEqual(self.titles(gw, "alpha"), ["kept"])

    def test_an_upgrade_can_keep_the_active_release(self):
        """D123: no release named: the same files run on the newer PocketBase, twice over."""
        with Workdir() as root:
            gw = self.gateway(root)
            self.deploy(gw, "alpha", OLDEST)
            self.note(gw, "alpha", "kept")
            releases = gw.data / "apps" / "alpha" / "releases"

            def files(version):
                base = releases / version
                return {str(p.relative_to(base)): p.read_bytes() for p in base.rglob("*")
                        if p.is_file() and p.name != "manifest.json"}

            for expected in (f"1-pb{LATEST}", f"1-pb{LATEST}.2"):
                s, _, b = gw.api("POST", "/api/v1/apps/alpha/runtime-upgrade",
                                 {"pocketbase": LATEST, "confirm": True})
                self.assertEqual((s, b.get("outcome"), b.get("release"), b.get("release_recovered")),
                                 (200, "upgraded", expected, False), b)
                self.assertEqual(self.worker(gw, "alpha")[1], str(gw.runtime(LATEST)))
                self.assertEqual(self.titles(gw, "alpha"), ["kept"])
                self.assertEqual(files(expected), files("1"), "only the manifest differs")
                stored = gw.api("GET", "/api/v1/apps/alpha/releases")[2]["releases"]
                row = next(r for r in stored if r["version"] == expected)
                self.assertEqual((row["manifest"]["pocketbase"], row["active"]), (LATEST, True), row)
                # Back to the checkpoint, so that the second round finds the version taken.
                s, _, r = gw.api("POST", "/api/v1/apps/alpha/restores", {"id": b["id"], "confirm": True})
                self.assertEqual((s, r.get("pocketbase"), r.get("release")), (200, OLDEST, "1"), r)

    def test_archives_carry_their_runtime_across_hosts(self):
        with Workdir() as root:
            source = self.gateway(root, "source")
            self.deploy(source, "alpha", OLDEST)
            self.note(source, "alpha", "travels")
            s, _, made = source.api("POST", "/api/v1/apps/alpha/backups", {})
            self.assertEqual((s, made["pocketbase"]), (201, OLDEST), made)
            s, _, blob = http(source.port, "GET", f"/api/v1/apps/alpha/backups/{made['id']}/download",
                              MGMT_HOST, None, BOOTSTRAP, raw=True)
            self.assertEqual(s, 200)
            with zipfile.ZipFile(io.BytesIO(blob)) as z:
                self.assertEqual(json.loads(z.read(NAMES["BACKUP_METADATA_FILE"]))["pocketbase"], OLDEST)

            source.stop()  # one gateway per host: the destination reuses the worker port range
            dest = self.gateway(root, "dest")
            body, media = import_body(blob, id="copy")
            s, _, b = http(dest.port, "POST", "/api/v1/imports", MGMT_HOST, body, BOOTSTRAP,
                           {"Content-Type": media}, timeout=60)
            self.assertEqual((s, b.get("pocketbase")), (201, OLDEST), b)
            s, _, b = dest.activate("copy", "1")
            self.assertEqual((s, b.get("outcome")), (200, "activated"), b)
            self.assertEqual(self.worker(dest, "copy")[1], str(dest.runtime(OLDEST)), "never moved to the newest")
            self.assertEqual(self.titles(dest, "copy"), ["travels"])

            # An archive of a runtime this image does not bundle fails clearly and creates nothing.
            out = io.BytesIO()
            with zipfile.ZipFile(io.BytesIO(blob)) as src, zipfile.ZipFile(out, "w") as z:
                for item in src.infolist():
                    data = src.read(item.filename)
                    if item.filename == NAMES["BACKUP_METADATA_FILE"]:
                        meta = json.loads(data)
                        meta["pocketbase"] = "9.9.9"
                        data = json.dumps(meta).encode()
                    z.writestr(item, data)
            body, media = import_body(out.getvalue(), id="never")
            s, _, b = http(dest.port, "POST", "/api/v1/imports", MGMT_HOST, body, BOOTSTRAP,
                           {"Content-Type": media}, timeout=60)
            self.assertEqual((s, code(b)), (422, "incompatible_runtime"), b)
            self.assertEqual(b["error"]["details"]["required"], "9.9.9")
            self.assertEqual(dest.api("GET", "/api/v1/apps/never")[0], 404)

    def test_every_runtime_keeps_the_web_and_job_surface_the_platform_relies_on(self):
        """D148: on every supported runtime (0.41.1 through 0.43.3): normal HTTP, a realtime
        SSE stream, a cron job listed and firing, and the same pinned binary still serving
        afterwards. The wider regression set is `test_security_regressions...`."""
        with Workdir() as root:
            gw = self.gateway(root)
            apps = []
            for version in RUNTIMES:
                with self.subTest(runtime=version):
                    app = "web" + version.replace(".", "-")
                    self.deploy_surface(gw, app, version)
                    apps.append((app, version))
            # PocketBase cron expressions have five fields, so the shortest firing job is
            # every minute; every runtime's job is awaited together, once.
            pending = {app for app, _ in apps}
            deadline = time.monotonic() + 70
            # Each probe opens its own connections and only reads one app.
            workers = min(len(RUNTIMES), int(os.environ.get("TEST_READY_JOBS", os.cpu_count() or 1)))
            with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as pool:
                while pending and time.monotonic() < deadline:
                    probes = {app: pool.submit(tick_fired, gw, app) for app in sorted(pending)}
                    for app, probe in probes.items():
                        if probe.result():
                            pending.discard(app)
                    if pending:
                        time.sleep(1)
            self.assertEqual(pending, set(), "every runtime's cron job fired")
            for app, version in apps:
                with self.subTest(after_cron=version):
                    self.assertEqual(self.worker(gw, app)[1], str(gw.runtime(version)))
                    s, _, b = gw.host(f"{app}.{BASE}", path="/api/runtime/ping")
                    self.assertEqual((s, b), (200, {"pong": True}), b)

    def deploy_surface(self, gw, app, version):
        """Deploy one release on `version` and check HTTP, SSE and cron discovery on it."""
        host = f"{app}.{BASE}"
        s, _, b = gw.api("POST", "/api/v1/apps", {"id": app, "pocketbase": version, "managed_access": False})
        self.assertEqual((s, b.get("pocketbase")), (201, version), b)
        manifest = {"version": "1", "pocketbase": version}
        data = zip_release("notes-v1", {"manifest.json": json.dumps(manifest),
                                        "pb_hooks/probe.pb.js": PROBE,
                                        "pb_hooks/fire.pb.js": FIRES})
        self.assertEqual(gw.upload(app, data)[0], 201)
        s, _, b = gw.activate(app, "1")
        self.assertEqual((s, b.get("outcome")), (200, "activated"), b)
        self.assertEqual(self.worker(gw, app)[1], str(gw.runtime(version)))
        # Ordinary HTTP through the gateway.
        s, _, b = gw.host(host, path="/api/health")
        self.assertEqual((s, b.get("code")), (200, 200), b)
        s, _, b = gw.host(host, path="/api/runtime/ping")
        self.assertEqual((s, b), (200, {"pong": True}), b)
        # The worker's cron list is discoverable on this runtime.
        s, _, b = gw.api("GET", f"/api/v1/apps/{app}")
        self.assertEqual(s, 200, b)
        jobs = [j["id"] for j in b["resources"]["scheduled_jobs"]["jobs"]]
        self.assertIn("runtime-tick", jobs, (version, jobs))
        # A realtime (SSE) stream opens and answers the connect event.
        c = httpc.HTTPConnection("127.0.0.1", gw.port, timeout=15)
        try:
            c.request("GET", "/api/realtime", headers={"Host": host, "Accept": "text/event-stream"})
            r = c.getresponse()
            self.assertEqual(r.status, 200, (version, r.status))
            name, event = sse_event(r)
            self.assertEqual((name, event.get("clientId") != ""), ("PB_CONNECT", True), version)
        finally:
            c.close()
        self.assertEqual(worker_pid(gw.app_port(app)), self.worker(gw, app)[0])

    def test_security_regressions_hold_on_every_runtime(self):
        with Workdir() as root:
            gw = self.gateway(root)
            mgmt = gw.port
            for version in RUNTIMES:
                with self.subTest(runtime=version):
                    app = "v" + version.replace(".", "-")
                    host = f"{app}.{BASE}"
                    self.deploy(gw, app, version)
                    pid, binary = self.worker(gw, app)
                    self.assertEqual(binary, str(gw.runtime(version)))
                    # The cached binary is gateway-owned and not writable by the app identity.
                    st = gw.runtime(version).stat()
                    self.assertNotEqual(st.st_uid, int(status_fields(pid)["Uid"].split()[0]))
                    self.assertEqual(st.st_mode & 0o022, 0)
                    # Native administration stays closed on app hosts (D29), before and after
                    # PocketBase's own authentication.
                    for path in ("/_/", "/api/settings", "/api/collections", "/api/backups", "/api/crons"):
                        s, _, b = gw.host(host, path=path)
                        self.assertEqual((s, code(b)), (403, "forbidden"), (version, path))
                    s, _, b = gw.host(host, "POST", "/api/collections/_superusers/auth-with-password",
                                      body={"identity": "admin@example.test", "password": SUPERUSER_PASSWORD})
                    self.assertEqual((s, code(b)), (403, "forbidden"), version)
                    # A platform key on an app host reaches only PocketBase and grants nothing.
                    # PocketBase 0.42+ answers any unrecognised Authorization header with its
                    # own 401 (D146); 0.41.1 ignores the header, so a public list rule simply
                    # lists and a protected one still refuses (D148).
                    s, _, b = gw.host(host, path="/api/collections/notes/records", headers={"Authorization": f"Bearer {BOOTSTRAP}"})
                    if version_at_least(version, (0, 42, 0)):
                        self.assertTrue(pocketbase_rejected_auth(s, b), (version, s, b))
                    else:
                        self.assertEqual((version, s, isinstance(b, dict) and "error" not in b), (version, 200, True), (version, s, b))
                    s, _, b = gw.host(host, path="/api/settings", headers={"Authorization": f"Bearer {BOOTSTRAP}"})
                    self.assertEqual((s, code(b)), (403, "forbidden"), (version, s, b))
                    # The release's JS migration and hooks run on this runtime.
                    s, _, b = gw.host(host, path="/api/notes/info")
                    self.assertEqual((s, b.get("greeting")), (200, f"hi {app}"), b)
                    # The worker runs as the app's own identity with no capabilities.
                    fields = status_fields(pid)
                    uid = int(fields["Uid"].split()[0])
                    self.assertGreaterEqual(uid, APP_ID_MIN, version)
                    self.assertEqual(fields["CapEff"].strip(), "0000000000000000", version)
                    self.assertEqual(fields["NoNewPrivs"].strip(), "1", version)
                    # Outbound network is closed with egress off (default), management included.
                    s, _, b = gw.host(host, path=f"/api/test/fetch?url=http://127.0.0.1:{mgmt}/api/v1/info")
                    self.assertEqual(s, 200, b)
                    self.assertIn("error", b, (version, b))
                    # Cron discovery works on this runtime's worker (D36).
                    jobs = self.app(gw, app)["resources"]["scheduled_jobs"]
                    self.assertIn("runtime-tick", [j["id"] for j in jobs["jobs"]], (version, jobs))
                    # The managed identity (provisioned at creation, then rotated: both run this
                    # app's runtime, with its settings-encryption key) reads through delegation.
                    self.note(gw, app, "delegated")
                    s, _, b = gw.host(host, path="/api/collections/notes/records")
                    collection = b["items"][0]["collectionId"]
                    prefix = f"/api/v1/apps/{app}/pocketbase"
                    s, _, b = gw.api("POST", prefix + "/identity/rotate", {})
                    self.assertEqual(s, 204, (version, b))
                    self.assertEqual(self.worker(gw, app)[1], str(gw.runtime(version)))
                    s, _, b = gw.api("GET", f"{prefix}/records/{collection}")
                    self.assertEqual((s, [r["title"] for r in b.get("items", [])]), (200, ["delegated"]), (version, b))
                    # Saved settings are encrypted with the app's own key on every runtime (D80)
                    # and read back through it.
                    s, _, b = gw.api("PATCH", prefix + "/settings", {"appName": f"Runtime {version}"})
                    self.assertEqual(s, 200, (version, b))
                    s, _, b = gw.api("GET", prefix + "/settings")
                    self.assertEqual((s, b.get("appName")), (200, f"Runtime {version}"), (version, b))
                    db = gw.data / "apps" / app / "pb_data" / "data.db"
                    c = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
                    raw = c.execute("SELECT value FROM _params WHERE id='settings'").fetchone()[0]
                    c.close()
                    self.assertNotIn(b"Runtime", raw if isinstance(raw, bytes) else raw.encode(), "settings are stored encrypted")


if __name__ == "__main__":
    unittest.main()
