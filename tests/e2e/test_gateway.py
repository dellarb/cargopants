"""PB2 regressions (ported from the spike): the gateway's worker lifecycle, now driven through
the management API and platform DB instead of a JSON fixture config. Real PocketBase under the
real launcher; apps are provisioned through the API (D6), releases are seeded because release
upload is covered by the releases suite."""
import concurrent.futures
import http.client as httpc
import json
import os
import socket
import statistics
import subprocess
import time
import unittest
from pathlib import Path

from harness import *

BASE = "apps.example.test"


def host_of(i):
    return f"app-{i}.{BASE}"


def member_token(gw, host):
    gw.host(host, "POST", "/api/collections/members/records",
            body={"email": "pb2@example.test", "password": PASSWORD, "passwordConfirm": PASSWORD})
    s, _, b = gw.host(host, "POST", "/api/collections/members/auth-with-password", body={"identity": "pb2@example.test", "password": PASSWORD})
    assert s == 200, (s, b)
    return b["token"]


def authed(gw, host, method, path, body=None, token=None, expected=200):
    s, _, b = gw.host(host, method, path, body=body, headers={"Authorization": token} if token else None)
    assert s == expected, (method, host, path, s, b)
    return b


def open_stream(gw, host):
    c = httpc.HTTPConnection("127.0.0.1", gw.port, timeout=15)
    c.request("GET", "/api/realtime", headers={"Host": host, "Accept": "text/event-stream"})
    r = c.getresponse()
    assert r.status == 200, r.status
    return c, r


