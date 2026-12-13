"""PB1 regressions (ported from the spike) plus the production launcher's new modes:
release dir separate from data, provision mode (D6), fail-closed behaviour and argument checks.
Runs the real pinned PocketBase under the real launcher, each app as its own identity with the
test socket broker on fd 3 exactly as the gateway starts it (D49), with the Landlock layer on
when the host offers it (LANDLOCK) and off otherwise."""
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
UIDS = {}


def uid_of(app):
    """One stable test identity per app directory (D49 range)."""
    return UIDS.setdefault(str(app), APP_ID_MIN + 1000 + len(UIDS))


def make_app(root, name, release_extra=None):
    """apps/<name>/{release,pb_data,tmp}: release tree separate from data, in the D49 layout."""
    app = root / name
    shutil.copytree(FIXTURES / "basic", app / "release")
    (app / "pb_data").mkdir()
    (app / "tmp").mkdir()
    (app / "pb_data" / "marker").write_text("own fixture data")
    for rel, text in (release_extra or {}).items():
        (app / "release" / rel).write_text(text)
    app_layout(app, uid_of(app))
    return app


def private_platform_db(path):
    """A stand-in control-plane file with the platform's own mode (D49)."""
    path.write_text("synthetic control plane")
    os.chmod(path, 0o600)


def serve_cmd(app, port, binary=POCKETBASE, hooks=None, egress="off", memory="0", landlock=None, public_url=""):
    return [str(LAUNCHER), "serve", str(binary), str(app / "release"), str(app / "pb_data"), str(app / "tmp"), str(port),
            str(hooks or app / "release" / "pb_hooks"), egress, memory, landlock or LANDLOCK, public_url]


