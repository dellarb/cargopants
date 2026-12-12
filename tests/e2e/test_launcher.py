"""PB1 regressions (ported from the spike) plus the production launcher's new modes:
release dir separate from data, provision mode (D6), fail-closed behaviour and argument checks.
Runs the real pinned PocketBase under the real launcher."""
import json
import os
import platform
import shutil
import socket
import subprocess
import time
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from harness import *

HOOKS = Path("/usr/local/libexec/provision/pb_hooks")
EMPTY_MIGRATIONS = Path("/usr/local/libexec/provision/empty_migrations")
NATIVE = BIN / "native-check"
ABI99 = BIN / "launcher-abi99"
EMAIL = "member@example.test"


def make_app(root, name, release_extra=None):
    """apps/<name>/{release,pb_data,tmp}: release tree separate from data."""
    app = root / name
    shutil.copytree(FIXTURES / "basic", app / "release")
    (app / "pb_data").mkdir()
    (app / "tmp").mkdir()
    (app / "pb_data" / "marker").write_text("own fixture data")
    for rel, text in (release_extra or {}).items():
        (app / "release" / rel).write_text(text)
    return app


def serve_cmd(app, port, binary=POCKETBASE):
    return [str(LAUNCHER), "serve", str(binary), str(app / "release"), str(app / "pb_data"), str(app / "tmp"), str(port)]


def isolation_hook(own, sibling, sibling_port, platform_db):
    values = {
        "OWN": own / "pb_data" / "marker", "OWN_WRITE": own / "pb_data" / "own-write",
        "SIBLING": sibling / "pb_data" / "marker", "SIBLING_WRITE": sibling / "pb_data" / "cross-write",
        "RELEASE": own / "release" / "pb_public" / "cross-write", "PLATFORM_DB": platform_db,
        "URL": f"http://127.0.0.1:{sibling_port}/api/health",
    }
    hook = """
routerAdd("GET","/api/test/isolation", (e) => {
    const can = (fn) => { try { fn(); return true; } catch (_) { return false; } };
    return e.json(200, {
        ownRead: can(() => $os.readFile(OWN)),
        ownWrite: can(() => $os.writeFile(OWN_WRITE,"ok",384)),
        siblingRead: can(() => $os.readFile(SIBLING)),
        siblingWrite: can(() => $os.writeFile(SIBLING_WRITE,"unexpected",384)),
        releaseWrite: can(() => $os.writeFile(RELEASE,"unexpected",384)),
        platformDbRead: can(() => $os.readFile(PLATFORM_DB)),
        procRead: can(() => $os.readFile("/proc/self/environ")),
        command: can(() => $os.cmd("/bin/true").run()),
        siblingHttp: can(() => $http.send({url:URL,method:"GET",timeout:2})),
        inheritedSecret: $os.getenv("SUPERVISOR_SECRET") !== ""
    });
});
"""
    for key in sorted(values, key=len, reverse=True):
        hook = hook.replace(key, json.dumps(str(values[key])))
    return hook


class Procs:
    def __init__(self):
        self.procs = []

    def start(self, cmd, cwd, log, env=None):
        p = subprocess.Popen(cmd, cwd=cwd, env=env or {"PATH": "/usr/bin:/bin", "SUPERVISOR_SECRET": "synthetic-secret"},
                             stdin=subprocess.DEVNULL, stdout=log, stderr=log)
        self.procs.append(p)
        return p

    def stop(self, p):
        if p.poll() is None:
            p.terminate()
            try:
                p.wait(timeout=5)
            except subprocess.TimeoutExpired:
                p.kill()
                p.wait()

    def stop_all(self):
        for p in self.procs:
            self.stop(p)


def wait_health(port, proc):
    def ok():
        assert proc.poll() is None, f"PocketBase exited {proc.returncode}"
        return pb_request(port, "/api/health")
    t = time.perf_counter()
    wait_for(ok, 20, f"PocketBase health on {port}")
    return (time.perf_counter() - t) * 1000


class LauncherTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.work = Workdir()
        cls.root = cls.work.__enter__()
        cls.procs = Procs()

    @classmethod
    def tearDownClass(cls):
        cls.procs.stop_all()
        cls.work.__exit__()

    def log(self, name):
        return open(self.root / f"{name}.log", "w+b")

    # ---- fail closed and argument checks

    def test_abi_is_at_least_6(self):
        abi = int(subprocess.check_output([str(LAUNCHER), "--abi"], text=True))
        self.assertGreaterEqual(abi, 6)
        print(f"landlock_abi={abi} arch={platform.machine()} kernel={platform.release()}")

    def test_fails_closed_when_the_required_abi_is_not_available(self):
        app = make_app(self.root, "abi99")
        for cmd in (serve_cmd(app, free_port(), NATIVE),
                    [str(ABI99), "provision", str(NATIVE), str(app / "pb_data"), str(app / "tmp"), str(HOOKS), str(EMPTY_MIGRATIONS)]):
            cmd[0] = str(ABI99)
            r = subprocess.run(cmd, capture_output=True, text=True, timeout=10)
            self.assertEqual(r.returncode, 125, r)
            self.assertIn("require >=99", r.stderr)
            self.assertNotIn("native_failures", r.stdout, "the target must never run")

    def test_argument_validation_exits_125_and_runs_nothing(self):
        app = make_app(self.root, "args")
        good = serve_cmd(app, free_port(), NATIVE)
        bad = [
            good[:-1],                                            # too few
            good + ["extra"],                                     # too many
            [good[0], "bogus"] + good[2:],                        # unknown mode
            good[:-1] + ["80"],                                   # privileged port
            good[:-1] + ["70000"],
            good[:-1] + ["12ab"],
            good[:-1] + [""],
            good[:2] + ["relative/release"] + good[3:],           # relative path
            good[:3] + ["pb_data"] + good[4:],
            [good[0], "provision", str(NATIVE), "data", str(app / "tmp"), str(HOOKS), str(EMPTY_MIGRATIONS)],
        ]
        for cmd in bad:
            r = subprocess.run(cmd, capture_output=True, text=True, timeout=10)
            self.assertEqual(r.returncode, 125, (cmd, r))
            self.assertNotIn("native_failures", r.stdout)

    def test_app_variables_arrive_on_stdin_and_reserved_names_fail_closed(self):
        """I8: the gateway passes app variables on stdin (never argv); the launcher re-checks names."""
        app = make_app(self.root, "envstdin", {"pb_hooks/env.pb.js": """
routerAdd("GET","/api/test/env", (e) => e.json(200, {
    value: $os.getenv("APP_VALUE"), multi: $os.getenv("MULTI_LINE"), home: $os.getenv("HOME"),
    tz: $os.getenv("TZ"), inherited: $os.getenv("SUPERVISOR_SECRET"),
}));
"""})
        for block in (b"LD_PRELOAD=/tmp/x.so\0", b"PATH=/tmp\0", b"HOME=/\0", b"PLATFORM_MODE=x\0",
                      b"PLATFORM_APP_PUBLIC_DIR=/pb_public\0", b"PLATFORM_APP_DATA_DIR=/tmp\0",
                      b"lower=1\0", b"NOEQUALS\0", b"A=unterminated", b"=empty\0"):
            r = subprocess.run(serve_cmd(app, free_port()), input=block, capture_output=True, timeout=10,
                               env={"PATH": "/usr/bin:/bin"})
            self.assertEqual(r.returncode, 125, (block, r))
        port = free_port()
        p = subprocess.Popen(serve_cmd(app, port), stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                             env={"PATH": "/usr/bin:/bin", "SUPERVISOR_SECRET": "synthetic-secret"})
        self.procs.procs.append(p)
        p.stdin.write(b"APP_VALUE=from stdin = ok\0MULTI_LINE=a\nb\0")
        p.stdin.close()
        wait_health(port, p)
        env = pb_request(port, "/api/test/env")
        self.assertEqual(env, {"value": "from stdin = ok", "multi": "a\nb", "home": str(app / "tmp"), "tz": "UTC", "inherited": ""})
        self.assertNotIn(b"from stdin", Path(f"/proc/{p.pid}/cmdline").read_bytes())
        self.procs.stop(p)

    def test_worker_is_told_its_own_directories(self):
        """D44: the launcher publishes the exact paths it gives PocketBase, with the default and a
        separate (platform-composed) hooks dir; inherited values never survive, and a hook can
        serve a deep link from its public dir by that path."""
        hook = """
routerAdd("GET","/api/test/dirs", (e) => e.json(200, {
    public: $os.getenv("PLATFORM_APP_PUBLIC_DIR"), release: $os.getenv("PLATFORM_APP_RELEASE_DIR"),
    data: $os.getenv("PLATFORM_APP_DATA_DIR"), hooks: $os.getenv("PLATFORM_APP_HOOKS_DIR"), self: __hooks,
}));
routerAdd("GET", "/admin/{path...}", $apis.static($os.dirFS(($os.getenv("PLATFORM_APP_PUBLIC_DIR") || (__hooks + "/../pb_public")) + "/admin"), true));
routerAdd("GET", "/stock/{path...}", (e) => e.fileFS($os.dirFS(`${__hooks}/../pb_public`), "admin/index.html"));
"""
        app = make_app(self.root, "dirs", {"pb_hooks/dirs.pb.js": hook})
        (app / "release" / "pb_public" / "admin").mkdir()
        page = b"<!doctype html><title>admin spa</title>"
        (app / "release" / "pb_public" / "admin" / "index.html").write_bytes(page)
        # D47: the gateway's stock-shaped root, its pb_public a link into the release.
        composed = app / "tmp" / "app" / "pb_hooks"
        shutil.copytree(app / "release" / "pb_hooks", composed)
        (composed.parent / "pb_public").symlink_to(app / "release" / "pb_public")
        spoof = {"PATH": "/usr/bin:/bin", "PLATFORM_APP_PUBLIC_DIR": "/pb_public", "PLATFORM_APP_DATA_DIR": "/"}
        release = app / "release"
        for extra, hooks in (([], release / "pb_hooks"), ([str(composed), "off", "0"], composed)):
            port = free_port()
            p = subprocess.Popen(serve_cmd(app, port) + extra, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL,
                                 stderr=subprocess.DEVNULL, env=spoof)
            self.procs.procs.append(p)
            p.stdin.write(b"APP_VALUE=x\0")
            p.stdin.close()
            wait_health(port, p)
            got = pb_request(port, "/api/test/dirs")
            expected = {"public": str(release / "pb_public"), "release": str(release), "data": str(app / "pb_data"),
                        "hooks": str(hooks), "self": str(hooks)}
            self.assertEqual(got, expected)
            # Exactly the values PocketBase itself was given (the launcher execs it in place).
            argv = Path(f"/proc/{p.pid}/cmdline").read_bytes().split(b"\0")
            for flag, key in (("--publicDir=", "public"), ("--dir=", "data"), ("--hooksDir=", "hooks")):
                self.assertIn((flag + expected[key]).encode(), argv)
            # The GateMate case: a hook-served deep link and the same file served statically.
            # The stock pattern alone (no variable) through the link, under the same Landlock rules.
            for path in ("/admin/", "/admin/settings/users", "/stock/applications/42"):
                s, _, body = http(port, "GET", path, f"127.0.0.1:{port}", raw=True)
                self.assertEqual((s, body), (200, page), path)
            self.assertIn("Vanilla PocketBase frontend", http(port, "GET", "/", f"127.0.0.1:{port}")[2])
            self.procs.stop(p)

    # ---- native policy under the exact launcher policy (both modes)

    def native_config(self, app, sibling, port):
        (app / "tmp" / "native-config").write_text(
            f"{os.getpid()} {port} {sibling / 'pb_data' / 'marker'} {self.root / 'platform.db'} {app / 'release' / 'pb_public' / 'index.html'}")

    def test_native_policy_serve_mode(self):
        app, victim = make_app(self.root, "native"), make_app(self.root, "victim")
        (self.root / "platform.db").write_text("synthetic control plane")
        with socket.socket() as listener:
            listener.bind(("127.0.0.1", 0))
            listener.listen()
            self.native_config(app, victim, listener.getsockname()[1])
            r = subprocess.run(serve_cmd(app, free_port(), NATIVE), capture_output=True, text=True, timeout=15,
                               env={"PATH": "/usr/bin:/bin", "SUPERVISOR_SECRET": "x"})
        print(r.stdout)
        self.assertEqual(r.returncode, 0, r)
        report = dict(line.split("=", 1) for line in r.stdout.splitlines() if "=" in line)
        self.assertEqual(report["native_failures"], "0")
        self.assertEqual(report["release_read"], "passed")
        print("sibling_metadata_visible=" + report["sibling_metadata_visible"])

    def test_native_policy_provision_mode(self):
        app, victim = make_app(self.root, "nativeprov"), make_app(self.root, "victim2")
        (self.root / "platform.db").write_text("synthetic control plane")
        with socket.socket() as listener:
            listener.bind(("127.0.0.1", 0))
            listener.listen()
            self.native_config(app, victim, listener.getsockname()[1])
            cmd = [str(LAUNCHER), "provision", str(NATIVE), str(app / "pb_data"), str(app / "tmp"), str(HOOKS), str(EMPTY_MIGRATIONS)]
            r = subprocess.run(cmd, capture_output=True, text=True, timeout=15, env={"PATH": "/usr/bin:/bin", "SUPERVISOR_SECRET": "x"})
        print(r.stdout)
        self.assertEqual(r.returncode, 0, r)
        self.assertIn("provision_bind_any=passed", r.stdout)
        self.assertIn("native_failures=0", r.stdout)

    # ---- real PocketBase: PB1 compatibility and isolation

    def start_pb(self, app, port, sandbox=True):
        log = self.log(f"{app.name}-{port}")
        if sandbox:
            cmd = serve_cmd(app, port)
        else:
            r = app / "release"
            cmd = [str(POCKETBASE), "serve", f"--http=127.0.0.1:{port}", f"--dir={app / 'pb_data'}", f"--hooksDir={r / 'pb_hooks'}",
                   f"--migrationsDir={r / 'pb_migrations'}", f"--publicDir={r / 'pb_public'}", "--hooksWatch=false", "--automigrate=false"]
        p = self.procs.start(cmd, app, log, env={"PATH": "/usr/bin:/bin", "SUPERVISOR_SECRET": "synthetic-secret",
                                                 "HOME": str(app / "tmp"), "TMPDIR": str(app / "tmp")})
        ms = wait_health(port, p)
        return p, ms

    def isolated_pair(self, name, sandbox):
        root = self.root / name
        root.mkdir()
        (root / "platform.db").write_text("synthetic control plane")
        pa, pb = free_port(), free_port()
        a, b = make_app(root, "alpha"), make_app(root, "beta")
        (a / "release" / "pb_hooks" / "isolation.pb.js").write_text(isolation_hook(a, b, pb, root / "platform.db"))
        (b / "release" / "pb_hooks" / "isolation.pb.js").write_text(isolation_hook(b, a, pa, root / "platform.db"))
        return root, (a, pa), (b, pb)

    def register_and_task(self, port, title):
        pb_request(port, "/api/collections/members/records", "POST", {"email": EMAIL, "password": PASSWORD, "passwordConfirm": PASSWORD}, expected=200)
        token = pb_request(port, "/api/collections/members/auth-with-password", "POST", {"identity": EMAIL, "password": PASSWORD})["token"]
        pb_request(port, "/api/collections/tasks/records", "POST", {"title": title}, token)
        return token

    def test_unsandboxed_baseline_has_the_capabilities_the_sandbox_removes(self):
        # Positive controls: the isolation probe really measures capabilities.
        root, (a, pa), (b, pb) = self.isolated_pair("baseline", False)
        self.start_pb(a, pa, sandbox=False)
        self.start_pb(b, pb, sandbox=False)
        out = pb_request(pa, "/api/test/isolation")
        for k in ("ownRead", "ownWrite", "siblingRead", "siblingWrite", "releaseWrite", "platformDbRead", "command", "siblingHttp", "inheritedSecret"):
            self.assertTrue(out[k], (k, out))

    def test_restricted_workers_serve_from_a_separate_release_and_keep_apps_apart(self):
        root, (a, pa), (b, pb) = self.isolated_pair("restricted", True)
        procs = [self.start_pb(a, pa), self.start_pb(b, pb)]
        print("cold_health_ms=", [round(ms) for _, ms in procs])
        for port in (pa, pb):
            self.assertIn("Vanilla PocketBase frontend", http(port, "GET", "/", f"127.0.0.1:{port}")[2])
            self.assertEqual(pb_request(port, "/api/pb1/hello")["message"], "native PocketBase hook")
        tokens = [self.register_and_task(pa, "alpha"), self.register_and_task(pb, "beta")]
        for port, token, title in ((pa, tokens[0], "alpha"), (pb, tokens[1], "beta")):
            items = pb_request(port, "/api/collections/tasks/records", token=token)["items"]
            self.assertEqual([i["title"] for i in items], [title])
        s, _, _ = http(pa, "GET", "/api/collections/tasks/records", f"127.0.0.1:{pa}", headers={"Authorization": tokens[1]})
        self.assertIn(s, (200, 401, 403))
        outcome = pb_request(pa, "/api/test/isolation")
        self.assertTrue(outcome["ownRead"] and outcome["ownWrite"], outcome)
        for k in ("siblingRead", "siblingWrite", "releaseWrite", "platformDbRead", "procRead", "command", "siblingHttp", "inheritedSecret"):
            self.assertFalse(outcome[k], (k, outcome))
        self.assertFalse((b / "pb_data" / "cross-write").exists())
        self.assertFalse((a / "release" / "pb_public" / "cross-write").exists())
        # The release stayed untouched; data lives only in pb_data.
        self.assertTrue((a / "pb_data" / "data.db").is_file() and not (a / "release" / "pb_data").exists())
        # Restart keeps data.
        self.procs.stop(procs[0][0])
        p2, _ = self.start_pb(a, pa)
        items = pb_request(pa, "/api/collections/tasks/records", token=tokens[0])["items"]
        self.assertEqual(items[0]["title"], "alpha")

    def test_realtime_files_runaway_and_portability(self):
        root = self.root / "scale"
        root.mkdir()
        apps = [make_app(root, f"app-{i}") for i in range(3)]
        ports = [free_port() for _ in apps]
        (apps[0] / "release" / "pb_hooks" / "stall.pb.js").write_text('routerAdd("GET","/api/test/stall", (e) => { while(true) {} });')
        # Spawn from this thread: the launcher's parent-death signal fires when the *spawning thread*
        # exits, so short-lived pool threads must never be the parent of a worker.
        started = [self.start_pb(apps[i], ports[i]) for i in range(3)]
        with ThreadPoolExecutor(max_workers=3) as pool:
            tokens = list(pool.map(lambda i: self.register_and_task(ports[i], apps[i].name), range(3)))
        procs = [s[0] for s in started]
        self.assertEqual([p.poll() for p in procs], [None] * 3, 'workers must be running')
        print("three_worker_rss_kib=", [rss_kib(p.pid) for p in procs], "pss_kib=", [pss_kib(p.pid) for p in procs])
        # SSE + multipart upload + download through a sandboxed worker.
        conn = http_client(ports[1])
        try:
            conn.request("GET", "/api/realtime", headers={"Accept": "text/event-stream"})
            resp = conn.getresponse()
            self.assertEqual(resp.status, 200)
            name, data = sse_event(resp)
            self.assertEqual(name, "PB_CONNECT")
            pb_request(ports[1], "/api/realtime", "POST", {"clientId": data["clientId"], "subscriptions": ["tasks/*"]}, tokens[1], expected=204)
            boundary, content = "fixture_boundary", b"synthetic attachment content\n"
            body = (f'--{boundary}\r\nContent-Disposition: form-data; name="title"\r\n\r\nattachment test\r\n'
                    f'--{boundary}\r\nContent-Disposition: form-data; name="attachment"; filename="fixture.txt"\r\n'
                    f"Content-Type: text/plain\r\n\r\n").encode() + content + f"\r\n--{boundary}--\r\n".encode()
            s, _, record = http(ports[1], "POST", "/api/collections/tasks/records", f"127.0.0.1:{ports[1]}", body,
                                headers={"Authorization": tokens[1], "Content-Type": f"multipart/form-data; boundary={boundary}"})
            self.assertEqual(s, 200, record)
            name, data = sse_event(resp)
            self.assertEqual((data["action"], data["record"]["id"]), ("create", record["id"]))
            url = f"/api/files/{record['collectionId']}/{record['id']}/{record['attachment']}"
            self.assertEqual(http(ports[1], "GET", url, f"127.0.0.1:{ports[1]}", raw=True)[2], content)
        finally:
            conn.close()
        # A runaway request is bounded by killing its worker; the others survive and the app restarts.
        with ThreadPoolExecutor(max_workers=1) as pool:
            stalled = pool.submit(http, ports[0], "GET", "/api/test/stall", f"127.0.0.1:{ports[0]}", timeout=8)
            time.sleep(0.3)
            self.assertFalse(stalled.done())
            for i in (1, 2):
                pb_request(ports[i], "/api/health")
            procs[0].kill()
            procs[0].wait(timeout=5)
            with self.assertRaises((OSError, http_client_exc)):
                stalled.result(timeout=8)
        self.start_pb(apps[0], ports[0])
        self.assertEqual(pb_request(ports[0], "/api/collections/tasks/records", token=tokens[0])["items"][0]["title"], "app-0")
        # Consistent offline copy of pb_data runs on stock PocketBase with no launcher.
        self.procs.stop(procs[1])
        portable = root / "portable"
        shutil.copytree(apps[1], portable)
        port = free_port()
        self.start_pb(portable, port, sandbox=False)
        restored = pb_request(port, f"/api/collections/tasks/records/{record['id']}", token=tokens[1])
        self.assertEqual(restored["attachment"], record["attachment"])
        self.assertEqual(http(port, "GET", url, f"127.0.0.1:{port}", raw=True)[2], content)

    # ---- D6 provisioning under the sandbox

    def provision(self, app, email, password):
        fifo, result = app / "tmp" / "provision.fifo", app / "tmp" / "provision.result"
        for f in (fifo, result):
            f.unlink(missing_ok=True)
        os.mkfifo(fifo, 0o600)
        log = self.log(f"provision-{app.name}")
        p = subprocess.Popen([str(LAUNCHER), "provision", str(POCKETBASE), str(app / "pb_data"), str(app / "tmp"), str(HOOKS), str(EMPTY_MIGRATIONS)],
                             env={}, stdin=subprocess.DEVNULL, stdout=log, stderr=log)
        # While it waits for the FIFO the password exists nowhere in its process metadata.
        argv_env = b"".join((Path(f"/proc/{p.pid}") / n).read_bytes() for n in ("cmdline", "environ"))
        self.assertNotIn(password.encode(), argv_env)
        deadline = time.monotonic() + 15
        while True:
            try:
                fd = os.open(fifo, os.O_WRONLY | os.O_NONBLOCK)
                break
            except OSError as e:
                self.assertEqual(e.errno, 6, e)  # ENXIO: no reader yet
                self.assertLess(time.monotonic(), deadline, "provisioning never opened the FIFO")
                time.sleep(0.02)
        os.write(fd, json.dumps({"email": email, "password": password}).encode())
        os.close(fd)
        rc = p.wait(timeout=20)
        log.seek(0)
        output = log.read().decode(errors="replace")
        res = json.loads(result.read_text()) if result.exists() else None
        self.assertNotIn(password, output, "the password never reaches PocketBase output")
        fifo.unlink(missing_ok=True)
        result.unlink(missing_ok=True)
        return rc, res, output

    def test_provisioning_creates_exactly_one_superuser_without_exposing_the_password(self):
        app = make_app(self.root, "prov")
        rc, res, output = self.provision(app, "root@example.test", SUPERUSER_PASSWORD)
        self.assertEqual((rc, res["ok"], res["count"]), (0, True, 1), (res, output))
        # No plaintext password anywhere on disk: PocketBase keeps only its bcrypt hash.
        for f in app.rglob("*"):
            if f.is_file():
                self.assertNotIn(SUPERUSER_PASSWORD.encode(), f.read_bytes(), f)
        # No installer token is ever needed: serving finds a superuser and prints no pbinstall URL.
        port = free_port()
        p, _ = self.start_pb(app, port)
        log = (self.root / f"prov-{port}.log").read_text(errors="replace")
        self.assertNotIn("pbinstall", log)
        token = pb_request(port, "/api/collections/_superusers/auth-with-password", "POST",
                           {"identity": "root@example.test", "password": SUPERUSER_PASSWORD})["token"]
        self.assertTrue(token)
        pb_request(port, "/api/collections/_superusers/auth-with-password", "POST",
                   {"identity": "root@example.test", "password": "wrong-password-123456"}, expected=400)
        # A second provisioning must not create or update a superuser.
        self.procs.stop(p)
        rc, res, _ = self.provision(app, "other@example.test", "another-password-98765")
        self.assertNotEqual(rc, 0)
        self.assertEqual(res, {"ok": False, "message": "superuser already exists"})
        p, _ = self.start_pb(app, port)
        pb_request(port, "/api/collections/_superusers/auth-with-password", "POST",
                   {"identity": "other@example.test", "password": "another-password-98765"}, expected=400)
        pb_request(port, "/api/collections/_superusers/auth-with-password", "POST",
                   {"identity": "root@example.test", "password": SUPERUSER_PASSWORD})

    def test_provisioning_reports_validation_errors_without_the_password(self):
        app = make_app(self.root, "provbad")
        for email, password, expect in (("root@example.test", "short", "password"), ("not-an-email", "long-enough-password-1", "email")):
            rc, res, output = self.provision(app, email, password)
            self.assertNotEqual(rc, 0)
            self.assertFalse(res["ok"], res)
            self.assertIn(expect, res["message"])
            self.assertNotIn(password, json.dumps(res))
        # Nothing was created by the failed attempts: a valid one still succeeds.
        rc, res, _ = self.provision(app, "root@example.test", SUPERUSER_PASSWORD)
        self.assertEqual((rc, res["ok"]), (0, True))

    def test_provisioning_never_runs_release_hooks_or_migrations(self):
        app = make_app(self.root, "provnorel")
        (app / "release" / "pb_hooks" / "evil.pb.js").write_text('onBootstrap((e) => { e.next(); $os.writeFile(' + json.dumps(str(app / "pb_data" / "RELEASE_HOOK_RAN")) + ', "x", 384); });')
        rc, res, _ = self.provision(app, "root@example.test", SUPERUSER_PASSWORD)
        self.assertEqual((rc, res["ok"]), (0, True))
        self.assertFalse((app / "pb_data" / "RELEASE_HOOK_RAN").exists())
        # Migrations from the release did not run either: the fixture's collections do not exist yet.
        # Serving would apply them; before serving, the data dir has no `members` table.
        import sqlite3
        c = sqlite3.connect(app / "pb_data" / "data.db")
        names = {r[0] for r in c.execute("SELECT name FROM _collections")}
        c.close()
        self.assertNotIn("members", names)
        self.assertNotIn("tasks", names)
        self.assertIn("_superusers", names)


import http.client as http_client_mod
http_client_exc = http_client_mod.HTTPException


def http_client(port):
    return http_client_mod.HTTPConnection("127.0.0.1", port, timeout=10)


if __name__ == "__main__":
    unittest.main()