class GatewayLifecycle(unittest.TestCase):
    def test_app_boundaries(self):
        with Workdir() as root:
            g = Gateway(root / "data").start()
            try:
                mode = ISOLATION or "auto"
                info = g.api("GET", "/api/v1/host/status")[2]["capabilities"]["isolation"]
                self.assertEqual(info["mode"], mode)
                self.assertTrue(info["app_identities"])
                state = "disabled" if mode == "standard" else "active" if LANDLOCK_ABI >= 6 else "unavailable"
                self.assertEqual(info["landlock"]["state"], state)
                self.assertEqual("landlock" in info["mechanisms"], state == "active")
                for task in Path(f"/proc/{g.proc.pid}/task").iterdir():
                    lines = (task / "status").read_text().splitlines()
                    for field in ("CapEff", "CapBnd", "CapPrm"):
                        self.assertIn(f"{field}:\t00000000000000e3", lines)

                def deploy(name, hook):
                    g.create_app(name, f"{name}.{BASE}")
                    archive = zip_release("basic", {
                        "manifest.json": json.dumps({"version": "1", "pocketbase": "0.43.1"}),
                        "pb_hooks/check.pb.js": hook,
                    })
                    self.assertEqual(g.upload(name, archive)[0], 201)
                    s, _, body = g.activate(name, "1")
                    self.assertEqual(s, 200, body)
                    self.assertEqual(g.host(f"{name}.{BASE}", path="/api/health")[0], 200)
                    return worker_pid(g.app_port(name))

                victim = deploy("second", "// fixture")
                second = g.data / "apps/second"
                targets = [second / "pb_data/data.db", second / "releases/1/pb_public/index.html",
                           g.data / NAMES["PLATFORM_DB_FILE"], g.data / NAMES["ENCRYPTION_KEY_FILE"],
                           Path(f"/proc/{victim}/environ")]
                for f in targets:
                    self.assertTrue(f.is_file(), f)
                urls = [f"http://127.0.0.1:{g.port}/api/v1/info",
                        f"http://127.0.0.1:{g.app_port('second')}/api/health",
                        "http://169.254.169.254/", "http://[::1]/"]
                hook = """
routerAdd("GET", "/api/check", e => {
    const can = fn => { try { fn(); return true } catch (_) { return false } }
    const write = path => can(() => $os.writeFile(path, "test", 384))
    return e.json(200, {
        control: write($os.getenv("PLATFORM_APP_DATA_DIR") + "/control"),
        reads: TARGETS.map(p => can(() => $os.readFile(p))),
        writes: TARGETS.slice(0,4).map(write),
        ownRelease: write($os.getenv("PLATFORM_APP_RELEASE_DIR") + "/pb_public/new"),
        connects: URLS.map(url => can(() => $http.send({url:url,method:"GET",timeout:1})))
    })
})
""".replace("TARGETS", json.dumps(list(map(str, targets)))).replace("URLS", json.dumps(urls))
                first = deploy("first", hook)
                uid = (g.data / "apps/first/pb_data").stat().st_uid
                self.assertNotEqual(uid, (second / "pb_data").stat().st_uid)
                self.assertEqual(Path(f"/proc/{first}").stat().st_uid, uid)
                s, _, result = g.host(f"first.{BASE}", path="/api/check")
                self.assertEqual(s, 200, result)
                self.assertEqual(result, dict(control=True, reads=[False]*5, writes=[False]*4,
                                               ownRelease=False, connects=[False]*4))
                self.assertEqual(g.api("POST", "/api/v1/apps/first/restart")[0], 200)
                self.assertEqual(g.api("DELETE", "/api/v1/apps/first?confirm=first")[0], 200)
                self.assertEqual(g.host(f"second.{BASE}", path="/api/health")[0], 200)
                self.assertEqual(worker_pid(g.app_port("second")), victim)
            finally:
                g.stop()

    def test_provisioning_logs_launcher_failure_before_fifo_open(self):
        class Abi99Gateway(Gateway):
            binary = Path("/opt/abi99/bin/gateway")

        with Workdir() as root:
            gw = Abi99Gateway(root / "data", env={env_name("ISOLATION"): "strict"})
            if LANDLOCK_ABI < 6:
                rc, log = gw.start(expect_failure=True)
                self.assertNotEqual(rc, 0)
                self.assertIn("strict requires Landlock", log)
                return
            gw.start()
            try:
                status, _, body = gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})
                self.assertEqual(status, 200, body)
                status, _, body = gw.api("POST", "/api/v1/apps", {
                    "id": "probe",
                    "superuser": {"email": "admin@example.test", "password": SUPERUSER_PASSWORD},
                })
                self.assertEqual((status, code(body)), (500, "provisioning_failed"))
                self.assertEqual(body["error"]["message"], "the provisioning step did not complete")
                lines = [line for line in gw.log_tail().splitlines() if line.startswith("provisioning probe:")]
                self.assertEqual(len(lines), 1)
                self.assertIn("exited before opening FIFO", lines[0])
                self.assertIn("exit status: 125", lines[0])
                self.assertRegex(lines[0], r"stderr: Landlock ABI \d+; require >=99$")
                self.assertNotIn(SUPERUSER_PASSWORD, gw.log_tail())
                note(self, lines[0])
            finally:
                gw.stop()

    def test_pb2_regressions_through_the_api(self):
        report = {}
        with Workdir() as root:
            data = root / "data"
            gw = Gateway(data)
            gw.start()
            try:
                report["gateway_zero_rss_kib"] = rss_kib(gw.proc.pid)
                gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})
                # Eleven real apps (real provisioning); 89 more rows to reach 100 dormant apps.
                for i in range(11):
                    gw.create_app(f"app-{i}")
                    s, _, b = gw.api("PATCH", f"/api/v1/apps/app-{i}/variables", {"variables": {"PLATFORM_IDLE_TIMEOUT": {"value": "2"}}})
                    self.assertEqual(s, 200, b)
                gw.stop()
                for i in range(11):
                    seed_release(data, f"app-{i}", "1")
                for i in range(11, 100):
                    seed_dormant_app(data, f"app-{i}", host_of(i), 21000 + i)
                gw.start()
                ports = [gw.app_port(f"app-{i}") for i in range(11)]
                report["gateway_100_dormant_rss_kib"] = rss_kib(gw.proc.pid)
                self.assertEqual(children(gw.proc.pid), [], "100 dormant apps cost zero workers")
                s, _, b = gw.api("GET", "/api/v1/apps")
                self.assertEqual(len(b["apps"]), 100)
                # Unknown hosts wake nothing.
                self.assertEqual(code(gw.host("app-100." + BASE)[2]), "unknown_host")
                self.assertEqual(code(gw.host("other.example.org")[2]), "unknown_host")
                self.assertEqual(children(gw.proc.pid), [])
                # Twelve concurrent first requests share one start.
                t = time.perf_counter()
                with concurrent.futures.ThreadPoolExecutor(max_workers=12) as pool:
                    results = list(pool.map(lambda _: gw.host(host_of(0), path="/api/health")[0], range(12)))
                report["deduplicated_cold_12_ms"] = round((time.perf_counter() - t) * 1000, 1)
                self.assertEqual(results, [200] * 12)
                self.assertEqual(len(children(gw.proc.pid)), 1, children(gw.proc.pid))
                pid0 = worker_pid(ports[0])
                self.assertTrue(pid0)
                # The worker serves the release from its own directory; data lives in pb_data.
                self.assertIn("Vanilla PocketBase frontend", gw.host(host_of(0), path="/")[2])
                # Superuser provisioned through the API really exists. The native superuser API is
                # blocked by default (D29) and works once the host enables it for the app.
                s, _, b = gw.host(host_of(0), "POST", "/api/collections/_superusers/auth-with-password",
                                  body={"identity": "admin@example.test", "password": SUPERUSER_PASSWORD})
                self.assertEqual((s, code(b)), (403, "forbidden"))
                s, _, b = gw.api("PATCH", "/api/v1/apps/app-0/variables", {"variables": {"PLATFORM_ADMIN_UI": {"value": "on"}}})
                self.assertEqual(s, 200, b)
                s, _, b = gw.host(host_of(0), "POST", "/api/collections/_superusers/auth-with-password",
                                  body={"identity": "admin@example.test", "password": SUPERUSER_PASSWORD})
                self.assertEqual(s, 200, b)
                tokens = [member_token(gw, host_of(i)) for i in (0, 1)]
                rec = authed(gw, host_of(0), "POST", "/api/collections/tasks/records", {"title": "alpha"}, tokens[0])
                authed(gw, host_of(1), "POST", "/api/collections/tasks/records", {"title": "beta"}, tokens[1])
                for i, title in ((0, "alpha"), (1, "beta")):
                    items = authed(gw, host_of(i), "GET", "/api/collections/tasks/records", token=tokens[i])["items"]
                    self.assertEqual([x["title"] for x in items], [title])
                # An SSE stream outlives the idle timeout, and its worker is not put to sleep.
                conn, stream = open_stream(gw, host_of(0))
                try:
                    name, ev = sse_event(stream)
                    self.assertEqual(name, "PB_CONNECT")
                    authed(gw, host_of(0), "POST", "/api/realtime", {"clientId": ev["clientId"], "subscriptions": ["tasks/*"]}, tokens[0], expected=204)
                    time.sleep(3.2)
                    self.assertEqual(worker_pid(ports[0]), pid0, "SSE worker incorrectly slept")
                    wait_for(lambda: worker_pid(ports[1]) is None, 10, "idle worker eviction")
                    authed(gw, host_of(0), "PATCH", f"/api/collections/tasks/records/{rec['id']}", {"title": "updated"}, tokens[0])
                    _, ev = sse_event(stream)
                    self.assertEqual(ev["record"]["title"], "updated")
                finally:
                    conn.close()
                wait_for(lambda: worker_pid(ports[0]) is None, 10, "sleep after the stream closed")
                items = authed(gw, host_of(0), "GET", "/api/collections/tasks/records", token=tokens[0])["items"]
                self.assertEqual(items[0]["title"], "updated", "sleep/wake preserves data")
                # Crash recovery: kill -9 then request; and five immediate kill/request races.
                pid = worker_pid(ports[0])
                os.kill(pid, 9)
                wait_for(lambda: not Path(f"/proc/{pid}").exists(), 5, "worker reaped")
                self.assertEqual(authed(gw, host_of(0), "GET", "/api/collections/tasks/records", token=tokens[0])["items"][0]["title"], "updated")
                immediate = 0
                for _ in range(5):
                    # Each race models the first crash after a fresh start.
                    self.assertEqual(gw.api("POST", "/api/v1/apps/app-0/restart")[0], 200)
                    authed(gw, host_of(0), "GET", "/api/collections/tasks/records", token=tokens[0])
                    old = worker_pid(ports[0])
                    os.kill(old, 9)
                    s, _, b = gw.host(host_of(0), path="/api/collections/tasks/records", headers={"Authorization": tokens[0]})
                    if s == 200:
                        immediate += 1
                    else:
                        self.assertIn(s, (502, 503), (s, b))
                    wait_for(lambda: not Path(f"/proc/{old}").exists(), 5, "old worker reaped")
                    self.assertEqual(authed(gw, host_of(0), "GET", "/api/collections/tasks/records", token=tokens[0])["items"][0]["title"], "updated")
                    self.assertNotEqual(worker_pid(ports[0]), old)
                report["immediate_crash_read_successes_of_5"] = immediate
                # Ten SSE workers hold the cap; the eleventh app gets 503 capacity without queueing.
                # D54: no cap is imposed by default, so configure one explicitly first.
                self.assertEqual(gw.api("PATCH", "/api/v1/host/settings", {"max_active_workers": 10})[0], 200)
                streams = []
                try:
                    for i in range(10):
                        streams.append(open_stream(gw, host_of(i)))
                        self.assertEqual(sse_event(streams[-1][1])[0], "PB_CONNECT")
                    self.assertEqual(len(children(gw.proc.pid)), 10)
                    s, _, b = gw.host(host_of(10), path="/api/health")
                    self.assertEqual((s, code(b)), (503, "capacity"))
                    # The cap is a host setting and takes effect at runtime.
                    self.assertEqual(gw.api("PATCH", "/api/v1/host/settings", {"max_active_workers": 11})[0], 200)
                    self.assertEqual(gw.host(host_of(10), path="/api/health")[0], 200)
                    lat = []

                    def timed(i):
                        t = time.perf_counter()
                        gw.host(host_of(i), path="/api/health")
                        return (time.perf_counter() - t) * 1000
                    with concurrent.futures.ThreadPoolExecutor(max_workers=10) as pool:
                        for _ in range(30):
                            lat.extend(pool.map(timed, range(10)))
                    report["concurrent_gateway_health_ms"] = {"n": len(lat), "median": round(statistics.median(lat), 2),
                                                              "p95": round(sorted(lat)[int(len(lat) * 0.95) - 1], 2)}
                finally:
                    for c, r in streams:
                        r.close()
                        c.close()
                wait_for(lambda: not children(gw.proc.pid), 15, "all idle workers evicted")
                gw.api("PATCH", "/api/v1/host/settings", {"max_active_workers": 10})
                # Mode changes through the API: always-on starts a worker with no request, disabled stops it.
                self.assertEqual(gw.api("PATCH", "/api/v1/apps/app-2/variables", {"variables": {"PLATFORM_MODE": {"value": "always-on"}}})[0], 200)
                wait_for(lambda: worker_pid(ports[2]), 10, "always-on worker started by the reconciler")
                time.sleep(3)
                self.assertTrue(worker_pid(ports[2]), "always-on survives the idle timeout")
                self.assertEqual(gw.api("PATCH", "/api/v1/apps/app-2/variables", {"variables": {"PLATFORM_MODE": {"value": "disabled"}}})[0], 200)
                wait_for(lambda: worker_pid(ports[2]) is None, 10, "disabled worker stopped")
                s, _, b = gw.host(host_of(2), path="/api/health")
                self.assertEqual((s, code(b)), (503, "app_disabled"))
                self.assertIsNone(worker_pid(ports[2]), "a disabled app is never woken")
                gw.api("PATCH", "/api/v1/apps/app-2/variables", {"variables": {"PLATFORM_MODE": {"value": "on-demand"}}})
                self.assertEqual(gw.host(host_of(2), path="/api/health")[0], 200)
                # The singleton lock: a second gateway on the same data refuses to start.
                second = Gateway(data, port=free_port())
                rc, log = second.start(expect_failure=True)
                self.assertNotEqual(rc, 0)
                self.assertIn("another gateway", log)
                # A dead gateway takes its workers with it (parent-death signal).
                self.assertEqual(gw.host(host_of(0), path="/api/health")[0], 200)
                pid0 = worker_pid(ports[0])
                self.assertTrue(pid0)
                gw.kill()
                wait_for(lambda: not Path(f"/proc/{pid0}").exists(), 10, "worker killed with the gateway")
                report["gateway_death_worker_terminated"] = True
                # Restart: always-on is durable (stored in the platform DB, not a config file).
                gw.start()
                self.assertEqual(gw.api("PATCH", "/api/v1/apps/app-0/variables", {"variables": {"PLATFORM_MODE": {"value": "always-on"}}})[0], 200)
                gw.stop()
                gw.start()
                wait_for(lambda: worker_pid(ports[0]), 10, "always-on worker after a gateway restart")
                time.sleep(3)
                self.assertTrue(worker_pid(ports[0]))
                self.assertEqual(authed(gw, host_of(0), "GET", "/api/collections/tasks/records", token=tokens[0])["items"][0]["title"], "updated")
                report["passed"] = True
            finally:
                gw.stop()
                print(json.dumps(report, indent=2), flush=True)
            # A clean stop leaves no workers behind.
            self.assertEqual(pids_by_cmdline([POCKETBASE_ANY]), [])


