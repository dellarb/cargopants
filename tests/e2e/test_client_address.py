"""D43: stock PocketBase is given the client address the gateway resolved, and only that.

Ordinary requests from separate synthetic clients behind two supported proxy setups:
plain HTTP on loopback, and stock Caddy's one-line HTTPS reverse proxy trusted by the
gateway. Every case is a normal GET from a normal client; a caller-supplied header is
checked only to show it is not believed, never for how to bypass anything.

The worker channel is the gateway's: it states the address it resolved in the
Remote-Address header on each forwarded request, and the image-owned provisioning hook
tells stock PocketBase to read exactly that header (D43).
"""

import json
import os
import shutil
import socket
import ssl
import subprocess
import unittest

from harness import (SUPERUSER_PASSWORD, Gateway, Workdir, env_name, free_port, http, note,
                     wait_for, zip_release)
from test_phase5 import BASE, HOST

ADDRESS = "/api/test/client-address"
# The stock Caddy binary used for the HTTPS case (scripts/test.sh's client-address lane mounts
# it read-only here); without it that case is skipped, never silently passed.
CADDY = os.environ.get("E2E_CADDY_BIN", "")
# The throwaway proxy's HTTPS port and the port its Caddyfile pins the HTTP->HTTPS redirect
# listener to. Both come from E2E_PROXY_PORT or are picked free: the browser lane's Caddy test
# defaults to 18443 too, so two suites run at once never fight over a fixed port.
PROXY_PORT = int(os.environ.get("E2E_PROXY_PORT", "0"))
HTTP_PORT = 0
TRUSTED = env_name("TRUSTED_PROXIES")


def setUpModule():
    global PROXY_PORT, HTTP_PORT
    if not PROXY_PORT:
        PROXY_PORT = free_port()
    HTTP_PORT = free_port()


class Procs:
    """Everything started by one test, stopped in reverse order (proxies, then gateways).

    Each test deploys its own throwaway gateway on its own data directory, so a test can
    never collide with another test's worker port or singleton data-directory lock; the
    gateway is stopped before the next test starts.
    """

    def __init__(self):
        self.procs = []

    def add(self, item):
        self.procs.append(item)
        return item

    def stop_all(self):
        for p in reversed(self.procs):
            try:
                p.stop()
            except Exception:  # noqa: BLE001 - teardown never hides the test result
                pass


class _Proc:
    """A plain subprocess with the same stop() shape the harness's Gateway has."""

    def __init__(self, proc):
        self.proc = proc

    def stop(self):
        if self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()


