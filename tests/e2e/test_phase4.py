"""Egress, scheduled-job and resource flows with the real gateway, launcher, broker and pinned PocketBase, under the
ordinary Docker restrictions and `--network none`: egress off/on (D35) against local mocks only
(a loopback DNS server on the configured resolver address and an HTTP mock on its port 53;
"public" destinations are unreachable because the container has no network), scheduled-job
discovery with the default-off kept-awake policy and the retained gated wake (D36), and the
memory limit's reactive and kernel-backstop terminations (D37). All data is synthetic."""
import datetime as dt
import errno
import fcntl
import http.client as httpc
import json
import os
import select
import socket
import struct
import subprocess
import threading
import time
import unittest

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from harness import *

BASE = "apps.example.test"
RESOLVER = "127.0.0.53"  # tests/e2e/resolv.conf
NATIVE = BIN / "native-check"

# Synthetic names served by the mock resolver.
A_RECORDS = {
    "dns-host.synthetic.test": RESOLVER,
    "public.synthetic.test": "44.0.0.1",
    "lan.synthetic.test": "10.0.0.5",
    "loop.synthetic.test": "127.0.0.1",
    "meta.synthetic.test": "169.254.169.254",
}
AAAA_RECORDS = {"v6.synthetic.test": "fd00::1"}


def host_of(app):
    return f"{app}.{BASE}"


def due_after(seconds):
    """Earliest whole-minute boundary at least `seconds` from now (UTC).

    The excess over `seconds` is uniform in [0, 60): the wall-clock lottery
    every minute-aligned schedule pays. Callers pass the setup they still
    have to finish before the wake/job plus margin, which makes the chosen
    boundary the earliest one that setup can safely make — instead of a
    fixed extra minute regardless of how little setup remains.
    """
    now = dt.datetime.now(dt.timezone.utc)
    base = now + dt.timedelta(seconds=seconds)
    due = base.replace(second=0, microsecond=0)
    if due < base:
        due += dt.timedelta(minutes=1)
    return due


def assert_stays_up(case, port, pid, seconds=2):
    """Poll that the same worker stays up for `seconds` — past the 1 s idle
    timeout these tests configure — replacing a fixed sleep then one check."""
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        case.assertEqual(worker_pid(port), pid, "worker must stay up")
        time.sleep(0.05)


def logs(gw, app, **params):
    q = "&".join(f"{k}={v}" for k, v in params.items())
    s, _, b = gw.api("GET", f"/api/v1/apps/{app}/logs" + (f"?{q}" if q else ""))
    assert s == 200, (s, b)
    return b["entries"]


def events(gw, app):
    return [e["fields"]["event"] for e in logs(gw, app, source="lifecycle", limit=1000)
            if e.get("fields") and "event" in e["fields"]]


def lifecycle(gw, app, event):
    return [e for e in logs(gw, app, source="lifecycle", limit=1000) if (e.get("fields") or {}).get("event") == event]


def app_state(gw, app):
    s, _, b = gw.api("GET", f"/api/v1/apps/{app}")
    assert s == 200, (s, b)
    return b


def set_ok(gw, app, **settings):
    s, _, b = gw.set_vars(app, {k: {"value": v} for k, v in settings.items()})
    assert s == 200, (s, b)
    return b


def set_ok_when_free(gw, app, **settings):
    """set_ok, retrying the documented 409 while a kept-awake start owns the
    app (D36: the reconciler holds the operation lock during the start)."""
    def attempt():
        s, _, b = gw.set_vars(app, {k: {"value": v} for k, v in settings.items()})
        if s == 200:
            return b
        assert s == 409 and b["error"]["code"] == "operation_in_progress", (s, b)
        return None
    return wait_for(attempt, 20, f"{app} free for a variable update")


def deploy(gw, app, version="1", **variables):
    """Create, upload and activate through the real API (activation discovers jobs)."""
    gw.create_app(app)
    if variables:
        set_ok(gw, app, **variables)
    release = zip_release("phase4", {"pb_migrations/.keep": None,
                                     "manifest.json": json.dumps({"version": version, "pocketbase": LATEST})})
    s, _, b = gw.upload(app, release)
    assert s == 201, (s, b)
    s, _, b = gw.activate(app, version)
    assert s == 200, (s, b)


# A queue-and-tick app as real ones are written: durable work in pb_data, a minute job that exists
# only while there is work, re-registered at boot, plus one startup job read from durable settings.
QUEUE_HOOKS = """
onBootstrap((e) => {
    e.next();
    const q = require(`${__hooks}/q.js`);
    q.syncBoot();
    if (q.pending()) q.arm();
});
routerAdd("GET", "/api/t/add", (e) => {
    const q = require(`${__hooks}/q.js`);
    $os.writeFile(q.flag(), "work", 0o600);
    q.arm();
    return e.json(200, {});
});
routerAdd("GET", "/api/t/set", (e) => {
    $os.writeFile($app.dataDir() + "/boot.cron", e.request.url.query().get("x"), 0o600);
    require(`${__hooks}/q.js`).syncBoot();
    return e.json(200, {});
});
routerAdd("GET", "/api/t/tz", (e) => {
    const at = (utc, zone) => new DateTime(utc).time().in(new Timezone(zone)).format("15:04");
    const jan = "2026-01-15 00:00:00.000Z", jul = "2026-07-15 00:00:00.000Z";
    return e.json(200, [String(new Timezone("Australia/Perth")), at(jan, "Australia/Perth"),
                        at(jan, "Australia/Sydney"), at(jul, "Australia/Sydney")]);
});
"""
QUEUE_LIB = """
const flag = () => $app.dataDir() + "/queue.flag";
function pending() { try { $os.stat(flag()); return true; } catch (_) { return false; } }
function arm() { cronAdd("queue", "* * * * *", () => require(`${__hooks}/q.js`).drain()); }
function drain() {
    console.log("QUEUE start");
    sleep(5000);
    $os.remove(flag());
    cronRemove("queue");
    console.log("QUEUE done");
}
function syncBoot() {
    let x;
    try { x = toString($os.readFile($app.dataDir() + "/boot.cron")); } catch (_) { x = $os.getenv("BOOT_CRON"); }
    if (x && x !== "none") cronAdd("boot", x, () => console.log("BOOT ran"));
    else cronRemove("boot");
}
module.exports = { flag, pending, arm, drain, syncBoot };
"""


def deploy_queue(gw, app, **variables):
    gw.create_app(app)
    set_ok(gw, app, **variables)
    release = zip_release("basic", {"manifest.json": json.dumps({"version": "1", "pocketbase": LATEST}),
                                    "pb_hooks/queue.pb.js": QUEUE_HOOKS, "pb_hooks/q.js": QUEUE_LIB})
    s, _, b = gw.upload(app, release)
    assert s == 201, (s, b)
    s, _, b = gw.activate(app, "1")
    assert s == 200, (s, b)


# The stock JSVM API as documented: one zone for the cron ticker, and for local display.
ZONED_HOOKS = """
const zone = new Timezone("ZONE");
$app.cron().setTimezone(zone);
cronAdd("local", $os.getenv("JOB_SCHEDULE"), () => console.log("LOCAL ran"));
routerAdd("GET", "/api/t/clock", (e) => {
    const zone = new Timezone("ZONE");
    const at = (utc) => new DateTime(utc).time().in(zone).format("15:04 -0700");
    return e.json(200, [at("2026-10-03 15:59:00.000Z"), at("2026-10-03 16:00:00.000Z"),
                        at("2027-04-03 15:59:00.000Z"), at("2027-04-03 16:00:00.000Z"),
                        new DateTime().time().in(zone).format("15:04")]);
});
routerAdd("GET", "/api/t/drop", (e) => { cronRemove("local"); return e.json(200, {}); });
routerAdd("GET", "/api/t/zoneinfo", (e) => {
    const can = (f) => { try { f(); return true; } catch (_) { return false; } };
    const file = "/usr/share/zoneinfo/Australia/Perth";
    return e.json(200, [can(() => $os.readFile(file)), can(() => $os.writeFile(file, "x", 0o600)),
                        can(() => $os.readFile("/usr/share/common-licenses/GPL-3"))]);
});
"""


def app_identity(gw, app):
    """The app's D49 identity from the platform DB (the `uid` column)."""
    import sqlite3
    path = gw.data / "platform.db"
    c = sqlite3.connect(f"file:{path}?mode=ro", uri=True)
    try:
        row = c.execute("SELECT uid FROM apps WHERE id = ?", (app,)).fetchone()
    finally:
        c.close()
    return row[0] if row else None