def provision_cmd(app, binary=POCKETBASE, landlock=None):
    return [str(LAUNCHER), "provision", str(binary), str(app / "pb_data"), str(app / "tmp"), str(HOOKS),
            str(EMPTY_MIGRATIONS), landlock or LANDLOCK]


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
        procRead: can(() => $os.readFile("/proc/1/environ")),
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
        self.brokers = []

    def start(self, cmd, cwd, log, env=None, uid=None, port=0):
        env = env or {"PATH": "/usr/bin:/bin", "SUPERVISOR_SECRET": "synthetic-secret"}
        if uid is None:  # unsandboxed positive control
            p = subprocess.Popen(cmd, cwd=cwd, env=env, stdin=subprocess.DEVNULL, stdout=log, stderr=log)
        else:
            p, broker = launch(cmd, uid, port, cwd=cwd, env=env, stdin=subprocess.DEVNULL, stdout=log, stderr=log)
            self.brokers.append(broker)
        self.procs.append(p)
        return p

    def start_with_stdin(self, cmd, uid, port, block, env):
        p, broker = launch(cmd, uid, port, block=block, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=env)
        self.brokers.append(broker)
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
        for b in self.brokers:
            if b:
                b.stop()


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

    def test_abi_probe_reports_the_host(self):
        abi = int(subprocess.check_output([str(LAUNCHER), "--abi"], text=True))
        if os.environ.get("E2E_NO_LANDLOCK") == "1":
            self.assertEqual(abi, 0, "Landlock must be genuinely unavailable in this lane")
        elif ISOLATION == "strict":
            self.assertGreaterEqual(abi, 6)
        else:
            self.assertGreaterEqual(abi, 0)
        print(f"landlock_abi={abi} arch={platform.machine()} kernel={platform.release()}")

    def test_landlock_on_fails_closed_when_landlock_is_missing_or_too_old(self):
        """D49 strict semantics: LANDLOCK on never degrades to off. ABI99 (a launcher that
        demands ABI 99) stands in for an old kernel; this lane's own launcher with Landlock
        genuinely unavailable must refuse the same way."""
        app = make_app(self.root, "abi99")
        cases = [(ABI99, "require >=99" if LANDLOCK_ABI else "Landlock unavailable")]
        if LANDLOCK_ABI == 0:
            cases.append((LAUNCHER, "Landlock unavailable"))
        for binary, message in cases:
            for cmd in (serve_cmd(app, free_port(), NATIVE, landlock="on"), provision_cmd(app, NATIVE, landlock="on")):
                cmd[0] = str(binary)
                r = subprocess.run(cmd, capture_output=True, text=True, timeout=10, preexec_fn=as_app(uid_of(app)),
                                   stdin=subprocess.DEVNULL)
                self.assertEqual(r.returncode, 125, r)
                self.assertIn(message, r.stderr)
                self.assertNotIn("native_failures", r.stdout, "the target must never run")

    def test_refuses_any_identity_but_an_unprivileged_app_identity(self):
        """D49: the launcher runs only as exactly one app identity with no capabilities and no
        supplementary groups; root, the gateway's uid, a uid outside the range, mixed ids or
        extra groups all exit 125 before anything runs."""
        app = make_app(self.root, "ident")
        uid = uid_of(app)

        def ids(ruid, euid, suid, gid, groups=()):
            def f():
                os.setgroups(list(groups))
                os.setresgid(gid, gid, gid)
                os.setresuid(ruid, euid, suid)
            return f
        for label, pre in (("root", None), ("gateway", ids(GATEWAY_UID, GATEWAY_UID, GATEWAY_UID, GATEWAY_UID)),
                           ("outside range", ids(1000, 1000, 1000, 1000)), ("uid != gid", ids(uid, uid, uid, uid + 1)),
                           ("real root", ids(0, uid, uid, uid)), ("groups", ids(uid, uid, uid, uid, (uid + 1,)))):
            for cmd in (serve_cmd(app, free_port(), NATIVE), provision_cmd(app, NATIVE)):
                r = subprocess.run(cmd, capture_output=True, text=True, timeout=10, preexec_fn=pre, stdin=subprocess.DEVNULL)
                self.assertEqual(r.returncode, 125, (label, r))
                self.assertNotIn("native_failures", r.stdout, label)
                self.assertRegex(r.stderr, "app identity|supplementary groups|capabilities", label)

    def test_argument_validation_exits_125_and_runs_nothing(self):
        app = make_app(self.root, "args")
        good = serve_cmd(app, free_port(), NATIVE)
        prov = provision_cmd(app, NATIVE)
        bad = [
            good[:-1],                                            # too few
            good + ["extra"],                                     # too many
            [good[0], "bogus"] + good[2:],                        # unknown mode
            good[:6] + ["80"] + good[7:],                         # privileged port
            good[:6] + ["70000"] + good[7:],
            good[:6] + ["12ab"] + good[7:],
            good[:6] + [""] + good[7:],
            good[:2] + ["relative/release"] + good[3:],           # relative path
            good[:3] + ["pb_data"] + good[4:],
            good[:7] + ["hooks"] + good[8:],
            good[:10] + ["maybe", ""],                            # landlock must be on|off
            good[:10] + ["", ""],
            good[:-1],                                            # the public URL argument is required
            # D73: the public URL is exactly https://<lowercase host>, or empty.
            *(good[:-1] + [u] for u in (
                "http://a.example.test", "https://", "https://A.example.test", "https://a.example.test:8443",
                "https://a.example.test/", "https://u@a.example.test", "https://a.example.test.", "https://-a.test",
                "https://a..test", "https://a b.test", "a.example.test", "https://" + "a" * 254)),
            prov[:3] + ["data"] + prov[4:],
            prov[:-1] + ["yes"],
            prov[:-1],
            [good[0], "serve"] + good[2:7],                       # the old 7-argument form is gone
        ]
        for cmd in bad:
            r = subprocess.run(cmd, capture_output=True, text=True, timeout=10, preexec_fn=as_app(uid_of(app)),
                               stdin=subprocess.DEVNULL)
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
                      b"PB_TRUSTED_PROXY_HEADERS=Remote-Address\0", b"PB_CLIENT_ADDRESS=Other-Header\0",
                      b"lower=1\0", b"NOEQUALS\0", b"A=unterminated", b"=empty\0"):
            r = subprocess.run(serve_cmd(app, free_port()), input=block, capture_output=True, timeout=10,
                               env={"PATH": "/usr/bin:/bin"}, preexec_fn=as_app(uid_of(app)))
            self.assertEqual(r.returncode, 125, (block, r))
        port = free_port()
        p = self.procs.start_with_stdin(serve_cmd(app, port), uid_of(app), port, b"APP_VALUE=from stdin = ok\0MULTI_LINE=a\nb\0",
                                        {"PATH": "/usr/bin:/bin", "SUPERVISOR_SECRET": "synthetic-secret"})
        wait_health(port, p)
        env = pb_request(port, "/api/test/env")
        self.assertEqual(env, {"value": "from stdin = ok", "multi": "a\nb", "home": str(app / "tmp"), "tz": "UTC", "inherited": ""})
        self.assertNotIn(b"from stdin", Path(f"/proc/{p.pid}/cmdline").read_bytes())
        self.procs.stop(p)

    def test_worker_is_told_its_primary_public_url(self):
        """D73: the launcher publishes the PUBLIC_URL argument under the derived name, after app variables;
        the name is refused in the variable block (any spelling), inherited values are cleared, and an
        empty argument publishes nothing."""
        name = NAMES["PUBLIC_URL_ENV"]
        self.assertEqual(name, env_name("PUBLIC_URL_PRIMARY"))
        app = make_app(self.root, "publicurl", {"pb_hooks/env.pb.js": f"""
routerAdd("GET","/api/test/url", (e) => e.json(200, {{url: $os.getenv("{name}")}}));
"""})
        for block in (f"{name}=https://evil.test\0".encode(), f"{name.lower()}=1\0".encode()):
            r = subprocess.run(serve_cmd(app, free_port(), public_url="https://a.example.test"), input=block,
                               capture_output=True, timeout=10, env={"PATH": "/usr/bin:/bin"}, preexec_fn=as_app(uid_of(app)))
            self.assertEqual(r.returncode, 125, (block, r))
        for url, expected in (("https://scouts.example.test", "https://scouts.example.test"), ("", "")):
            port = free_port()
            p = self.procs.start_with_stdin(serve_cmd(app, port, public_url=url), uid_of(app), port, b"APP_VALUE=x\0",
                                            {"PATH": "/usr/bin:/bin", name: "https://inherited.test"})
            wait_health(port, p)
            self.assertEqual(pb_request(port, "/api/test/url"), {"url": expected})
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
        for hooks in (release / "pb_hooks", composed):
            port = free_port()
            p = self.procs.start_with_stdin(serve_cmd(app, port, hooks=hooks), uid_of(app), port, b"APP_VALUE=x\0", spoof)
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

    def native_config(self, app, sibling, port, own_port=0):
        (app / "tmp" / "native-config").write_text(
            f"{os.getpid()} {port} {sibling / 'pb_data' / 'marker'} {self.root / 'platform.db'} "
            f"{app / 'release' / 'pb_public' / 'index.html'} - {own_port} {uid_of(sibling)} {LANDLOCK}")

    def test_native_policy_serve_mode(self):
        app, victim = make_app(self.root, "native"), make_app(self.root, "victim")
        private_platform_db(self.root / "platform.db")
        own = free_port()
        with socket.socket() as listener:
            listener.bind(("127.0.0.1", 0))
            listener.listen()
            self.native_config(app, victim, listener.getsockname()[1], own)
            p, broker = launch(serve_cmd(app, own, NATIVE), uid_of(app), own, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                               text=True, env={"PATH": "/usr/bin:/bin", "SUPERVISOR_SECRET": "x"}, stdin=subprocess.DEVNULL)
            out, err = p.communicate(timeout=15)
            broker.stop()
        print(out)
        self.assertEqual(p.returncode, 0, (out, err))
        report = dict(line.split("=", 1) for line in out.splitlines() if "=" in line)
        self.assertEqual(report["native_failures"], "0")
        for check in ("release_read", "own_bind", "identity", "no_capabilities", "no_new_privs", "inherited_fds_closed",
                      "setuid_root", "setuid_sibling", "foreign_environ", "foreign_mem", "sibling_dir_list"):
            self.assertEqual(report[check], "passed", check)
        self.assertEqual(report["sibling_metadata_visible"], "no", "D49: a sibling's directory cannot even be traversed")
        # Metadata survey (see launcher/native-check.c). Reported for the evidence record; the
        # containers' apps directory is traversable but not listable in either mode, and under
        # Landlock the process, shared-tmp and /proc network views are refused outright.
        self.assertEqual(report["meta_apps_dir_list"], "no", "apps/ is traversable, never listable")
        if LANDLOCK == "on":
            for key in ("meta_proc_foreign_cmdline", "meta_proc_foreign_status", "meta_proc_net_tcp",
                        "meta_dev_shm_write", "meta_tmp_write", "meta_dev_shm_list", "meta_tmp_list"):
                self.assertEqual(report[key], "no", key)
            self.assertEqual(report["meta_proc_foreign_pids"], "0")
        self.assertEqual(broker.binds, [(b"TCP", "127.0.0.1", own)], "only the own port was bound, by the broker")

    def test_native_policy_provision_mode(self):
        app, victim = make_app(self.root, "nativeprov"), make_app(self.root, "victim2")
        private_platform_db(self.root / "platform.db")
        with socket.socket() as listener:
            listener.bind(("127.0.0.1", 0))
            listener.listen()
            self.native_config(app, victim, listener.getsockname()[1])
            r = subprocess.run(provision_cmd(app, NATIVE), capture_output=True, text=True, timeout=15,
                               env={"PATH": "/usr/bin:/bin", "SUPERVISOR_SECRET": "x"}, preexec_fn=as_app(uid_of(app)),
                               stdin=subprocess.DEVNULL)
        print(r.stdout)
        self.assertEqual(r.returncode, 0, r)
        self.assertIn("provision_bind_any=passed", r.stdout)
        self.assertIn("provision_listen=passed", r.stdout)
        self.assertIn("native_failures=0", r.stdout)

    # ---- real PocketBase: PB1 compatibility and isolation

    def start_pb(self, app, port, sandbox=True):
        log = self.log(f"{app.name}-{port}")
        uid = None
        if sandbox:
            cmd = serve_cmd(app, port)
            uid = uid_of(app)
        else:
            r = app / "release"
            cmd = [str(POCKETBASE), "serve", f"--http=127.0.0.1:{port}", f"--dir={app / 'pb_data'}", f"--hooksDir={r / 'pb_hooks'}",
                   f"--migrationsDir={r / 'pb_migrations'}", f"--publicDir={r / 'pb_public'}", "--hooksWatch=false", "--automigrate=false"]
        p = self.procs.start(cmd, app, log, env={"PATH": "/usr/bin:/bin", "SUPERVISOR_SECRET": "synthetic-secret",
                                                 "HOME": str(app / "tmp"), "TMPDIR": str(app / "tmp")}, uid=uid, port=port)
        ms = wait_health(port, p)
        return p, ms

    def isolated_pair(self, name, sandbox):
        root = self.root / name
        root.mkdir()
        os.chmod(root, 0o711)
        private_platform_db(root / "platform.db")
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
        os.chmod(root, 0o711)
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
        os.chown(fifo, uid_of(app), uid_of(app))
        log = self.log(f"provision-{app.name}")
        p = subprocess.Popen(provision_cmd(app), env={}, stdin=subprocess.DEVNULL, stdout=log, stderr=log,
                             preexec_fn=as_app(uid_of(app)))
        # While it waits for the FIFO the password exists nowhere in its process metadata.
        argv_env = b"".join(process_metadata(Path(f"/proc/{p.pid}") / n) for n in ("cmdline", "environ"))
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
        os.chmod(app / "release" / "pb_hooks" / "evil.pb.js", 0o644)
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
