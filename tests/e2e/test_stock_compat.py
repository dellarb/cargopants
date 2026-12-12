"""D47: one unmodified stock PocketBase bundle, side by side on stock PocketBase and the platform.

The same bundle tree runs (a) under the pinned stock PocketBase binary from a stock layout
(`pb_hooks`, `pb_migrations`, `pb_public` next to `pb_data`, passed as a stock image's entrypoint
does, no sandbox)
and (b) uploaded, activated and served through the gateway. Both must answer the same for: the
root page, the staff shell at `/admin/` and a staff deep link (served by a hook from
`__hooks + "/../pb_public"`), every asset the two shells reference, an ordinary password
sign-in, and all of that again after a restart and through stock Caddy's one-line HTTPS reverse
proxy. On the platform side the scheduled job is discovered as documented (D36) and the native
dashboard and superuser API stay blocked (D29).

The default bundle is the synthetic `stock-spa` fixture. A real bundle can be checked the same
way, mounted read-only: `E2E_STOCK_BUNDLE=<dir>` (a release tree) with `E2E_STOCK_SPEC=<name>`
naming a spec in `tests/e2e/stock_bundles/` (variables, sign-in, deep link, job). Synthetic
credentials only.
"""

import hashlib
import http.client as httpc
import json
import os
import re
import shutil
import socket
import ssl
import subprocess
import time
import unittest
import zipfile
from io import BytesIO
from pathlib import Path

from harness import (FIXTURES, POCKETBASE, PASSWORD, Gateway, Workdir, free_port, http, note, wait_for)

CADDY = os.environ.get("E2E_CADDY_BIN", "")
SPECS = Path(__file__).parent / "stock_bundles"
STOCK_HOST = "stock.example.test"
APP_HOST = "app.example.test"
APP_ID = "stockapp"


def load_bundle():
    bundle = os.environ.get("E2E_STOCK_BUNDLE")
    if bundle:
        spec = json.loads((SPECS / f"{os.environ['E2E_STOCK_SPEC']}.json").read_text())
        return Path(bundle), spec
    return FIXTURES / "stock-spa", json.loads((SPECS / "stock-spa.json").read_text())


def zip_tree(root):
    out = BytesIO()
    with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
        for p in sorted(root.rglob("*")):
            if p.is_file():
                z.write(p, p.relative_to(root).as_posix())
    return out.getvalue()


def digest(b):
    return hashlib.sha256(b).hexdigest()[:16]


def assets(public):
    """Every same-origin file the two shells reference that the bundle ships."""
    found = set()
    for shell in ("index.html", "admin/index.html"):
        html = (public / shell).read_text(errors="replace")
        for ref in re.findall(r'(?:src|href)="(/[^"?#]+)"', html):
            if (public / ref.lstrip("/")).is_file():
                found.add(ref)
    return sorted(found)


def substitute(value, origin):
    return value.replace("{origin}", origin)


class Plain:
    """Plain HTTP to one port with an explicit Host."""

    def __init__(self, port, host):
        self.port, self.host = port, host

    def __call__(self, method, path, body=None):
        return http(self.port, method, path, self.host, body, raw=True)[::2]


class Tls:
    """HTTPS through the proxy: SNI and Host are the site name, as a browser sends them."""

    def __init__(self, port, host):
        self.port, self.host = port, host

    def __call__(self, method, path, body=None):
        ctx = ssl.create_default_context()
        ctx.check_hostname = False
        ctx.verify_mode = ssl.CERT_NONE
        conn = httpc.HTTPSConnection(self.host, self.port, timeout=20, context=ctx)
        conn.sock = ctx.wrap_socket(socket.create_connection(("127.0.0.1", self.port), timeout=20),
                                    server_hostname=self.host)
        headers = {"Host": self.host}
        data = None
        if body is not None:
            data = json.dumps(body).encode()
            headers["Content-Type"] = "application/json"
        try:
            conn.request(method, path, data, headers)
            r = conn.getresponse()
            return r.status, r.read()
        finally:
            conn.close()