def gateway_owned_sqlite_files(pb_data, app_id):
    """SQLite files in the app's pb_data that the app identity does not own: what a gateway
    read would leave behind (D74/T79)."""
    out = []
    for p in Path(pb_data).glob("*.db*"):
        if not p.is_file():
            continue
        st = p.stat()
        if st.st_uid != app_id or st.st_gid != app_id:
            out.append((p.name, st.st_uid, st.st_gid))
    return out


def new_gateway(root, env=None):
    gw = Gateway(root / "data", env=env)
    gw.start()
    s, _, b = gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})
    assert s == 200, b
    return gw


def deploy_plain(gw, app, **variables):
    """Upload/activate the jobless `basic` fixture (no cronAdd anywhere)."""
    gw.create_app(app)
    if variables:
        set_ok(gw, app, **variables)
    release = zip_release("basic", {"manifest.json": json.dumps({"version": "1", "pocketbase": LATEST})})
    s, _, b = gw.upload(app, release)
    assert s == 201, (s, b)
    s, _, b = gw.activate(app, "1")
    assert s == 200, (s, b)


# ---------------------------------------------------------------- local mocks


def dns_answer(query):
    """A minimal authoritative answer for the synthetic names (A/AAAA, else empty NOERROR)."""
    qid, _flags, qd = struct.unpack(">HHH", query[:6])
    i, labels = 12, []
    while query[i]:
        labels.append(query[i + 1:i + 1 + query[i]].decode())
        i += 1 + query[i]
    qtype, _qclass = struct.unpack(">HH", query[i + 1:i + 5])
    question = query[12:i + 5]
    name = ".".join(labels).lower()
    answers = []
    if qtype == 1 and name in A_RECORDS:
        answers.append((1, socket.inet_pton(socket.AF_INET, A_RECORDS[name])))
    if qtype == 28 and name in AAAA_RECORDS:
        answers.append((28, socket.inet_pton(socket.AF_INET6, AAAA_RECORDS[name])))
    known = name in A_RECORDS or name in AAAA_RECORDS
    out = struct.pack(">HHHHHH", qid, 0x8180 if known else 0x8183, 1, len(answers), 0, 0) + question
    for t, rdata in answers:
        out += struct.pack(">HHHIH", 0xC00C, t, 1, 5, len(rdata)) + rdata
    return out


class Mocks:
    """UDP DNS and an HTTP server, both on RESOLVER port 53 (the only non-public destination
    the broker allows; this is how the tests prove bytes flow through an injected socket)."""

    def __init__(self, mgmt_port):
        self.dns = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.dns.bind((RESOLVER, 53))
        self.queries = []
        mgmt = mgmt_port

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                if self.path == "/redirect-mgmt":
                    self.send_response(302)
                    self.send_header("Location", f"http://127.0.0.1:{mgmt}/api/v1/info")
                    self.end_headers()
                    return
                if self.path == "/redirect-public":
                    self.send_response(302)
                    self.send_header("Location", "http://public.synthetic.test/")
                    self.end_headers()
                    return
                body = b"hello-from-mock"
                self.send_response(200)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *a):
                pass

        self.http = ThreadingHTTPServer((RESOLVER, 53), Handler)
        self.stop = threading.Event()
        self._dns_thread = threading.Thread(target=self._dns_loop, daemon=True)
        self._dns_thread.start()
        threading.Thread(target=self.http.serve_forever, daemon=True).start()

    def _dns_loop(self):
        self.dns.settimeout(0.2)
        while not self.stop.is_set():
            try:
                q, addr = self.dns.recvfrom(2048)
            except socket.timeout:
                continue
            try:
                self.queries.append(q)
                self.dns.sendto(dns_answer(q), addr)
            except Exception:
                pass

    def close(self):
        # Join the DNS thread before closing its socket: a recvfrom still inside the
        # kernel keeps the socket (and its bind on port 53) alive until it returns, so
        # a later Mocks in the same process would fail to bind. Only one test used to
        # create Mocks per run; D66's test made that sequence real.
        self.stop.set()
        self._dns_thread.join(timeout=5)
        self.http.shutdown()
        self.http.server_close()
        self.dns.close()


# ---------------------------------------------------------------- a deny-all broker (launcher test)

NOTIF_RECV, NOTIF_SEND = 0xC0502100, 0xC0182101


def deny_all_broker(listener, done):
    """The gateway's role, reduced to 'refuse every connect' (D35), via the same ioctls."""
    p = select.poll()
    p.register(listener, select.POLLIN)
    while not done.is_set():
        for _, ev in p.poll(200):
            if ev & select.POLLIN:
                buf = bytearray(80)
                try:
                    fcntl.ioctl(listener, NOTIF_RECV, buf, True)
                except OSError:
                    continue
                nid = struct.unpack_from("Q", buf, 0)[0]
                try:
                    fcntl.ioctl(listener, NOTIF_SEND, struct.pack("QqiI", nid, 0, -errno.EACCES, 0))
                except OSError:
                    pass
            elif ev & (select.POLLHUP | select.POLLERR):
                return