class ClientAddress(unittest.TestCase):
    def setUp(self):
        self.work = Workdir()
        self.root = self.work.__enter__()
        self.procs = Procs()

    def tearDown(self):
        self.procs.stop_all()
        self.work.__exit__()

    def deploy(self, name, env=None):
        # One data directory per test: the gateway holds a singleton lock for its lifetime.
        gw = self.procs.add(Gateway(self.root / name, env=env))
        gw.start()
        self.assertEqual(gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})[0], 200)
        gw.create_app("notes")
        self.assertEqual(gw.upload("notes", zip_release("notes-v1"))[0], 201)
        s, _, b = gw.set_vars("notes", {"NOTES_GREETING": {"value": "client address"}})
        self.assertEqual(s, 200, b)
        s, _, b = gw.activate("notes", "1.0.0")
        self.assertEqual(s, 200, b)
        return gw

    def test_plain_http_gives_the_gateway_the_resolved_client(self):
        """Default setup, no trusted proxy: the worker sees the direct peer and nothing else."""
        gw = self.deploy("plain")
        s, _, b = http(gw.port, "GET", ADDRESS, HOST)
        self.assertEqual((s, b), (200, {"real": "127.0.0.1", "remote": "127.0.0.1"}), b)
        s, _, b = http(gw.port, "GET", ADDRESS, HOST, headers={"Remote-Address": "203.0.113.9"})
        self.assertEqual((s, b["real"]), (200, "127.0.0.1"),
                         "the worker channel is rebuilt by the gateway, never taken from the caller")
        s, _, b = http(gw.port, "GET", ADDRESS, HOST,
                       headers={"X-Forwarded-For": "203.0.113.9", "X-Real-IP": "203.0.113.9"})
        self.assertEqual((s, b["real"]), (200, "127.0.0.1"),
                         "without a trusted proxy, forwarding headers change nothing")

    def test_ordinary_pocketbase_rate_limiting_uses_the_resolved_client(self):
        """PocketBase's own per-client rate limiting works through the channel (ordinary use)."""
        gw = self.deploy("ratelimit")
        port = gw.app_port("notes")
        base = f"127.0.0.1:{port}"
        self.assertEqual(http(gw.port, "GET", ADDRESS, HOST)[0], 200, "the worker is up")
        s, _, auth_body = http(port, "POST", "/api/collections/_superusers/auth-with-password", base,
                               {"identity": "admin@example.test", "password": SUPERUSER_PASSWORD})
        self.assertEqual(s, 200, auth_body)
        auth = {"Authorization": auth_body["token"]}
        before = http(port, "GET", "/api/health", base, headers=auth)[2]
        settings = http(port, "GET", "/api/settings", base, headers=auth)[2]
        settings.pop("data", None)
        settings["rateLimits"] = {"enabled": True,
                                  "rules": [{"label": "GET /api/pb1/hello", "maxRequests": 1,
                                             "duration": 60, "audience": ""}],
                                  "excludedIPs": []}
        s, _, b = http(port, "PATCH", "/api/settings", base, settings, headers=auth)
        self.assertEqual(s, 200, b)
        # The health endpoint reports the client PocketBase resolved for the request, from the
        # same trusted-proxy setting the gateway's channel feeds.
        self.assertEqual(before["data"].get("realIP"), "127.0.0.1", before)
        codes = [http(gw.port, "GET", "/api/pb1/hello", HOST)[0] for _ in range(3)]
        self.assertEqual(codes, [200, 429, 429],
                         "the first request is served and the next two from the same client "
                         "are limited by PocketBase itself")

    def test_a_request_that_misses_the_gateway_cannot_choose_its_address(self):
        """A request that skips the gateway is still resolved without guessing an address."""
        gw = self.deploy("trust")
        self.assertEqual(http(gw.port, "GET", ADDRESS, HOST)[0], 200, "the worker is up")
        port = gw.app_port("notes")
        base = f"127.0.0.1:{port}"
        self.assertEqual(http(port, "GET", ADDRESS, base)[2]["real"], "127.0.0.1")
        # Only one plain address is accepted from the channel header; anything else (a token,
        # an empty value, a port form, a name) falls back to the TCP peer, never a guess. With
        # the rightmost rule, a list can only end at the hop nearest the gateway.
        for bad in ("unknown", "", "1.2.3.4:99", "proxy.example.test"):
            body = http(port, "GET", ADDRESS, base, headers={"Remote-Address": bad})[2]
            self.assertEqual(body["real"], "127.0.0.1", bad)
        body = http(port, "GET", ADDRESS, base,
                    headers={"Remote-Address": "1.1.1.1, 198.51.100.7"})[2]
        self.assertEqual(body["real"], "198.51.100.7", "the rightmost value is the one nearest us")

    def test_app_variables_cannot_replace_the_worker_channel(self):
        """The header name is gateway-owned: the variables API refuses it for hosts and apps."""
        gw = self.deploy("variables")
        s, _, b = gw.set_vars("notes", {"Remote-Address": {"value": "203.0.113.9"}})
        self.assertEqual(s, 422, b)
        self.assertEqual(b.get("error", {}).get("code"), "validation_failed", b)
        s, _, key = gw.api("POST", "/api/v1/keys", {"name": "app", "scope": {"type": "app", "app": "notes"}})
        self.assertEqual(s, 201, key)
        s, _, b = gw.set_vars("notes", {"Remote-Address": {"value": "203.0.113.9"}}, key=key["token"])
        self.assertEqual((s, b.get("error", {}).get("code")), (422, "validation_failed"), b)
        # Any other spelling of the same name is an ordinary variable name and is refused by
        # the name rule, so neither form can ever reach a worker.
        s, _, b = gw.set_vars("notes", {"remote-address": {"value": "203.0.113.9"}})
        self.assertEqual((s, b.get("error", {}).get("code")), (422, "validation_failed"), b)
        self.assertEqual(http(gw.port, "GET", ADDRESS, HOST)[2]["real"], "127.0.0.1")

    def test_stock_caddy_https_resolves_each_client(self):
        """A stock Caddy HTTPS site: two separate clients, their own resolved addresses."""
        if not CADDY or not (os.path.exists(CADDY) or shutil.which(CADDY)):
            # The one case outside the hermetic `--network none` run: the full suite's runner
            # supplies a stock Caddy binary; a bare run reports it rather than passing silently.
            note(self, "no Caddy (E2E_CADDY_BIN): the stock-HTTPS case did not run")
            raise unittest.SkipTest("no Caddy binary (E2E_CADDY_BIN); the HTTPS case did not run")
        gw = self.deploy("caddy", env={TRUSTED: "127.0.0.1/32"})
        # A stock Caddy site for the throwaway hostname, configured exactly as the documented
        # Caddyfile does for an app hostname (`reverse_proxy` to the gateway's plain-HTTP port,
        # Host preserved) with `tls internal` only so a public CA is not needed. The HTTP
        # port is pinned to the proxy port so the throwaway needs no privilege.
        caddyfile = self.root / "Caddyfile"
        caddyfile.write_text(
            "{\n\thttp_port %d\n}\n\n"
            "https://%s:%d {\n\ttls internal\n\treverse_proxy 127.0.0.1:%d\n}\n"
            % (HTTP_PORT, HOST, PROXY_PORT, gw.port))
        self.assertEqual(http(gw.port, "GET", ADDRESS, HOST)[0], 200, "the worker is up")
        log = open(self.root / "caddy.log", "wb")
        proxy = subprocess.Popen(
            [CADDY, "run", "--config", str(caddyfile), "--adapter", "caddyfile"],
            stdout=log, stderr=log,
            # Caddy keeps its internal test CA under the home directory; the test image's
            # root filesystem is read-only, so it gets this test's writable area instead.
            env={"PATH": "/usr/bin:/bin", "HOME": str(self.root),
                 "XDG_DATA_HOME": str(self.root / "xdg"), "XDG_CONFIG_HOME": str(self.root / "cfg"),
                 "TMPDIR": str(self.root)})
        self.procs.add(_Proc(proxy))

        def proxying():
            # A Caddy that cannot serve exits; a Caddy that serves answers within this time.
            if proxy.poll() is not None:
                note(self, (self.root / "caddy.log").read_text(errors="replace")[-1500:])
                self.fail("Caddy exited before serving")
            # Any TLS answer means Caddy is serving; the request itself needs SNI and TLS.
            try:
                ctx = ssl.create_default_context()
                ctx.check_hostname = False
                ctx.verify_mode = ssl.CERT_NONE
                probe = socket.create_connection(("127.0.0.1", PROXY_PORT), timeout=5)
                ctx.wrap_socket(probe, server_hostname=HOST).close()
                return True
            except OSError:
                return False
        try:
            wait_for(proxying, 40, "Caddy is proxying")
        except AssertionError:
            # Never assert on the contents of a log: report the last state only.
            note(self, (self.root / "caddy.log").read_text(errors="replace")[-1500:])
            self.fail("Caddy did not answer on the proxy port within 40 s")

        def client(source, extra="", alpn=None):
            # An ordinary HTTPS client from a fixed source address: the site name reaches Caddy
            # in SNI and in the Host header, exactly as a browser would send it.
            ctx = ssl.create_default_context()
            ctx.check_hostname = False
            ctx.verify_mode = ssl.CERT_NONE
            if alpn:
                ctx.set_alpn_protocols(alpn)
            s = ctx.wrap_socket(
                socket.create_connection(("127.0.0.1", PROXY_PORT), timeout=15,
                                         source_address=(source, 0)),
                server_hostname=HOST)
            s.sendall(f"GET {ADDRESS} HTTP/1.1\r\nHost: {HOST}\r\n{extra}Connection: close\r\n\r\n".encode())
            data = b""
            while True:
                chunk = s.recv(65536)
                if not chunk:
                    break
                data += chunk
            s.close()
            head, body = data.split(b"\r\n\r\n", 1)
            self.assertIn(b" 200 ", head.split(b"\r\n")[0], data[:400])
            return json.loads(body)

        first, second = client("127.0.0.1"), client("127.0.0.2")
        self.assertEqual((first["real"], second["real"]), ("127.0.0.1", "127.0.0.2"),
                         "each client keeps its own address through a stock HTTPS proxy")
        self.assertEqual(len({first["remote"], second["remote"]}), 1,
                         "PocketBase's own TCP peer is the proxy for both clients")
        # A caller's own claim is not believed: Caddy appends it to its own chain, the gateway
        # resolves from that chain, and the value it states to the worker is still the
        # proxy-observed client address, never the caller's text.
        forged = client("127.0.0.1", extra="X-Forwarded-For: 198.51.100.9\r\n")
        self.assertEqual(forged["real"], "127.0.0.1", forged)
        # D148: an HTTPS client that negotiates HTTP/2 with Caddy is served by Caddy (it gets
        # an HTTP/2 SETTINGS frame, not an HTTP/1 answer), and Caddy still forwards to the
        # gateway over HTTP/1.1 and the worker resolves its own forwarded address: a plain
        # HTTP/1.1 client behind the same edge keeps resolving as before.
        ctx = ssl.create_default_context()
        ctx.check_hostname = False
        ctx.verify_mode = ssl.CERT_NONE
        ctx.set_alpn_protocols(["h2", "http/1.1"])
        with socket.create_connection(("127.0.0.1", PROXY_PORT), timeout=15,
                                      source_address=("127.0.0.3", 0)) as raw:
            with ctx.wrap_socket(raw, server_hostname=HOST) as tls:
                self.assertEqual(tls.selected_alpn_protocol(), "h2")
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
        third = client("127.0.0.3")
        self.assertEqual(third["real"], "127.0.0.3", third)


if __name__ == "__main__":
    unittest.main()