class StockCompat(unittest.TestCase):
    def setUp(self):
        self.bundle, self.spec = load_bundle()
        self.public = self.bundle / "pb_public"
        self.procs = []
        self.wd = Workdir()
        self.root = self.wd.__enter__()
        self.origin = "http://127.0.0.1"
        self.proxy_port = free_port()
        if CADDY:
            self.origin = f"https://{APP_HOST}:{self.proxy_port}"
        self.vars = {k: substitute(v, self.origin) for k, v in self.spec["variables"].items()}

    def tearDown(self):
        for p in reversed(self.procs):
            if isinstance(p, Gateway):
                p.stop()
            elif p.poll() is None:
                p.terminate()
                try:
                    p.wait(10)
                except subprocess.TimeoutExpired:
                    p.kill()
        self.wd.__exit__(None, None, None)

    # ---- stock PocketBase: the bundle tree as a stock deployment, default directories

    def start_stock(self, port=None):
        stock = self.root / "stock"
        if not stock.exists():
            stock.mkdir()
            for d in ("pb_hooks", "pb_migrations", "pb_public"):
                if (self.bundle / d).is_dir():
                    shutil.copytree(self.bundle / d, stock / d)
        port = port or free_port()
        # As a stock image's entrypoint does (GateMate's included): the four sibling directories
        # explicitly, since stock --publicDir otherwise defaults next to the executable.
        cmd = [str(POCKETBASE), "serve", f"--http=127.0.0.1:{port}", f"--dir={stock / 'pb_data'}",
               f"--publicDir={stock / 'pb_public'}", f"--hooksDir={stock / 'pb_hooks'}",
               f"--migrationsDir={stock / 'pb_migrations'}", "--hooksWatch=false"]
        if self.spec.get("encryption_env"):
            cmd.append(f"--encryptionEnv={self.spec['encryption_env']}")
        log = open(self.root / "stock.log", "ab")
        p = subprocess.Popen(cmd, cwd=stock, stdout=log, stderr=log, stdin=subprocess.DEVNULL,
                             env={"PATH": "/usr/bin:/bin", "HOME": str(stock), "TMPDIR": str(self.root), **self.vars})
        log.close()
        self.procs.append(p)

        def up():
            if p.poll() is not None:
                raise AssertionError("stock PocketBase exited: " + (self.root / "stock.log").read_text(errors="replace")[-2000:])
            try:
                return http(port, "GET", "/api/health", f"127.0.0.1:{port}", timeout=2)[0] == 200
            except OSError:
                return False
        wait_for(up, 30, "stock PocketBase healthy")
        return p, port

    def stop_stock(self, p):
        p.terminate()
        p.wait(15)

    # ---- the platform: upload, variables, activation through the management API

    def start_platform(self):
        gw = Gateway(self.root / "data")
        gw.start()
        self.procs.append(gw)
        gw.create_app(APP_ID, hostname=APP_HOST)
        s, _, b = gw.set_vars(APP_ID, {k: {"value": v} for k, v in self.vars.items()})
        self.assertEqual(s, 200, b)
        s, _, b = gw.upload(APP_ID, zip_tree(self.bundle))
        self.assertIn(s, (200, 201), b)
        version = b["release"]["version"]
        s, _, b = gw.activate(APP_ID, version)
        self.assertEqual((s, b.get("outcome")), (200, "activated"), b)
        return gw

    # ---- what one client observes of the bundle

    def observe(self, get):
        shell = (self.public / "admin" / "index.html").read_bytes()
        seen = {}
        for path in ("/", "/admin/", self.spec["deep_link"], *assets(self.public)):
            s, body = get("GET", path)
            seen[path] = (s, digest(body))
        self.assertEqual(seen["/admin/"], (200, digest(shell)), "the staff shell")
        self.assertEqual(seen[self.spec["deep_link"]], (200, digest(shell)), "a staff deep link gets the shell")
        self.assertEqual(seen["/"], (200, digest((self.public / "index.html").read_bytes())))
        for ref in assets(self.public):
            self.assertEqual(seen[ref], (200, digest((self.public / ref.lstrip("/")).read_bytes())), ref)
        login = self.spec["login"]
        s, body = get("POST", f"/api/collections/{login['collection']}/auth-with-password",
                      {"identity": login["identity"], "password": login["password"]})
        self.assertEqual(s, 200, body[:300])
        got = json.loads(body)
        self.assertTrue(got.get("token"))
        seen["login"] = (s, got["record"]["email"])
        return seen

    def test_same_bundle_same_answers_on_stock_and_platform(self):
        stock, stock_port = self.start_stock()
        gw = self.start_platform()
        on_stock = self.observe(Plain(stock_port, f"127.0.0.1:{stock_port}"))
        on_platform = self.observe(Plain(gw.port, APP_HOST))
        self.assertEqual(on_platform, on_stock)
        note(self, f"{len(on_stock)} paths identical on stock and platform: {sorted(on_stock)}")

        # The hooks see the stock layout around __hooks (fixture probe; real bundles have none).
        if self.spec.get("layout_probe"):
            s, _, a = http(stock_port, "GET", "/api/stock/layout", f"127.0.0.1:{stock_port}")
            s2, _, b = http(gw.port, "GET", "/api/stock/layout", APP_HOST)
            self.assertEqual((s, s2), (200, 200), (a, b))
            self.assertEqual({k: v for k, v in b.items() if k != "hooks"}, {k: v for k, v in a.items() if k != "hooks"})
            self.assertTrue(a["public"] and a["data"] and a["migrations"], a)
            # The one documented difference (D47 exception 1): the platform's discovery hook.
            self.assertEqual(sorted(set(b["hooks"]) - set(a["hooks"])), ["_platform_cron.js", "_platform_cron.pb.js"])

        # Scheduled jobs are discovered as documented (D36), and the native surface stays
        # blocked on the platform (D29) while stock PocketBase serves it.
        app = gw.api("GET", f"/api/v1/apps/{APP_ID}")[2]
        jobs = app["resources"]["scheduled_jobs"]
        self.assertEqual(jobs["status"], "scheduled", jobs)
        self.assertIn(self.spec["job"], [j["id"] for j in jobs["jobs"]], jobs)
        self.assertEqual(http(stock_port, "GET", "/_/", f"127.0.0.1:{stock_port}", raw=True)[0], 200)
        s, _, b = http(gw.port, "GET", "/_/", APP_HOST)
        self.assertEqual((s, b["error"]["code"]), (403, "admin_ui_blocked"), b)
        s, _, b = http(gw.port, "POST", "/api/collections/_superusers/auth-with-password", APP_HOST,
                       {"identity": "admin@example.test", "password": "x"})
        self.assertEqual((s, b["error"]["code"]), (403, "admin_ui_blocked"), b)

        # Restart: stock PocketBase process, the app (explicit restart) and the whole gateway.
        self.stop_stock(stock)
        stock, stock_port = self.start_stock(stock_port)
        self.assertEqual(self.observe(Plain(stock_port, f"127.0.0.1:{stock_port}")), on_stock)
        s, _, b = gw.api("POST", f"/api/v1/apps/{APP_ID}/restart")
        self.assertEqual(s, 200, b)
        self.assertEqual(self.observe(Plain(gw.port, APP_HOST)), on_stock)
        gw.stop()
        gw.start()
        self.assertEqual(self.observe(Plain(gw.port, APP_HOST)), on_stock)

        # Vanilla HTTPS: stock Caddy's one-line reverse proxy in front of each, nothing trusted.
        if not CADDY or not (os.path.exists(CADDY) or shutil.which(CADDY)):
            note(self, "no Caddy (E2E_CADDY_BIN): the stock-HTTPS comparison did not run")
            return
        caddyfile = self.root / "Caddyfile"
        caddyfile.write_text(
            "{\n\thttp_port %d\n}\n\n"
            "https://%s:%d {\n\ttls internal\n\treverse_proxy 127.0.0.1:%d\n}\n\n"
            "https://%s:%d {\n\ttls internal\n\treverse_proxy 127.0.0.1:%d\n}\n"
            % (free_port(), STOCK_HOST, self.proxy_port, stock_port, APP_HOST, self.proxy_port, gw.port))
        log = open(self.root / "caddy.log", "wb")
        proxy = subprocess.Popen([CADDY, "run", "--config", str(caddyfile), "--adapter", "caddyfile"],
                                 stdout=log, stderr=log,
                                 env={"PATH": "/usr/bin:/bin", "HOME": str(self.root), "TMPDIR": str(self.root),
                                      "XDG_DATA_HOME": str(self.root / "xdg"), "XDG_CONFIG_HOME": str(self.root / "cfg")})
        self.procs.append(proxy)

        def proxying():
            if proxy.poll() is not None:
                raise AssertionError("Caddy exited: " + (self.root / "caddy.log").read_text(errors="replace")[-1500:])
            try:
                return Tls(self.proxy_port, APP_HOST)("GET", "/api/health")[0] == 200
            except OSError:
                return False
        wait_for(proxying, 40, "Caddy is proxying")
        over_tls = self.observe(Tls(self.proxy_port, STOCK_HOST))
        self.assertEqual(over_tls, on_stock)
        self.assertEqual(self.observe(Tls(self.proxy_port, APP_HOST)), on_stock)
        note(self, "the same answers through stock Caddy HTTPS for both")


if __name__ == "__main__":
    unittest.main()