class Egress(unittest.TestCase):
    def test_off_is_fail_closed_and_on_reaches_only_public_and_dns(self):
        with Workdir() as root:
            gw = new_gateway(root)
            mocks = Mocks(gw.port)
            try:
                deploy(gw, "out-on")
                deploy(gw, "out-off", PLATFORM_EGRESS="off")
                deploy(gw, "peer")
                peer_port = gw.app_port("peer")
                self.assertEqual(gw.host(host_of("peer"), path="/api/health")[0], 200)
                b = set_ok(gw, "out-on", PLATFORM_EGRESS="on")
                self.assertIn(b["restart"]["outcome"], ("not_needed", "restarted", "dormant"), b)

                def fetch(app, url):
                    s, _, b = gw.host(host_of(app), path="/api/test/fetch?url=" + url, timeout=30)
                    self.assertEqual(s, 200, b)
                    return b

                # Explicitly off: every outbound connection fails closed, DNS included.
                for url in (f"http://{RESOLVER}:53/hello", "http://44.0.0.1/", f"http://127.0.0.1:{gw.port}/"):
                    self.assertIn("permission denied", fetch("out-off", url).get("error", ""), url)
                self.assertIn("operation not permitted", fetch("out-off", "http://dns-host.synthetic.test:53/hello").get("error", ""))
                ca = gw.host(host_of("out-off"), path="/api/test/ca")[2]
                if LANDLOCK == "on":
                    self.assertIn("permission denied", ca.get("error", ""))
                else:
                    self.assertGreater(ca.get("bytes", 0), 100_000)  # public image file

                # On: DNS through the configured resolver, then a real HTTP exchange over a
                # connection the gateway made and injected.
                b = fetch("out-on", "http://dns-host.synthetic.test:53/hello")
                self.assertEqual((b.get("status"), b.get("body")), (200, "hello-from-mock"), b)
                self.assertTrue(mocks.queries, "the worker's resolver used the mock DNS server")
                b = fetch("out-on", f"http://{RESOLVER}:53/hello")
                self.assertEqual(b.get("status"), 200, b)
                self.assertGreater(gw.host(host_of("out-on"), path="/api/test/ca")[2].get("bytes", 0), 100_000)
                # Public destinations are allowed by policy; there is no network, so the kernel
                # answers "unreachable" (not "permission denied"): nothing left the container.
                for url in ("http://44.0.0.1/", "http://public.synthetic.test/", "http://[2606:4700::1111]/",
                            "http://[::ffff:44.0.0.1]/", f"http://dns-host.synthetic.test:53/redirect-public"):
                    err = fetch("out-on", url).get("error", "")
                    self.assertIn("network is unreachable", err, url)
                # Refused: loopback (management API, a sibling worker, the resolver on another
                # port), LAN, CGNAT/metadata, link-local, ULA, IPv6 loopback, and redirects there.
                refused = [
                    f"http://127.0.0.1:{gw.port}/api/v1/info",
                    f"http://loop.synthetic.test:{gw.port}/api/v1/info",
                    f"http://127.0.0.1:{peer_port}/api/health",
                    f"http://{RESOLVER}:80/",
                    "http://[::1]:80/", f"http://[::ffff:127.0.0.1]:{gw.port}/",
                    "http://10.0.0.5/", "http://lan.synthetic.test/", "http://192.168.1.1/", "http://172.16.0.1/",
                    "http://100.100.100.200/", "http://169.254.169.254/latest/meta-data/",
                    "http://meta.synthetic.test/", "http://[fd00:ec2::254]/", "http://[fe80::1]/",
                    "http://v6.synthetic.test/", "http://0.0.0.0/", "http://224.0.0.1/",
                    "http://dns-host.synthetic.test:53/redirect-mgmt",
                ]
                for url in refused:
                    self.assertIn("permission denied", fetch("out-on", url).get("error", ""), url)
                blocked = lifecycle(gw, "out-on", "app.egress_blocked")
                self.assertTrue(blocked, "refusals are logged")
                self.assertLessEqual(len(blocked), 2, "at most one entry a minute (with a count)")
                # Turning it off restarts the worker without egress.
                b = set_ok(gw, "out-on", PLATFORM_EGRESS="off")
                self.assertEqual(b["restart"]["outcome"], "restarted", b)
                self.assertIn("permission denied", fetch("out-on", f"http://{RESOLVER}:53/hello").get("error", ""))
                # Management stayed separate throughout: the app host serves only the app.
                s, _, b = gw.host(host_of("out-on"), path="/api/v1/info")
                self.assertNotIn("api", b if isinstance(b, dict) else {}, b)
            finally:
                mocks.close()
                gw.stop()

    def test_a_new_app_has_public_egress_and_nothing_more_by_default(self):
        """D109/D35: nobody chose anything, so this is what every new app gets."""
        with Workdir() as root:
            gw = new_gateway(root)
            mocks = Mocks(gw.port)
            try:
                deploy(gw, "plain")

                def fetch(app, url):
                    s, _, b = gw.host(host_of(app), path="/api/test/fetch?url=" + url, timeout=30)
                    self.assertEqual(s, 200, b)
                    return b

                def stored(app):
                    s, _, b = gw.api("GET", f"/api/v1/apps/{app}/variables")
                    self.assertEqual(s, 200, b)
                    values = {v["name"]: v["value"] for v in b["variables"]}
                    return values.get("PLATFORM_EGRESS"), values.get("PLATFORM_LAN_EGRESS")

                self.assertEqual(stored("plain"), ("on", "off"))
                b = fetch("plain", "http://dns-host.synthetic.test:53/hello")
                self.assertEqual((b.get("status"), b.get("body")), (200, "hello-from-mock"), b)
                self.assertIn("network is unreachable", fetch("plain", "http://44.0.0.1/").get("error", ""))
                for url in (f"http://127.0.0.1:{gw.port}/api/v1/info", "http://10.0.0.5/", "http://192.168.1.1/",
                            "http://169.254.169.254/latest/meta-data/", "http://[fd00::1]/"):
                    self.assertIn("permission denied", fetch("plain", url).get("error", ""), url)
                # A host that turns the default off changes later apps, never this one.
                s, _, b = gw.api("PATCH", "/api/v1/host/settings", {"application_defaults": {"egress": False}})
                self.assertEqual(s, 200, b)
                deploy(gw, "later")
                self.assertEqual((stored("later"), stored("plain")), (("off", "off"), ("on", "off")))
                self.assertIn("permission denied", fetch("later", "http://44.0.0.1/").get("error", ""))
                self.assertIn("network is unreachable", fetch("plain", "http://44.0.0.1/").get("error", ""))
            finally:
                mocks.close()
                gw.stop()

    def test_lan_egress_is_subordinate_and_keeps_protected_destinations_closed(self):
        """D66: the optional LAN extension, per app and only on top of egress.

        The container runs with `--network none`, so a permitted private
        destination is one the broker admits and the kernel then answers
        "network is unreachable"; a refused one never leaves the broker
        ("permission denied"). That is the same distinction the public cases
        above already use, and it is what these assertions pin.
        """
        PRIVATE = ["http://10.0.0.5/", "http://lan.synthetic.test/",
                   "http://192.168.1.1/", "http://172.16.0.1/",
                   "http://[fd00::1]/", "http://v6.synthetic.test/",
                   "http://[::ffff:10.0.0.5]/"]
        with Workdir() as root:
            gw = new_gateway(root)
            mocks = Mocks(gw.port)
            try:
                # D109 makes public egress on for new apps; start explicitly off to prove D66
                # remains subordinate until public egress is enabled below.
                deploy(gw, "lan-on", PLATFORM_EGRESS="off")
                deploy(gw, "lan-off")
                deploy(gw, "peer")
                peer_port = gw.app_port("peer")
                self.assertEqual(gw.host(host_of("peer"), path="/api/health")[0], 200)
                protected = [
                    f"http://127.0.0.1:{gw.port}/api/v1/info",
                    f"http://loop.synthetic.test:{gw.port}/api/v1/info",
                    f"http://127.0.0.1:{peer_port}/api/health",
                    "http://[::1]:80/", f"http://[::ffff:127.0.0.1]:{gw.port}/",
                    "http://169.254.169.254/latest/meta-data/", "http://meta.synthetic.test/",
                    "http://[fd00:ec2::254]/", "http://[fe80::1]/",
                    "http://100.100.100.200/", "http://192.0.2.1/",
                    "http://0.0.0.0/", "http://224.0.0.1/",
                ]

                def fetch(app, url):
                    s, _, b = gw.host(host_of(app), path="/api/test/fetch?url=" + url, timeout=30)
                    self.assertEqual(s, 200, b)
                    return b

                def refused(app, url):
                    self.assertIn("permission denied", fetch(app, url).get("error", ""), url)

                def permitted(app, url):
                    self.assertIn("network is unreachable", fetch(app, url).get("error", ""), url)

                named = [u for u in PRIVATE + protected if "synthetic.test" in u]
                numeric = [u for u in PRIVATE + protected if u not in named]

                # LAN on with ordinary egress still off: the grant stores but
                # allows nothing at all. The launcher's own filter refuses a numeric
                # destination, and a name cannot even open its DNS socket.
                b = set_ok(gw, "lan-on", PLATFORM_LAN_EGRESS="on")
                self.assertIn(b["restart"]["outcome"], ("restarted", "dormant"), b)
                for url in numeric:
                    refused("lan-on", url)
                for url in named:
                    self.assertIn("operation not permitted", fetch("lan-on", url).get("error", ""), url)

                # Both on: private destinations are permitted (and only private ones).
                set_ok(gw, "lan-on", PLATFORM_EGRESS="on")
                for url in PRIVATE:
                    permitted("lan-on", url)
                # The resolver exception is unchanged and not broadened.
                self.assertEqual(fetch("lan-on", "http://dns-host.synthetic.test:53/hello").get("status"), 200)
                self.assertEqual(fetch("lan-on", f"http://{RESOLVER}:53/hello").get("status"), 200)
                refused("lan-on", f"http://{RESOLVER}:80/")
                # Managed API, worker ports, metadata (incl. the unique-local endpoint),
                # link-local, CGNAT and reserved destinations stay closed.
                for url in protected:
                    refused("lan-on", url)

                # A second app with ordinary egress but no LAN grant is unchanged.
                set_ok(gw, "lan-off", PLATFORM_EGRESS="on")
                for url in PRIVATE:
                    refused("lan-off", url)
                permitted("lan-off", "http://44.0.0.1/")

                # Revoking LAN access restarts the worker once and refuses private
                # destinations again for every later connection.
                b = set_ok(gw, "lan-on", PLATFORM_LAN_EGRESS="off")
                self.assertEqual(b["restart"]["outcome"], "restarted", b)
                for url in PRIVATE:
                    refused("lan-on", url)
                permitted("lan-on", "http://44.0.0.1/")

                # Disabling ordinary egress overrides a stored LAN grant (off/on row).
                b = set_ok(gw, "lan-on", PLATFORM_LAN_EGRESS="on", PLATFORM_EGRESS="off")
                self.assertEqual(b["restart"]["outcome"], "restarted", b)
                stored = {v["name"]: v["value"]
                          for v in gw.api("GET", "/api/v1/apps/lan-on/variables")[2]["variables"]}
                self.assertEqual((stored["PLATFORM_EGRESS"], stored["PLATFORM_LAN_EGRESS"]), ("off", "on"))
                for url in numeric:
                    refused("lan-on", url)
                for url in named:
                    self.assertIn("operation not permitted", fetch("lan-on", url).get("error", ""), url)

                # Both values are platform variables: they survive a platform restart,
                # and the grant is still in force once egress is on again. No DNS
                # workaround is involved anywhere in this test.
                gw.stop()
                gw = Gateway(gw.data, port=gw.port, mgmt_port=gw.mgmt_port).start()
                stored = {v["name"]: v["value"]
                          for v in gw.api("GET", "/api/v1/apps/lan-on/variables")[2]["variables"]}
                self.assertEqual((stored["PLATFORM_EGRESS"], stored["PLATFORM_LAN_EGRESS"]), ("off", "on"))
                for url in numeric:
                    refused("lan-on", url)
                for url in named:
                    self.assertIn("operation not permitted", fetch("lan-on", url).get("error", ""), url)
                set_ok(gw, "lan-on", PLATFORM_EGRESS="on")
                for url in PRIVATE:
                    permitted("lan-on", url)
            finally:
                mocks.close()
                gw.stop()

    def test_launcher_egress_policy_and_fail_closed_setup(self):
        with Workdir() as root:
            app = root / "native"
            shutil.copytree(FIXTURES / "basic", app / "release")
            for d in ("pb_data", "tmp"):
                (app / d).mkdir()
            (app / "pb_data" / "marker").write_text("own")
            uid, sibling_uid = APP_ID_MIN + 2001, APP_ID_MIN + 2002
            app_layout(app, uid)
            sibling = root / "sibling" / "pb_data"
            sibling.mkdir(parents=True)
            (root / "sibling" / "tmp").mkdir()
            (sibling / "marker").write_text("sibling")
            app_layout(root / "sibling", sibling_uid)
            (root / "platform.db").write_text("synthetic")
            os.chmod(root / "platform.db", 0o600)
            with socket.socket() as listener:
                listener.bind(("127.0.0.1", 0))
                listener.listen()
                port = listener.getsockname()[1]
                (app / "tmp" / "native-config").write_text(
                    f"{os.getpid()} {port} {sibling / 'marker'} {root / 'platform.db'} "
                    f"{app / 'release' / 'pb_public' / 'index.html'} egress 0 {sibling_uid} {LANDLOCK}")
                cmd = [str(LAUNCHER), "serve", str(NATIVE), str(app / "release"), str(app / "pb_data"),
                       str(app / "tmp"), str(free_port()), str(app / "release" / "pb_hooks"), "on", str(64 << 20), LANDLOCK, ""]
                # Without the broker socket (egress on or off): refused before anything runs.
                for egress in ("on", "off"):
                    c = list(cmd)
                    c[8] = egress
                    r = subprocess.run(c, capture_output=True, text=True, timeout=15, stdin=subprocess.DEVNULL,
                                       preexec_fn=as_app(uid))
                    self.assertEqual(r.returncode, 125, r)
                    self.assertIn("socket broker missing", r.stderr)
                    self.assertNotIn("native_failures", r.stdout)
                # Bad egress or memory arguments are refused too.
                for i, bad in ((8, "maybe"), (9, "1048576"), (9, "12x")):
                    c = list(cmd)
                    c[i] = bad
                    r = subprocess.run(c, capture_output=True, text=True, timeout=15, stdin=subprocess.DEVNULL,
                                       preexec_fn=as_app(uid))
                    self.assertEqual(r.returncode, 125, (bad, r))
                # With a broker that refuses everything, the sandbox's egress rules hold.
                ours, theirs = socket.socketpair()
                done = threading.Event()
                drop = as_app(uid)

                def pre():
                    drop()
                    os.dup2(theirs.fileno(), 3)
                # The gateway's fd 3 handoff (Python's own descriptors are close-on-exec).
                proc = subprocess.Popen(cmd, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                        text=True, close_fds=False, preexec_fn=pre)
                theirs.close()
                _, fds, _, _ = socket.recv_fds(ours, 1, 1)
                self.assertEqual(len(fds), 1, "the launcher handed over its seccomp listener")
                t = threading.Thread(target=deny_all_broker, args=(fds[0], done), daemon=True)
                t.start()
                out, err = proc.communicate(timeout=20)
                done.set()
                os.close(fds[0])
                ours.close()
                for check in ("egress_udp_socket", "egress_sendto_address", "egress_sendmsg", "egress_sendmmsg",
                              "egress_udp_connect_brokered", "foreign_connect", "foreign_bind", "unix_socket",
                              "raw_socket", "memory_backstop", "memory_target", "udp_bind", "identity",
                              "no_capabilities", "foreign_environ", "setuid_sibling",
                              "egress_resolv_conf_readable", "sibling_read", "platform_db_read"):
                    self.assertIn(f"{check}=passed", out, (check, out, err))
                self.assertIn("native_failures=0", out, (out, err))
                self.assertEqual(proc.returncode, 0, (out, err))
                note(self, f"landlock_abi={LANDLOCK_ABI} landlock_layer={LANDLOCK}")