class GatewayCapacityAndEviction(unittest.TestCase):
    def test_cap_busy_apps_are_never_evicted_and_idle_ones_make_room(self):
        with Workdir() as root:
            gw = Gateway(root / "data")
            gw.start()
            try:
                gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE, "max_active_workers": 1})
                for i in range(2):
                    gw.create_app(f"app-{i}")
                    gw.api("PATCH", f"/api/v1/apps/app-{i}/variables", {"variables": {"PLATFORM_IDLE_TIMEOUT": {"value": "2"}}})
                gw.stop()
                for i in range(2):
                    seed_release(root / "data", f"app-{i}", "1")
                gw.start()
                conn, stream = open_stream(gw, host_of(0))
                try:
                    self.assertEqual(sse_event(stream)[0], "PB_CONNECT")
                    time.sleep(2.5)  # beyond the idle timeout: the open stream protects the worker
                    s, _, b = gw.host(host_of(1), path="/api/health")
                    self.assertEqual((s, code(b)), (503, "capacity"), "a busy app is never evicted for another")
                    self.assertEqual(gw.host(host_of(0), path="/api/health")[0], 200)
                finally:
                    conn.close()
                wait_for(lambda: gw.host(host_of(1), path="/api/health")[0] == 200, 15, "idle worker makes room")
            finally:
                gw.stop()

    def test_open_realtime_streams_do_not_use_up_request_slots(self):
        """D89: an app has 128 request slots (D121); open SSE streams give theirs back."""
        with Workdir() as root:
            gw = Gateway(root / "data")
            gw.start()
            try:
                gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})
                gw.create_app("app-0")
                gw.stop()
                seed_release(root / "data", "app-0", "1")
                gw.start()
                streams = []
                try:
                    for _ in range(127):
                        streams.append(open_stream(gw, host_of(0)))
                        self.assertEqual(sse_event(streams[-1][1])[0], "PB_CONNECT")
                    # With one stream slot left and two requests at once, slots must be free.
                    for _ in range(3):
                        s, _, b = gw.host(host_of(0), path="/api/health")
                        self.assertEqual(s, 200, b)
                finally:
                    for conn, _ in streams:
                        conn.close()
            finally:
                gw.stop()

    def test_open_realtime_streams_are_bounded_per_app(self):
        """D91: an app holds at most 128 open realtime streams; the next is `503 capacity`
        and the rest of the host keeps answering."""
        with Workdir() as root:
            gw = Gateway(root / "data")
            gw.start()
            try:
                gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})
                gw.create_app("app-0")
                gw.stop()
                seed_release(root / "data", "app-0", "1")
                gw.start()
                streams = []
                try:
                    for _ in range(128):
                        streams.append(open_stream(gw, host_of(0)))
                    c = httpc.HTTPConnection("127.0.0.1", gw.port, timeout=15)
                    c.request("GET", "/api/realtime",
                              headers={"Host": host_of(0), "Accept": "text/event-stream"})
                    r = c.getresponse()
                    self.assertEqual(r.status, 503, r.read())
                    c.close()
                    self.assertEqual(gw.api("GET", "/api/v1/info")[0], 200)
                    self.assertEqual(gw.host(host_of(0), path="/api/health")[0], 200)
                finally:
                    for conn, _ in streams:
                        conn.close()
            finally:
                gw.stop()

    def test_bodyless_and_bodied_posts_reach_pocketbase_intact(self):
        """A bodyless POST (the stock dashboard's `auth-refresh`) must reach PocketBase as an
        empty body with `Content-Length: 0`, not re-framed as an empty chunked body that its JSON
        handler refuses with 400. Nonempty and chunked-streamed bodies still pass unchanged."""
        with Workdir() as root:
            gw = Gateway(root / "data")
            gw.start()
            try:
                gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})
                gw.create_app("app-0")
                gw.stop()
                seed_release(root / "data", "app-0", "1")
                gw.start()
                host = host_of(0)
                token = member_token(gw, host)
                # http.client states `Content-Length: 0` for a bodyless POST.
                s, _, b = gw.host(host, "POST", "/api/collections/members/auth-refresh",
                                  headers={"Authorization": token})
                self.assertEqual(s, 200, b)
                self.assertTrue(b["token"])

                def raw(head, tail=b""):
                    sock = socket.create_connection(("127.0.0.1", gw.port), timeout=15)
                    try:
                        sock.sendall(head.encode() + b"\r\n\r\n" + tail)
                        data = b""
                        while b"\r\n\r\n" not in data:
                            data += sock.recv(65536)
                        return int(data.split(b" ", 2)[1]), data
                    finally:
                        sock.close()

                base = (f"POST /api/collections/members/auth-refresh HTTP/1.1\r\nHost: {host}\r\n"
                        f"Authorization: {token}")
                # No framing header at all: also a known-empty body.
                self.assertEqual(raw(base)[0], 200)
                self.assertEqual(raw(base + "\r\nContent-Length: 0")[0], 200)
                # A nonempty JSON body is still delivered whole.
                body = json.dumps({"email": "kept@example.test", "password": PASSWORD,
                                   "passwordConfirm": PASSWORD}).encode()
                s, _, b = gw.host(host, "POST", "/api/collections/members/records", body=body,
                                  headers={"Content-Type": "application/json"})
                self.assertEqual(s, 200, b)
                # A chunked (streamed) body is still streamed, not replaced by an empty one.
                chunked = (f"POST /api/collections/members/records HTTP/1.1\r\nHost: {host}\r\n"
                           "Content-Type: application/json\r\nTransfer-Encoding: chunked")
                payload = json.dumps({"email": "chunked@example.test", "password": PASSWORD,
                                      "passwordConfirm": PASSWORD}).encode()
                status, _ = raw(chunked, f"{len(payload):x}\r\n".encode() + payload + b"\r\n0\r\n\r\n")
                self.assertEqual(status, 200)
                s, _, b = gw.host(host, "POST", "/api/collections/members/auth-with-password",
                                  body={"identity": "chunked@example.test", "password": PASSWORD})
                self.assertEqual(s, 200, b)
            finally:
                gw.stop()

    def test_start_and_stop_are_transient_and_leave_the_mode_alone(self):
        """D53: the start/stop buttons act on the running worker only.

        Start is the ordinary wake with no request behind it, so an on-demand app
        still idles out on its own timeout; Stop stops the worker but changes no
        setting, so the next request wakes the app exactly as before. Neither
        touches the mode.
        """
        with Workdir() as root:
            gw = Gateway(root / "data")
            gw.start()
            try:
                gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})
                gw.create_app("app-0")
                gw.api("PATCH", "/api/v1/apps/app-0/variables",
                        {"variables": {"PLATFORM_IDLE_TIMEOUT": {"value": "2"}}})
                gw.stop()
                seed_release(root / "data", "app-0", "1")
                gw.start()

                def state():
                    s, _, b = gw.api("GET", "/api/v1/apps/app-0")
                    assert s == 200, (s, b)
                    return b["state"]

                def runtime():
                    return state()["runtime"]

                # Nothing has woken the app yet, so a transient start is the only reason
                # a worker can be running.
                self.assertEqual(runtime(), "stopped")
                s, _, b = gw.api("POST", "/api/v1/apps/app-0/start", {})
                self.assertEqual(s, 200, b)
                self.assertEqual(b["runtime"], "running")
                self.assertEqual(b["mode"], "on-demand", "start must not pin the app")
                self.assertEqual(gw.host(host_of(0), path="/api/health")[0], 200)

                # The idle timeout still applies: a transient start leaves no pin behind.
                wait_for(lambda: runtime() == "stopped", 15, "a started on-demand app idles out")
                self.assertEqual(state()["mode"], "on-demand")

                # Starting an app that is already running does not restart it.
                gw.host(host_of(0), path="/api/health")
                self.assertEqual(runtime(), "running")
                s, _, b = gw.api("POST", "/api/v1/apps/app-0/start", {})
                self.assertEqual((s, b["runtime"]), (200, "running"))
                self.assertEqual(gw.host(host_of(0), path="/api/health")[0], 200)

                # Stop stops the worker now and writes nothing.
                s, _, b = gw.api("POST", "/api/v1/apps/app-0/stop", {})
                self.assertEqual((s, b["runtime"]), (200, "stopped"), b)
                self.assertEqual(b["mode"], "on-demand")
                self.assertEqual(runtime(), "stopped")
                # ...and an ordinary request wakes it again exactly as before: the stop
                # was a transient action, not a policy change.
                self.assertEqual(gw.host(host_of(0), path="/api/health")[0], 200)
                self.assertEqual(runtime(), "running")
                self.assertEqual(state()["mode"], "on-demand")

                # Stop leaves the app's own idle rule intact: it idles out again on its own.
                wait_for(lambda: runtime() == "stopped", 15, "a woken on-demand app idles out")
                self.assertEqual(state()["mode"], "on-demand")
            finally:
                gw.stop()

    def test_disabled_refuses_start_and_always_on_honours_stop(self):
        """D53: explicit Stop suspends recovery only until the next wake."""
        with Workdir() as root:
            gw = Gateway(root / "data")
            gw.start()
            try:
                gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})
                gw.create_app("app-0", mode="disabled")
                gw.create_app("app-1", mode="always-on")
                gw.stop()
                for i in range(2):
                    seed_release(root / "data", f"app-{i}", "1")
                gw.start()

                # Disabled is an access decision, not a runtime one: the button cannot
                # override it, and the app stays stopped and 503.
                s, _, b = gw.api("POST", "/api/v1/apps/app-0/start", {})
                self.assertEqual((s, code(b)), (409, "app_not_startable"), b)
                self.assertEqual(b["error"]["state"]["mode"], "disabled")
                self.assertEqual(gw.host(host_of(0), path="/api/health")[0], 503)

                port = gw.app_port("app-1")
                wait_for(lambda: gw.api("GET", "/api/v1/apps/app-1")[2]["state"]["runtime"] == "running",
                         20, "always-on boot without traffic")

                def action(verb, expected):
                    s, _, b = gw.api("POST", "/api/v1/apps/app-1/" + verb, {})
                    self.assertEqual(s, 200, b)
                    self.assertEqual((b["mode"], b["runtime"]), ("always-on", expected))

                action("stop", "stopped")
                action("stop", "stopped")
                time.sleep(1)  # Several reconciliation ticks without app traffic.
                self.assertIsNone(worker_pid(port))
                self.assertEqual(gw.host(host_of(1), path="/api/health")[0], 200)
                pid = worker_pid(port)
                self.assertTrue(pid)
                os.kill(pid, 9)
                wait_for(lambda: worker_pid(port) not in (None, pid)
                         and gw.api("GET", "/api/v1/apps/app-1")[2]["state"]["runtime"] == "running",
                         20, "automatic crash recovery")
                action("stop", "stopped")
                action("start", "running")
                action("stop", "stopped")
                gw.stop()
                gw.start()
                wait_for(lambda: worker_pid(port), 20, "manual stop expires at gateway boot")
            finally:
                gw.stop()


if __name__ == "__main__":
    unittest.main()
