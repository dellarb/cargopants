"""Black-box CLI tests. Build with scripts/cargo.sh build --locked --manifest-path cli/Cargo.toml."""

import io
import json
import os
import select
import shutil
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, HTTPServer

BIN = Path(os.environ.get("CARGOPANTS_BIN") or Path(__file__).resolve().parents[1] / "target/debug/cargopants")
APP = "/api/v1/apps/notes"


class Gateway(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def respond(self, data, status=200):
        if not isinstance(data, bytes):
            data = json.dumps(data).encode()
        self.send_response(status)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        if self.headers.get("Authorization") != "Bearer test-secret":
            return self.respond({}, 401)
        if self.path == "/api/v1/info":
            return self.respond({"caller": {"scope": {"type": "apps"}, "effective_apps": [
                {"app": "notes", "permissions": self.server.grants},
                {"app": "other", "permissions": self.server.other},
            ]}})
        if self.path == "/api/v1/apps":
            return self.respond({"apps": [
                {"id": name, "hostname": name + ".test", "pocketbase": "0.43.3"}
                for name in ("notes", "other")
            ]})
        if self.path == APP + "/releases":
            return self.respond({"releases": [{
                "version": "old", "active": True, "content_hash": "sha256:test",
                "manifest": {"required_variables": ["TOKEN"]},
            }]})
        if self.path == APP + "/releases/old/download":
            return self.respond(self.server.download)
        self.respond({}, 404)

    def do_POST(self):
        data = self.rfile.read(int(self.headers["Content-Length"]))
        self.server.calls.append((self.path, self.headers["X-Release-Base"]))
        with tarfile.open(fileobj=io.BytesIO(data), mode="r:") as archive:
            self.server.files = {f.name: archive.extractfile(f).read() for f in archive}
        self.respond({"release": json.loads(self.server.files["manifest.json"])}, 201)

    def do_PUT(self):
        payload = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.calls.append((self.path, payload))
        # Most tests act as a configured server: the D72 public URL, unchanged by the CLI.
        url = "https://notes.test" if self.server.configured else "http://notes.localhost:8080"
        self.respond({"active_version": payload["version"], "outcome": "activated", "url": url})


def config_links(env):
    # The config directory the CLI's `dirs` crate uses: ~/.config on Linux,
    # ~/Library/Application Support on macOS, %APPDATA% on Windows.
    home = Path(env["HOME"])
    if os.name == "nt":
        base = Path(env["APPDATA"])
    elif sys.platform == "darwin":
        base = home / "Library/Application Support"
    else:
        base = home / ".config"
    return base.joinpath("cargopants/links").glob("*.json")


class Workflow(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name) / "project"
        self.root.mkdir()
        self.server = HTTPServer(("127.0.0.1", 0), Gateway)
        self.server.calls = []
        self.server.configured = True
        self.server.grants = {"deploy": True, "upload_releases": True}
        self.server.other = {"data_access": True}
        thread = threading.Thread(target=self.server.serve_forever, args=(0.02,))
        thread.start()
        self.addCleanup(self.server.server_close)
        self.addCleanup(thread.join)
        self.addCleanup(self.server.shutdown)
        self.env = dict(HOME=tmp.name, PATH=os.environ["PATH"],
                        CARGOPANTS_URL=f"http://cargopants.localhost:{self.server.server_port}",
                        CARGOPANTS_KEY="test-secret")

    def cli(self, *args, fail=False):
        p = subprocess.run([BIN, *args, "--json"], cwd=self.root, env=self.env,
                           capture_output=True, timeout=10)
        self.assertEqual(p.returncode, int(fail), (p.stdout, p.stderr))
        self.assertNotIn(b"test-secret", p.stdout + p.stderr)
        return json.loads(p.stdout)

    def config(self, build):
        (self.root / "cargopants.json").write_text(json.dumps({"build": build, "output": "dist"}))

    @unittest.skipUnless(shutil.which("script") and os.uname().sysname == "Linux", "needs util-linux script")
    def test_first_push_in_terminal(self):
        self.server.other = self.server.grants
        (self.root / "pb_public").mkdir()
        (self.root / "pb_public/index.html").touch()
        url = self.env.pop("CARGOPANTS_URL")
        key = self.env.pop("CARGOPANTS_KEY")
        with subprocess.Popen(["script", "-qec", '"$BIN" push', "/dev/null"], cwd=self.root,
                              env=dict(self.env, BIN=str(BIN), TERM="xterm"), stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE) as proc:
            output = b""
            try:
                for prompt, answer in [(b"Server URL", url), (b"API key", "bad"),
                                       (b"Invalid key", None), (b"API key", key),
                                       (b"Select an app", "notes")]:
                    while prompt not in output:
                        self.assertTrue(select.select([proc.stdout], [], [], 5)[0], output)
                        chunk = proc.stdout.read1(4096)
                        self.assertTrue(chunk, output)
                        output += chunk
                    output = output.split(prompt, 1)[1]
                    if answer is not None:
                        proc.stdin.write(answer.encode() + b"\r")
                        proc.stdin.flush()
                output += proc.communicate(timeout=5)[0]
                self.assertEqual(proc.returncode, 0, output)
                self.assertNotIn(key.encode(), output)
            finally:
                if proc.poll() is None:
                    proc.kill()
        self.assertEqual(self.cli("push")["app"], "notes")

    def test_build_and_deploy(self):
        self.config('test -z "$CARGOPANTS_KEY" && mkdir dist && echo built > dist/index.html && echo log')
        (self.root / "pb_hooks").mkdir()
        for name in ("hook.pb.js", ".env", ".env.local"):
            (self.root / "pb_hooks" / name).write_text("test")
        (self.root / "pb_data").mkdir()
        (self.root / "pb_data/data.db").write_text("private")
        result = self.cli("deploy")
        self.assertEqual(self.server.calls, [
            (APP + "/releases", "old sha256:test pb_hooks pb_public"),
            (APP + "/active", {"version": result["version"]}),
        ])
        files = self.server.files
        self.assertEqual(set(files), {"manifest.json", "pb_public/index.html", "pb_hooks/hook.pb.js"})
        self.assertEqual(files["pb_public/index.html"], b"built\n")
        self.assertEqual(json.loads(files["manifest.json"]), {
            "pocketbase": "0.43.3", "version": result["version"], "required_variables": ["TOKEN"],
        })

    def test_link_reuse_and_skip_build(self):
        self.cli("link")
        link, = config_links(self.env)
        self.assertEqual(link.stat().st_mode & 0o777, 0o600)
        del self.env["CARGOPANTS_KEY"], self.env["CARGOPANTS_URL"]
        self.config("exit 3")
        (self.root / "dist").mkdir()
        (self.root / "dist/index.html").touch()
        self.assertIn("build failed", self.cli("push", fail=True)["error"])
        self.cli("push", "--skip-build")
        self.assertEqual(self.server.calls, [(APP + "/releases", "old sha256:test pb_public")])
        self.cli("deploy", "old")
        self.assertEqual(self.server.calls[-1], (APP + "/active", {"version": "old"}))

    def test_permissions_before_build_and_no_prompt(self):
        self.config("touch ran")
        self.server.grants["deploy"] = False
        self.assertIn("Deploy", self.cli("deploy", fail=True)["error"])
        self.assertFalse((self.root / "ran").exists())
        del self.env["CARGOPANTS_KEY"], self.env["CARGOPANTS_URL"]
        self.assertIn("link", self.cli("push", fail=True)["error"])
        self.assertEqual(self.server.calls, [])

    def test_refuse_unsafe_files(self):
        (self.root / "pb_public").mkdir()
        (self.root / "pb_public/leak").symlink_to("/etc/hosts")
        self.assertIn("link", self.cli("push", fail=True)["error"])
        self.assertEqual(self.server.calls, [])

    def test_pull_conflicts_and_traversal(self):
        def archive(path):
            buf = io.BytesIO()
            with tarfile.open(fileobj=buf, mode="w:gz") as tar:
                for name in ("manifest.json", path):
                    tar.addfile(tarfile.TarInfo(name))
            return buf.getvalue()

        self.server.download = archive("pb_public/../../escape")
        self.cli("pull", fail=True)
        self.assertFalse((self.root / "manifest.json").exists())
        self.server.download = archive("pb_public/index.html")
        (self.root / "pb_public").mkdir()
        self.assertIn("already exists", self.cli("pull", fail=True)["error"])
        self.assertFalse((self.root / "manifest.json").exists())
        (self.root / "pb_public").rmdir()
        self.cli("pull", "old")
        self.assertTrue((self.root / "pb_public/index.html").exists())

    def test_plain_http_is_limited_to_loopback_and_private_lan(self):
        # D157: a private LAN literal is allowed with a warning on stderr; a public name or
        # address, and any other non-private literal, still needs HTTPS. Only the origin
        # check is under test: a refused URL fails locally, an allowed one is probed with
        # a short timeout (nothing listens on the synthetic addresses).
        for url, allowed in [("http://192.0.2.10:8080", False), ("http://cargopants.example.com:8080", False),
                             ("http://100.64.0.1:8080", False), ("http://169.254.169.254:8080", False),
                             ("http://192.168.1.20:8080", True), ("http://10.0.0.5:8080", True),
                             ("http://[fd00::1]:8080", True)]:
            with self.subTest(url=url):
                env = dict(self.env, CARGOPANTS_URL=url)
                try:
                    p = subprocess.run([BIN, "link", "--json"], cwd=self.root, env=env,
                                       capture_output=True, timeout=2)
                    out, err, rc = p.stdout, p.stderr, p.returncode
                except subprocess.TimeoutExpired as e:
                    out, err, rc = e.stdout or b"", e.stderr or b"", None
                self.assertNotIn(b"test-secret", out + err)
                if not allowed:
                    self.assertEqual(rc, 1, (out, err))
                    self.assertIn(b"HTTPS server origin", out)
                else:
                    self.assertTrue(rc is None or b"HTTPS server origin" not in out, (out, err))
                    self.assertIn(b"unencrypted", err.lower())

    def test_a_lan_link_prints_the_usable_app_url(self):
        # D158: a gateway in automatic LAN mode answers with a `.localhost` URL; the CLI linked
        # to a private LAN address prints the LAN address the dashboard links to instead, with
        # the same scheme and published port, and never the key.
        lan = os.environ.get("CARGOPANTS_TEST_LAN_IP") or next(
            (ip for ip in subprocess.run(["hostname", "-I"], capture_output=True, text=True).stdout.split()
             if ip.startswith(("10.", "192.168.", "172."))), None)
        if not lan:
            self.skipTest("no private LAN address to bind a test server on")
        server = HTTPServer((lan, 0), Gateway)
        server.calls = []
        server.configured = False
        server.grants = {"deploy": True, "upload_releases": True}
        server.other = {"data_access": True}
        thread = threading.Thread(target=server.serve_forever, args=(0.02,))
        thread.start()
        self.addCleanup(server.server_close)
        self.addCleanup(thread.join)
        self.addCleanup(server.shutdown)
        env = dict(self.env, CARGOPANTS_URL=f"http://{lan}:{server.server_port}")
        p = subprocess.run([BIN, "deploy", "old", "--json"], cwd=self.root, env=env,
                           capture_output=True, timeout=10)
        self.assertEqual(p.returncode, 0, (p.stdout, p.stderr))
        self.assertNotIn(b"test-secret", p.stdout + p.stderr)
        result = json.loads(p.stdout)
        self.assertEqual(result["url"], f"http://notes.{lan.replace('.', '-')}.sslip.io:{server.server_port}")
        # The plain output prints that URL on its own line after the summary.
        p = subprocess.run([BIN, "deploy", "old"], cwd=self.root, env=env,
                           capture_output=True, timeout=10)
        self.assertEqual(p.returncode, 0, (p.stdout, p.stderr))
        self.assertEqual(p.stdout.decode().splitlines()[-1], result["url"])

    def test_a_redirect_does_not_resend_the_key(self):
        # D157: the client refuses to follow a redirect, so the key never reaches another origin.
        seen = []

        class Redirect(Gateway):
            def do_GET(self):
                seen.append(self.path)
                self.send_response(302)
                self.send_header("Location", "http://127.0.0.1:1/elsewhere")
                self.send_header("Content-Length", "0")
                self.end_headers()

        server = HTTPServer(("127.0.0.1", 0), Redirect)
        thread = threading.Thread(target=server.serve_forever, args=(0.02,))
        thread.start()
        self.addCleanup(server.server_close)
        self.addCleanup(thread.join)
        self.addCleanup(server.shutdown)
        env = dict(self.env, CARGOPANTS_URL=f"http://127.0.0.1:{server.server_port}")
        p = subprocess.run([BIN, "push", "--skip-build", "--json"], cwd=self.root, env=env,
                           capture_output=True, timeout=10)
        self.assertEqual(p.returncode, 1, (p.stdout, p.stderr))
        self.assertNotIn(b"test-secret", p.stdout + p.stderr)
        self.assertEqual(seen, ["/api/v1/info"])


if __name__ == "__main__":
    unittest.main()