class ScheduledJobs(unittest.TestCase):
    def test_default_off_known_schedule_stays_awake_and_runs_unscheduled_sleeps(self):
        # D36 with the internal wake gate off (the default): a known scheduled
        # on-demand app is kept awake so PocketBase runs its job; its stored
        # mode stays on-demand and no wake is planned. No wake timing, no
        # late-wake monitor; an unscheduled app sleeps normally.
        with Workdir() as root:
            gw = new_gateway(root)
            try:
                t0 = time.monotonic()
                # 10 s floor: measured setup below is up to 4.7 s across
                # every retained run folder (other shards booting alongside),
                # so this is >2x that, and an overrun is benign here (kept
                # awake either way; the job-start wait tolerates a negative
                # remaining time). The floor was 35 s, which spent up to 25 s
                # waiting for a minute this setup did not need.
                due = due_after(10)
                expr = f"{due.minute} {due.hour} * * *"
                deploy(gw, "jobs", JOB_SCHEDULE=expr, JOB_MS="5000", PLATFORM_IDLE_TIMEOUT="1")
                res = app_state(gw, "jobs")
                self.assertEqual(res["state"]["mode"], "on-demand", res)
                self.assertEqual(res["resources"]["scheduled_jobs"]["status"], "scheduled", res)
                self.assertEqual(res["resources"]["scheduled_jobs"]["jobs"], [{"id": "tick", "expression": expr}], res)
                self.assertIn("sleep is off in host settings", res["resources"]["scheduled_jobs"]["reason"] or "", res)
                self.assertIsNone(res["resources"]["next_wake_at"], res)
                port = gw.app_port("jobs")
                pid = wait_for(lambda: worker_pid(port), 15, "kept awake after activation")
                # Past the 1 s idle timeout, well before the due minute.
                assert_stays_up(self, port, pid)
                self.assertEqual(app_state(gw, "jobs")["state"]["runtime"], "running")

                # Unscheduled: sleeps normally (woken by a request, idle-stopped after 1 s).
                deploy_plain(gw, "plain", PLATFORM_IDLE_TIMEOUT="1")
                plain_port = gw.app_port("plain")
                wait_for(lambda: worker_pid(plain_port) is None, 15, "plain dormant after activation")
                self.assertEqual(app_state(gw, "plain")["resources"]["scheduled_jobs"]["status"], "none")
                self.assertEqual(gw.host(host_of("plain"), path="/api/health")[0], 200)
                self.assertTrue(worker_pid(plain_port), "plain woke for the request")
                wait_for(lambda: worker_pid(plain_port) is None, 15, "plain idle-stopped")

                # Durable: a restarted gateway knows the schedule and keeps the
                # app awake again without any request waking it.
                gw.stop()
                gw.start()
                res = app_state(gw, "jobs")
                self.assertEqual((res["state"]["mode"], res["resources"]["scheduled_jobs"]["status"]),
                                 ("on-demand", "scheduled"), res)
                self.assertIsNone(res["resources"]["next_wake_at"], res)
                pid = wait_for(lambda: worker_pid(port), 15, "kept awake after gateway restart")

                # PocketBase itself runs the job at the due minute.
                note(self, f"setup_seconds={time.monotonic() - t0:.1f}")
                remaining = (due - dt.datetime.now(dt.timezone.utc)).total_seconds()
                start = wait_for(lambda: [e for e in logs(gw, "jobs", source="app") if "JOB start" in e["message"]],
                                 max(40, remaining + 30), "the job start")
                ran = dt.datetime.fromisoformat(start[0]["message"].split()[-1].replace("Z", "+00:00"))
                note(self, f"job_start_offset_seconds={(ran - due).total_seconds():.2f}")
                self.assertTrue(0 <= (ran - due).total_seconds() < 3, ran)
                wait_for(lambda: any("JOB end" in e["message"] for e in logs(gw, "jobs", source="app")),
                         45, "the job end")
                # Past the idle timeout again: still kept awake.
                assert_stays_up(self, port, pid)
                starts = [e for e in logs(gw, "jobs", source="app") if "JOB start" in e["message"]]
                self.assertEqual(len(starts), 1, "exactly one run for the due minute")
                self.assertNotIn("app.cron_wake_failed", events(gw, "jobs"))
            finally:
                gw.stop()

    def test_wake_monitor_reports_readiness_lead_and_changes_nothing(self):
        # D40, report-only: with the gate off (the V1 default) a known-scheduled
        # app is kept awake, so the monitor records that the live worker was
        # ready before the due minute (positive lead), logs no late/missed
        # entry, and changes neither the mode nor the discovery. PocketBase
        # still runs exactly one job; nothing is claimed as completed.
        with Workdir() as root:
            gw = new_gateway(root)
            try:
                t0 = time.monotonic()
                # 5 s floor vs 1.0 s worst measured setup across the retained
                # run folders: the worker is ready from activation, so any
                # floor past setup keeps the lead positive and the outcome
                # ready_before_due. The floor was 35 s, pure lottery on top of
                # a sub-second setup.
                due = due_after(5)
                expr = f"{due.minute} {due.hour} * * *"
                deploy(gw, "jobs", JOB_SCHEDULE=expr, JOB_MS="3000", PLATFORM_IDLE_TIMEOUT="1")
                res = app_state(gw, "jobs")
                self.assertEqual((res["state"]["mode"], res["resources"]["scheduled_jobs"]["status"]),
                                 ("on-demand", "scheduled"), res)
                port = gw.app_port("jobs")
                wait_for(lambda: worker_pid(port), 15, "kept awake after activation")

                # PocketBase runs the job at the due minute.
                note(self, f"setup_seconds={time.monotonic() - t0:.1f}")
                remaining = (due - dt.datetime.now(dt.timezone.utc)).total_seconds()
                start = wait_for(lambda: [e for e in logs(gw, "jobs", source="app") if "JOB start" in e["message"]],
                                 max(40, remaining + 30), "the job start")
                ran = dt.datetime.fromisoformat(start[0]["message"].split()[-1].replace("Z", "+00:00"))
                wait_for(lambda: any("JOB end" in e["message"] for e in logs(gw, "jobs", source="app")),
                         45, "the job end")

                # The monitor's record for that due minute: ready before it.
                def record():
                    lw = app_state(gw, "jobs")["resources"]["scheduled_jobs"]["last_wake"]
                    return lw if lw and lw["outcome"] != "pending" else None
                lw = wait_for(record, 30, "the wake record to settle")
                note(self, f"wake_outcome={lw['outcome']} lead_seconds={lw['lead_seconds']}")
                self.assertEqual(lw["outcome"], "ready_before_due", lw)
                # Under the gate-off policy the worker is ready from activation,
                # not 30 s before due, so the lead is positive and bounded by the
                # app's uptime rather than by the (unused) wake lead.
                self.assertGreater(lw["lead_seconds"], 0, lw)
                uptime = app_state(gw, "jobs")["resources"]["uptime_seconds"]
                self.assertLessEqual(lw["lead_seconds"], uptime + 2, (lw, uptime))
                self.assertIsNotNone(lw["ready_at"])
                self.assertIn(lw["execution"], ("unobserved", "observed_running", "observed_marker_cleared"), lw)
                reported_due = dt.datetime.fromisoformat(lw["due_at"].replace("Z", "+00:00"))
                self.assertEqual(reported_due, due, lw)
                reported_ready = dt.datetime.fromisoformat(lw["ready_at"].replace("Z", "+00:00"))
                self.assertEqual(int((reported_due - reported_ready).total_seconds()), lw["lead_seconds"], lw)

                # Report-only: no late/missed entry, mode and status unchanged,
                # the same worker still running, exactly one run.
                self.assertNotIn("app.cron_wake_late", events(gw, "jobs"))
                self.assertNotIn("app.cron_wake_missed", events(gw, "jobs"))
                res = app_state(gw, "jobs")
                self.assertEqual((res["state"]["mode"], res["resources"]["scheduled_jobs"]["status"]),
                                 ("on-demand", "scheduled"), res)
                self.assertTrue(worker_pid(port), "still kept awake")
                starts = [e for e in logs(gw, "jobs", source="app") if "JOB start" in e["message"]]
                self.assertEqual(len(starts), 1, "exactly one run; nothing replayed")
            finally:
                gw.stop()

    def test_sleep_allowed_discovery_wake_completion_restart_and_fallback(self):
        # The opt-in branch, enabled by the host setting scheduled_jobs_may_sleep
        # (D36/D21; a setting, not a startup env var): discovery, the wake 30 s
        # before due, completion hold, restart durability and the
        # runtime-registration fallback.
        with Workdir() as root:
            gw = new_gateway(root)
            try:
                s, _, b = gw.api("PATCH", "/api/v1/host/settings", {"scheduled_jobs_may_sleep": True})
                self.assertEqual(s, 200, b)
                t0 = time.monotonic()
                # Wake is 30 s before due, so a 33 s floor leaves setup a
                # 3 s budget before the wake. Measured setup (note below, and
                # the max across every retained run folder) is 1.5 s under
                # parallel load — the budget is 2x that; an overrun fails the
                # lead/dormant assertions loudly, never silently. The floor
                # was 40 s, which spent up to 10 s waiting for a minute that
                # setup would have been ready for anyway.
                due = due_after(33)
                expr = f"{due.minute} {due.hour} * * *"
                deploy(gw, "jobs", JOB_SCHEDULE=expr, JOB_MS="30000", PLATFORM_IDLE_TIMEOUT="1")
                wake_at = (due - dt.timedelta(seconds=30)).strftime("%Y-%m-%dT%H:%M:%SZ")
                res = app_state(gw, "jobs")["resources"]
                self.assertEqual(res["scheduled_jobs"]["status"], "scheduled", res)
                self.assertEqual(res["scheduled_jobs"]["jobs"], [{"id": "tick", "expression": expr}])
                self.assertEqual(res["next_wake_at"], wake_at)
                port = gw.app_port("jobs")
                wait_for(lambda: worker_pid(port) is None, 15, "dormant after the activation's validation start")

                # Durable: a restarted gateway knows the schedule without starting anything.
                gw.stop()
                gw.start()
                res = app_state(gw, "jobs")["resources"]
                self.assertEqual((res["scheduled_jobs"]["status"], res["next_wake_at"]), ("scheduled", wake_at), res)
                self.assertIsNone(worker_pid(port), "no worker before the wake window")

                # A job registered at runtime: the app is kept awake while it is registered
                # (D140). Registered after the restart above, which it would not survive.
                deploy(gw, "dyn", PLATFORM_IDLE_TIMEOUT="1")
                self.assertEqual(gw.host(host_of("dyn"), path="/api/test/dyn")[0], 200)

                # The wake: 30 s before the due minute, not earlier.
                note(self, f"setup_seconds={time.monotonic() - t0:.1f}")
                pid = wait_for(lambda: worker_pid(port), (due - dt.datetime.now(dt.timezone.utc)).total_seconds() + 5,
                               "the scheduled wake")
                woke = dt.datetime.now(dt.timezone.utc)
                lead = (due - woke).total_seconds()
                note(self, f"wake_lead_seconds={lead:.1f}")
                self.assertTrue(25 <= lead <= 31, lead)
                self.assertIn("app.worker_started", events(gw, "jobs"))

                # PocketBase runs the job at the due minute (10 s long here:
                # still running at due+5, inside the 20 s hold).
                start = wait_for(lambda: [e for e in logs(gw, "jobs", source="app") if "JOB start" in e["message"]],
                                 45, "the job start")
                ran = dt.datetime.fromisoformat(start[0]["message"].split()[-1].replace("Z", "+00:00"))
                note(self, f"job_start_offset_seconds={(ran - due).total_seconds():.2f}")
                self.assertTrue(0 <= (ran - due).total_seconds() < 3, ran)
                time.sleep(max(0.0, (due + dt.timedelta(seconds=5) - dt.datetime.now(dt.timezone.utc)).total_seconds()))
                res = app_state(gw, "jobs")["resources"]
                self.assertEqual(res["scheduled_jobs"]["running"], 1, res)
                self.assertEqual(worker_pid(port), pid, "kept up while the job runs (idle timeout is 1 s)")
                wait_for(lambda: any("JOB end" in e["message"] for e in logs(gw, "jobs", source="app")),
                         45, "the job end")
                self.assertEqual(worker_pid(port), pid, "the same worker finished the job")
                # D36: after the hold window and the job's end the idle timeout
                # applies again (1 s here).
                wait_for(lambda: worker_pid(port) is None, 40, "idle stop after the job")
                starts = [e for e in logs(gw, "jobs", source="app") if "JOB start" in e["message"]]
                self.assertEqual(len(starts), 1, "exactly one run for the due minute")
                self.assertNotIn("app.cron_wake_failed", events(gw, "jobs"))

                # The runtime registration was reported: kept awake.
                res = wait_for(lambda: (lambda r: r if r["scheduled_jobs"]["status"] == "always-on-fallback" else None)(
                    app_state(gw, "dyn")["resources"]), 70, "the fallback")
                self.assertIn("late", res["scheduled_jobs"]["reason"])
                dyn_port = gw.app_port("dyn")
                dyn_pid = worker_pid(dyn_port)
                self.assertTrue(dyn_pid, "kept running despite a 1 s idle timeout")
                assert_stays_up(self, dyn_port, dyn_pid)
            finally:
                gw.stop()

    def test_runtime_jobs_follow_the_current_registrations_and_named_zones_load(self):
        with Workdir() as root:
            gw = new_gateway(root)
            try:
                s, _, b = gw.api("PATCH", "/api/v1/host/settings", {"scheduled_jobs_may_sleep": True})
                self.assertEqual(s, 200, b)

                def view(app):
                    r = app_state(gw, app)["resources"]
                    jobs = r["scheduled_jobs"]
                    return (jobs["status"], [(j["id"], j["expression"]) for j in jobs["jobs"]], r["next_wake_at"])

                def call(app, path):
                    s, _, b = gw.host(host_of(app), path=path)
                    self.assertEqual(s, 200, b)
                    return b

                def dormant(app, seconds=15):
                    wait_for(lambda: worker_pid(gw.app_port(app)) is None, seconds, f"{app} asleep")

                def said(app, text):
                    return sum(text in e["message"] for e in logs(gw, app, source="app", limit=1000))

                def starts(app):
                    return [e["fields"].get("reason") for e in lifecycle(gw, app, "app.worker_started")]

                # A startup job, then removed by the running app: no wake is left behind.
                due = due_after(45)
                expr = f"{due.minute} {due.hour} * * *"
                deploy_queue(gw, "boot", BOOT_CRON=expr, PLATFORM_IDLE_TIMEOUT="2")
                wake_at = (due - dt.timedelta(seconds=30)).strftime("%Y-%m-%dT%H:%M:%SZ")
                self.assertEqual(view("boot"), ("scheduled", [("boot", expr)], wake_at))
                dormant("boot")
                call("boot", "/api/t/set?x=none")
                wait_for(lambda: view("boot") == ("none", [], None), 10, "the removed startup job")
                dormant("boot")
                after_removal = len(starts("boot"))

                # No jobs: asleep; a request wakes it, and named zones load inside the sandbox.
                deploy_queue(gw, "work", PLATFORM_IDLE_TIMEOUT="2")
                dormant("work")
                self.assertEqual(view("work"), ("none", [], None))
                self.assertEqual(call("work", "/api/t/tz"), ["Australia/Perth", "08:00", "11:00", "10:00"])

                # A webhook adds a minute job: held awake, run-marked, drained, removed, asleep.
                call("work", "/api/t/add")
                wait_for(lambda: view("work")[0] == "always-on-fallback", 10, "the runtime job")
                self.assertEqual(view("work")[1:], ([("queue", "* * * * *")], None))
                port = gw.app_port("work")
                pid = worker_pid(port)
                assert_stays_up(self, port, pid, 4)
                wait_for(lambda: said("work", "QUEUE start") == 1, 70, "the first drain")
                wait_for(lambda: app_state(gw, "work")["resources"]["scheduled_jobs"]["running"] == 1, 4,
                         "the runtime job's run marker")
                wait_for(lambda: said("work", "QUEUE done") == 1, 20, "the first drain's end")
                dormant("work", 10)
                self.assertEqual(view("work"), ("none", [], None))

                # A new webhook wakes it again; the platform restarts while the job runs. The work is
                # durable, so the app re-registers at boot, runs it, and then sleeps.
                call("work", "/api/t/add")
                wait_for(lambda: said("work", "QUEUE start") == 2, 70, "the second drain")
                gw.stop()
                gw.start()
                wait_for(lambda: said("work", "QUEUE done") == 2, 150, "the interrupted work")
                self.assertEqual(said("work", "QUEUE start"), 3, "one interrupted run, one complete rerun")
                dormant("work", 30)
                self.assertEqual(view("work"), ("none", [], None))

                # The removed startup job's minute has long passed: nothing woke the app for it.
                self.assertGreater(dt.datetime.now(dt.timezone.utc), due)
                self.assertEqual(len(starts("boot")), after_removal, starts("boot"))
                self.assertEqual(said("boot", "BOOT ran"), 0)

                # A changed schedule holds the app (no stale wake); after a restart the boot
                # registration is the new one, planned as usual.
                later = (dt.datetime.now(dt.timezone.utc) + dt.timedelta(hours=3))
                changed = f"0 {later.hour} * * *"
                call("boot", f"/api/t/set?x={changed.replace(' ', '%20').replace('*', '%2A')}")
                wait_for(lambda: view("boot")[0] == "always-on-fallback", 10, "the changed job")
                self.assertEqual(view("boot")[1:], ([("boot", changed)], None))
                assert_stays_up(self, gw.app_port("boot"), worker_pid(gw.app_port("boot")), 4)
                gw.stop()
                gw.start()
                wait_for(lambda: view("boot")[:2] == ("scheduled", [("boot", changed)]), 20, "rediscovery")
                dormant("boot", 20)
                self.assertIsNotNone(view("boot")[2])
            finally:
                gw.stop()

    def test_a_cron_timezone_is_followed_by_pocketbase_and_never_slept_through(self):
        # The host cannot read PocketBase's cron timezone, so an app that sets one is kept
        # awake while it has jobs; PocketBase then runs them in its own zone, DST included.
        with Workdir() as root:
            gw = new_gateway(root)
            try:
                s, _, b = gw.api("PATCH", "/api/v1/host/settings", {"scheduled_jobs_may_sleep": True})
                self.assertEqual(s, 200, b)

                def jobs(app):
                    r = app_state(gw, app)["resources"]
                    return r["scheduled_jobs"]["status"], r["next_wake_at"]

                def call(app, path):
                    s, _, b = gw.host(host_of(app), path=path)
                    self.assertEqual(s, 200, b)
                    return b

                def dormant(app):
                    wait_for(lambda: worker_pid(gw.app_port(app)) is None, 15, f"{app} asleep")

                def deploy_zoned(app, zone, expr):
                    gw.create_app(app)
                    set_ok(gw, app, JOB_SCHEDULE=expr, PLATFORM_IDLE_TIMEOUT="2")
                    release = zip_release("basic", {
                        "manifest.json": json.dumps({"version": "1", "pocketbase": LATEST}),
                        "pb_hooks/zone.pb.js": ZONED_HOOKS.replace("ZONE", zone)})
                    s, _, b = gw.upload(app, release)
                    assert s == 201, (s, b)
                    s, _, b = gw.activate(app, "1")
                    assert s == 200, (s, b)

                # Perth is UTC+8 all year: due at this local minute, eight hours "ago" in UTC.
                due = due_after(30)
                local = due + dt.timedelta(hours=8)
                deploy_zoned("perth", "Australia/Perth", f"{local.minute} {local.hour} * * *")
                deploy_zoned("sydney", "Australia/Sydney", "0 3 * * *")
                # Without a cron timezone nothing changes: UTC wake planned, app asleep.
                later = due + dt.timedelta(hours=3)
                deploy(gw, "utc", JOB_SCHEDULE=f"0 {later.hour} * * *", PLATFORM_IDLE_TIMEOUT="2")
                dormant("utc")
                wake = later.replace(minute=0) - dt.timedelta(seconds=30)
                self.assertEqual(jobs("utc"), ("scheduled", wake.strftime("%Y-%m-%dT%H:%M:%SZ")))

                for app in ("perth", "sydney"):
                    self.assertEqual(jobs(app), ("always-on-fallback", None), app)
                self.assertEqual(call("perth", "/api/t/clock")[:4],
                                 ["23:59 +0800", "00:00 +0800", "23:59 +0800", "00:00 +0800"])
                self.assertEqual(call("sydney", "/api/t/clock")[:4],
                                 ["01:59 +1000", "03:00 +1100", "02:59 +1100", "02:00 +1000"])
                self.assertEqual(call("perth", "/api/t/zoneinfo"), [True, False, False])

                pid = worker_pid(gw.app_port("perth"))
                wait_for(lambda: any("LOCAL ran" in e["message"] for e in logs(gw, "perth", source="app")),
                         100, "the job at its Perth minute")
                self.assertEqual(worker_pid(gw.app_port("perth")), pid, "awake throughout")

                # A restart keeps it that way, also over a schedule an older gateway stored as
                # plannable; removing the job lets the app sleep again.
                gw.stop()
                import sqlite3
                with sqlite3.connect(gw.data / "platform.db") as c:
                    n = c.execute("UPDATE cron_schedules SET status = 'scheduled', reason = NULL "
                                  "WHERE app_id = 'sydney'").rowcount
                c.close()
                self.assertEqual(n, 1)
                gw.start()
                wait_for(lambda: worker_pid(gw.app_port("sydney")) is not None, 20, "sydney kept awake")
                call("sydney", "/api/t/drop")
                wait_for(lambda: jobs("sydney") == ("none", None), 10, "the removed job")
                dormant("sydney")
                dormant("utc")
            finally:
                gw.stop()

    def test_a_native_log_read_while_dormant_leaves_no_gateway_owned_sqlite_files(self):
        # D74/T79 regression: a host log read of a dormant app used to open the app's SQLite
        # database as the gateway (with DAC_OVERRIDE). Opening a WAL database creates its
        # `-wal`/`-shm` side files, owned by the opener, so the app's next scheduled write
        # failed with SQLITE_CANTOPEN. The read now runs as the app, so nothing the gateway
        # opened ever appears in pb_data, and the next wake runs and persists its marker.
        with Workdir() as root:
            gw = new_gateway(root)
            try:
                s, _, b = gw.api("PATCH", "/api/v1/host/settings", {"scheduled_jobs_may_sleep": True})
                self.assertEqual(s, 200, b)
                t0 = time.monotonic()
                due = due_after(33)
                expr = f"{due.minute} {due.hour} * * *"
                deploy(gw, "jobs", JOB_SCHEDULE=expr, JOB_MS="2000", PLATFORM_IDLE_TIMEOUT="1")
                self.assertEqual(app_state(gw, "jobs")["resources"]["scheduled_jobs"]["status"], "scheduled")
                port = gw.app_port("jobs")
                wait_for(lambda: worker_pid(port) is None, 15, "dormant after the activation's validation start")
                pb_data = root / "data" / "apps" / "jobs" / "pb_data"
                app_id = app_identity(gw, "jobs")
                self.assertIsNotNone(app_id)
                # PocketBase's own log is already there (the validation start logged requests).
                first = gw.api("GET", "/api/v1/apps/jobs/pocketbase-logs?limit=50")
                wait_for(lambda: gw.api("GET", "/api/v1/apps/jobs/pocketbase-logs?limit=50")[0] == 200,
                         10, f"native log readable once dormant (first {first[0]}: {first[2]})")
                s, _, before = gw.api("GET", "/api/v1/apps/jobs/pocketbase-logs?limit=50")
                self.assertEqual(s, 200, before)

                # Read the native log across the dormant interval, as the dashboard does — up to
                # the wake window's own start (30 s before due), so these reads are genuinely
                # made while the app is dormant.
                wake_at = due - dt.timedelta(seconds=30)
                reads, stop = 0, (wake_at - dt.datetime.now(dt.timezone.utc)).total_seconds() - 1
                self.assertGreater(stop, 5, "setup left too little dormant interval")
                deadline = time.monotonic() + stop
                while time.monotonic() < deadline:
                    s, _, b = gw.api("GET", "/api/v1/apps/jobs/pocketbase-logs?limit=200")
                    self.assertEqual(s, 200, b)
                    self.assertIsNone(worker_pid(port), "a log read must never start the app")
                    # Nothing the gateway opened may appear in the app's pb_data.
                    ours = gateway_owned_sqlite_files(pb_data, app_id)
                    self.assertEqual(ours, [], "the gateway left SQLite files in the app's pb_data")
                    reads += 1
                    time.sleep(0.2)
                note(self, f"dormant_native_log_reads={reads}")
                self.assertGreater(reads, 20, "the dormant interval was actually exercised")

                # The next scheduled wake runs and persists its marker.
                note(self, f"setup_seconds={time.monotonic() - t0:.1f}")
                wait_for(lambda: worker_pid(port), (due - dt.datetime.now(dt.timezone.utc)).total_seconds() + 5,
                         "the scheduled wake")
                start = wait_for(lambda: [e for e in logs(gw, "jobs", source="app") if "JOB start" in e["message"]],
                                 45, "the job start")
                ran = dt.datetime.fromisoformat(start[0]["message"].split()[-1].replace("Z", "+00:00"))
                self.assertTrue(0 <= (ran - due).total_seconds() < 5, ran)
                # Persisted: the marker is gone (the job ended) but its record survives in
                # PocketBase's own log, and the app wrote it as its own identity.
                end = wait_for(lambda: [e for e in logs(gw, "jobs", source="app") if "JOB end" in e["message"]],
                               45, "the job end")
                note(self, f"job_end_offset_seconds="
                           f"{(dt.datetime.fromisoformat(end[0]['message'].split()[-1].replace('Z', '+00:00')) - due).total_seconds():.2f}")
                self.assertEqual(gateway_owned_sqlite_files(pb_data, app_id), [])
                # PocketBase's own log now holds the wake's rows, readable while it runs.
                s, _, after = gw.api("GET", "/api/v1/apps/jobs/pocketbase-logs?limit=200")
                self.assertEqual(s, 200, after)
                self.assertTrue(after["entries"], "the native log is readable while the app runs")
                self.assertNotIn("app.cron_wake_failed", events(gw, "jobs"))
                self.assertNotIn("app.start_failed", events(gw, "jobs"))
            finally:
                gw.stop()

    def test_a_schedule_started_worker_closes_when_its_job_ends_not_on_the_idle_timeout(self):
        # D36: the worker the wake window starts is closed when the job it was
        # started for has finished and the due window has ended — the markers
        # are watched, so the default 300 s idle timeout is not what keeps it
        # up (PLATFORM_IDLE_TIMEOUT=300 here, never reached). A job running past
        # due+20 keeps it up on its marker alone.
        with Workdir() as root:
            gw = new_gateway(root)
            try:
                s, _, b = gw.api("PATCH", "/api/v1/host/settings", {"scheduled_jobs_may_sleep": True})
                self.assertEqual(s, 200, b)
                t0 = time.monotonic()
                due = due_after(33)
                expr = f"{due.minute} {due.hour} * * *"
                deploy(gw, "jobs", JOB_SCHEDULE=expr, JOB_MS="30000")
                res = app_state(gw, "jobs")["resources"]
                self.assertEqual(res["scheduled_jobs"]["status"], "scheduled", res)
                port = gw.app_port("jobs")
                wait_for(lambda: worker_pid(port) is None, 15, "dormant after the activation's validation start")

                note(self, f"setup_seconds={time.monotonic() - t0:.1f}")
                pid = wait_for(lambda: worker_pid(port), (due - dt.datetime.now(dt.timezone.utc)).total_seconds() + 5,
                               "the scheduled wake")

                # The 30 s job is still running past the 20 s hold, on its marker.
                start = wait_for(lambda: [e for e in logs(gw, "jobs", source="app") if "JOB start" in e["message"]],
                                 45, "the job start")
                ran = dt.datetime.fromisoformat(start[0]["message"].split()[-1].replace("Z", "+00:00"))
                self.assertTrue(0 <= (ran - due).total_seconds() < 3, ran)
                time.sleep(max(0.0, (due + dt.timedelta(seconds=26) - dt.datetime.now(dt.timezone.utc)).total_seconds()))
                self.assertEqual(worker_pid(port), pid, "held past the hold window by the running job")
                self.assertEqual(app_state(gw, "jobs")["resources"]["scheduled_jobs"]["running"], 1)

                # The job ends around due+30: the worker closes on that, not on
                # the 300 s idle timeout it was configured with.
                wait_for(lambda: any("JOB end" in e["message"] for e in logs(gw, "jobs", source="app")),
                         45, "the job end")
                closed_at = dt.datetime.now(dt.timezone.utc)
                wait_for(lambda: worker_pid(port) is None, 15, "closed once the job ended")
                since_end = (dt.datetime.now(dt.timezone.utc) - closed_at).total_seconds()
                note(self, f"close_after_job_end_seconds={since_end:.1f}")
                self.assertLess(since_end, 15, "well inside the 300 s idle timeout")
                self.assertGreater((dt.datetime.now(dt.timezone.utc) - due).total_seconds(), 20)
                # The close is the schedule start's own stop, not the activation's
                # validation stop (reason `activation`, generation 1).
                reason = wait_for(
                    lambda: next((e["fields"]["reason"] for e in lifecycle(gw, "jobs", "app.worker_stopped")
                                  if e["fields"]["reason"] == "scheduled"), None),
                    10, "the scheduled stop reason")
                self.assertEqual(reason, "scheduled")
                # D55: the start that ran the job names its initiator too —
                # the cron wake window, in the fields and in the message. The
                # activation's earlier validation start has its own reason.
                woke = wait_for(
                    lambda: next((e for e in lifecycle(gw, "jobs", "app.worker_started")
                                  if e["fields"].get("reason") == "cron_wake"), None),
                    10, "the cron_wake start reason")
                self.assertIn("(cron_wake)", woke["message"])
                starts = [e for e in logs(gw, "jobs", source="app") if "JOB start" in e["message"]]
                self.assertEqual(len(starts), 1, "exactly one run; nothing replayed")
            finally:
                gw.stop()


class MemoryLimit(unittest.TestCase):
    def test_the_kernel_backstop_stops_pocketbase_cleanly(self):
        """Go/PocketBase under RLIMIT_DATA, with no gateway sampler involved (D37)."""
        with Workdir() as root:
            app = root / "solo"
            shutil.copytree(FIXTURES / "phase4", app / "release")
            for d in ("pb_data", "tmp"):
                (app / d).mkdir()
            uid = APP_ID_MIN + 2003
            app_layout(app, uid)
            port = free_port()
            cmd = [str(LAUNCHER), "serve", str(POCKETBASE), str(app / "release"), str(app / "pb_data"),
                   str(app / "tmp"), str(port), str(app / "release" / "pb_hooks"), "off", str(64 << 20), LANDLOCK, ""]
            proc, broker = launch(cmd, uid, port, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
            try:
                wait_for(lambda: http(port, "GET", "/api/health", "solo.test", timeout=2)[0] == 200, 20, "PocketBase")
                self.assertEqual(http(port, "GET", "/api/test/alloc?mb=8", "solo.test")[0], 200, "small use is fine")
                try:
                    http(port, "GET", "/api/test/alloc?mb=600", "solo.test", timeout=30)
                except (OSError, httpc.HTTPException):
                    pass
                _, err = proc.communicate(timeout=30)
            finally:
                if proc.poll() is None:
                    proc.kill()
            self.assertNotEqual(proc.returncode, 0)
            self.assertIn(b"out of memory", err, err[:2000])


    def test_one_app_cannot_use_up_the_containers_threads(self):
        # D131: 128 blocked requests, the most the gateway admits, fit the per-app limit; an app
        # that keeps going hits it alone, and the other app and the gateway keep serving.
        with Workdir() as root:
            gw = new_gateway(root)
            gates = []
            try:
                deploy(gw, "greedy")
                deploy(gw, "calm")
                self.assertEqual(gw.host(host_of("greedy"), path="/api/health")[0], 200)
                self.assertEqual(gw.host(host_of("calm"), path="/api/health")[0], 200)
                port = gw.app_port("greedy")
                pid, calm = worker_pid(port), worker_pid(gw.app_port("calm"))
                limits = Path(f"/proc/{pid}/limits").read_text()
                self.assertRegex(limits, r"Max processes +256 +256 ")
                gate = root / "data" / "apps" / "greedy" / "pb_data" / "gate"
                os.mkfifo(gate, 0o600)
                uid = app_identity(gw, "greedy")
                os.chown(gate, uid, uid)

                def threads():
                    try:
                        return len(os.listdir(f"/proc/{pid}/task"))
                    except FileNotFoundError:
                        return 0

                answers = []

                def block(through):
                    try:
                        if through == "gateway":
                            answers.append(gw.host(host_of("greedy"), path="/api/test/block", timeout=60)[0])
                        else:
                            http(port, "GET", "/api/test/block", "greedy.test", timeout=60)
                    except (OSError, httpc.HTTPException):
                        pass

                first = [threading.Thread(target=block, args=("gateway",), daemon=True) for _ in range(128)]
                for t in first:
                    t.start()
                wait_for(lambda: threads() >= 128, 30, "128 blocked threads")
                note(self, f"threads_with_128_blocked_requests={threads()}")
                self.assertLess(threads(), 200)
                # Writers release the readers one open at a time until every request is answered.
                gates.append(os.open(gate, os.O_RDWR))
                os.close(gates.pop())
                deadline = time.monotonic() + 30
                while any(t.is_alive() for t in first) and time.monotonic() < deadline:
                    try:
                        os.close(os.open(gate, os.O_WRONLY | os.O_NONBLOCK))
                    except OSError as e:
                        if e.errno != errno.ENXIO:
                            raise
                    time.sleep(0.01)
                self.assertEqual(answers, [200] * 128)
                self.assertEqual(worker_pid(port), pid, "the full request load never hit the limit")

                # Past the gateway's request limit, straight at the worker: the kernel refuses.
                for _ in range(400):
                    threading.Thread(target=block, args=("worker",), daemon=True).start()
                wait_for(lambda: threads() == 0, 40, "the greedy worker stops at its limit")
                self.assertEqual(gw.host(host_of("calm"), path="/api/health")[0], 200)
                self.assertEqual(worker_pid(gw.app_port("calm")), calm, "the other worker never stopped")
                self.assertIsNone(gw.proc.poll(), "the gateway survived")
                gate.unlink()
                wait_for(lambda: gw.host(host_of("greedy"), path="/api/health")[0] == 200, 30, "wake after cooldown")
            finally:
                gw.stop()

    def test_reactive_and_backstop_terminations_cool_down_and_spare_the_rest(self):
        with Workdir() as root:
            gw = new_gateway(root)
            try:
                deploy(gw, "hungry")
                deploy(gw, "calm")
                limit = 100 * 1024 * 1024
                set_ok_when_free(gw, "hungry", PLATFORM_MEMORY_LIMIT=str(limit))
                self.assertEqual(gw.host(host_of("hungry"), path="/api/health")[0], 200)
                pid = worker_pid(gw.app_port("hungry"))
                lim = {l.split("  ")[0].strip(): l for l in Path(f"/proc/{pid}/limits").read_text().splitlines()}
                self.assertIn(str(limit + (256 << 20)), lim["Max data size"])
                self.assertEqual(Path(f"/proc/{pid}/oom_score_adj").read_text().strip(), "800")
                self.assertEqual(gw.host(host_of("calm"), path="/api/health")[0], 200)

                # Reactive: ~160 MiB held for 8 s is above the limit and below the backstop.
                t = time.monotonic()
                s, _, _ = gw.host(host_of("hungry"), path="/api/test/alloc?mb=160&hold=8000", timeout=30)
                self.assertNotEqual(s, 200, "the worker was terminated mid-request")
                self.assertLess(time.monotonic() - t, 8, "within a couple of samples")
                breach = lifecycle(gw, "hungry", "app.resource_limit_exceeded")
                self.assertTrue(breach and breach[0]["fields"]["enforcement"] == "reactive", breach)
                self.assertIn("app.cooldown_started", events(gw, "hungry"))
                s, h, b = gw.host(host_of("hungry"), path="/api/health")
                self.assertEqual((s, code(b)), (503, "app_unavailable"), b)
                self.assertIn("retry-after", h)
                self.assertEqual(gw.host(host_of("calm"), path="/api/health")[0], 200, "others are unaffected")
                # A wake is allowed after the bounded cooldown; nothing is disabled.
                wait_for(lambda: gw.host(host_of("hungry"), path="/api/health")[0] == 200, 20, "wake after cooldown")
                self.assertEqual(app_state(gw, "hungry")["state"]["mode"], "on-demand")

                # Backstop: a fast 600 MiB allocation is refused by the kernel first.
                s, _, _ = gw.host(host_of("hungry"), path="/api/test/alloc?mb=600&hold=0", timeout=30)
                self.assertNotEqual(s, 200)
                wait_for(lambda: any(e["fields"].get("enforcement") in ("rlimit_data", "reactive")
                                     for e in lifecycle(gw, "hungry", "app.resource_limit_exceeded")[:1]), 10,
                         "the second breach is logged")
                kinds = {e["fields"]["enforcement"] for e in lifecycle(gw, "hungry", "app.resource_limit_exceeded")}
                note(self, f"breach_enforcements={sorted(kinds)}")
                s, h, b = gw.host(host_of("hungry"), path="/api/health")
                self.assertEqual((s, code(b)), (503, "app_unavailable"), b)
                self.assertGreaterEqual(int(h["retry-after"]), 5, "the cooldown grows; no restart storm")
                self.assertEqual(gw.proc.poll(), None, "the gateway survived")
                self.assertEqual(gw.host(host_of("calm"), path="/api/health")[0], 200)
            finally:
                gw.stop()


if __name__ == "__main__":
    unittest.main()
