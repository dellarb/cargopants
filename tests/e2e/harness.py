"""Stdlib-only helpers for the container e2e tests: processes, HTTP, the platform DB.

Synthetic data only. Everything runs inside the test image under the ordinary Docker
restrictions (read-only rootfs, no capabilities, no network, default seccomp).
"""
import http.client as httpc
import json
import os
import shutil
import signal
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
import zipfile
import hashlib
import io
import unicodedata
from pathlib import Path

BIN = Path("/usr/local/bin")
GATEWAY = BIN / "gateway"
POCKETBASE = BIN / "pocketbase"
FIXTURES = Path("/opt/tests/fixtures/apps")
TMP_ROOT = Path(os.environ.get("E2E_TMP", "/data"))
PASSWORD = "synthetic-password-123456"
SUPERUSER_PASSWORD = "synthetic-superuser-pw-98765"


def _names():
    out = subprocess.run([str(GATEWAY), "names"], check=True, capture_output=True, text=True).stdout
    return dict(line.split("=", 1) for line in out.splitlines())


NAMES = _names()
ENV_PREFIX = NAMES["ENV_PREFIX"]
LAUNCHER = BIN / NAMES["LAUNCHER_NAME"]
MGMT_HOST = "manage.example.test"
BOOTSTRAP = "bootstrap-key-for-tests-0123456789-abcdef"


def env_name(suffix):
    return f"{ENV_PREFIX}_{suffix}"


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def note(case, msg):
    """Diagnostic under the currently running test; the layered runner
    (scripts/test.sh) files it in that test's detail log."""
    print(f"NOTE {case.id()}: {msg}", flush=True)


def check_eq(expected, actual):
    """Equality check whose failure prefixes the caller's source location:
    ``<file>:<line>: expected <expected>, got <actual>``."""
    if expected != actual:
        frame = sys._getframe(1)
        where = f"{Path(frame.f_code.co_filename).name}:{frame.f_lineno}"
        raise AssertionError(f"{where}: expected {expected!r}, got {actual!r}")


def wait_for(fn, seconds=15, what="condition"):
    deadline = time.monotonic() + seconds
    last = None
    while time.monotonic() < deadline:
        try:
            value = fn()
            if value:
                return value
        except (OSError, httpc.HTTPException, AssertionError) as e:
            last = e
        time.sleep(0.05)
    raise AssertionError(f"timed out waiting for {what}: {last!r}")


def http(port, method, path, host, body=None, key=None, headers=None, timeout=20, raw=False):
    """One request to 127.0.0.1:port with an explicit Host. Returns (status, headers, parsed body)."""
    conn = httpc.HTTPConnection("127.0.0.1", port, timeout=timeout)
    h = {"Host": host}
    if key:
        h["Authorization"] = f"Bearer {key}"
    data = None
    if body is not None:
        if isinstance(body, (bytes, bytearray)):
            data = bytes(body)
        else:
            data = json.dumps(body).encode()
            h["Content-Type"] = "application/json"
    h.update(headers or {})
    try:
        try:
            conn.request(method, path, data, h)
        except BrokenPipeError:
            # Early rejection can close the upload while sendall is still running.
            # Require a complete HTTP error response and never replay the request.
            r = conn.getresponse()
            if r.status < 400:
                raise
        else:
            r = conn.getresponse()
        payload = r.read()
        hdrs = {k.lower(): v for k, v in r.getheaders()}
        if raw:
            return r.status, hdrs, payload
        try:
            return r.status, hdrs, json.loads(payload)
        except ValueError:
            return r.status, hdrs, payload.decode(errors="replace")
    finally:
        conn.close()


def pocketbase_rejected_auth(status, body):
    """True for PocketBase's own answer to an unrecognised `Authorization` header.

    Since PocketBase 0.42.0 a global middleware answers 401 to any such token on
    every route, in PocketBase's JSON shape (never the gateway's `error` envelope),
    so it proves the request reached the app's PocketBase and nothing of ours.
    """
    return (status == 401 and isinstance(body, dict) and "error" not in body
            and body.get("message") == "Missing or invalid authentication.")


def code(body):
    return body["error"]["code"] if isinstance(body, dict) and "error" in body else None


def pids_by_cmdline(match):
    """PIDs whose argv contains every byte-string in `match`."""
    found = []
    for p in Path("/proc").iterdir():
        if not p.name.isdecimal():
            continue
        try:
            args = (p / "cmdline").read_bytes().split(b"\0")
        except OSError:
            continue
        if all(any(m in a for a in args) for m in match):
            found.append(int(p.name))
    return found


def worker_pid(port):
    pids = pids_by_cmdline([str(POCKETBASE).encode(), f"--http=127.0.0.1:{port}".encode()])
    return pids[0] if pids else None


def children(pid):
    out = set()
    for path in Path(f"/proc/{pid}/task").glob("*/children"):
        try:
            out.update(map(int, path.read_text().split()))
        except FileNotFoundError:
            pass
    return sorted(out)


def rss_kib(pid):
    for line in Path(f"/proc/{pid}/status").read_text().splitlines():
        if line.startswith("VmRSS:"):
            return int(line.split()[1])


def pss_kib(pid):
    """Proportional set size, or None where the kernel/container does not expose smaps_rollup."""
    try:
        for line in Path(f"/proc/{pid}/smaps_rollup").read_text().splitlines():
            if line.startswith("Pss:"):
                return int(line.split()[1])
    except OSError:
        return None


class Gateway:
    """The real gateway binary on a temp data dir."""

    binary = GATEWAY

    def __init__(self, data, port=None, mgmt_port=None, env=None, bootstrap=BOOTSTRAP, mgmt_host=MGMT_HOST, log=None):
        self.data = Path(data)
        self.port = port or free_port()
        self.mgmt_port = mgmt_port
        self.mgmt_host = mgmt_host
        self.bootstrap = bootstrap
        self.extra_env = env or {}
        self.proc = None
        self.log = log or (self.data.parent / f"{self.data.name}-gateway.log")

    def environ(self):
        e = {
            "PATH": "/usr/bin:/bin",
            env_name("DATA_DIR"): str(self.data),
            env_name("LISTEN"): f"127.0.0.1:{self.port}",
            env_name("MANAGEMENT_HOST"): self.mgmt_host,
        }
        if self.mgmt_port:
            e[env_name("MANAGEMENT_LISTEN")] = f"127.0.0.1:{self.mgmt_port}"
        if self.bootstrap:
            e[env_name("BOOTSTRAP_KEY")] = self.bootstrap
        e.update(self.extra_env)
        return e

    def start(self, expect_failure=False):
        self.data.mkdir(parents=True, exist_ok=True)
        logf = open(self.log, "ab")
        self.proc = subprocess.Popen([str(self.binary)], env=self.environ(), stdout=logf, stderr=logf, stdin=subprocess.DEVNULL)
        logf.close()
        if expect_failure:
            try:
                self.proc.wait(timeout=15)
            except subprocess.TimeoutExpired:
                self.stop()
                raise AssertionError("gateway should have refused to start")
            return self.proc.returncode, self.log_tail()

        def ready():
            if self.proc.poll() is not None:
                raise RuntimeError(f"gateway exited {self.proc.returncode}: {self.log_tail()}")
            http(self.port, "GET", "/api/v1/info", self.mgmt_host if not self.mgmt_port else "unknown.example.test", timeout=2)
            return True

        try:
            wait_for(ready, 20, "gateway ready")
        except BaseException:
            self.stop()
            raise
        return self

    def log_tail(self, n=6000):
        try:
            return self.log.read_text(errors="replace")[-n:]
        except OSError:
            return ""

    def stop(self, sig=signal.SIGTERM, timeout=20):
        if self.proc and self.proc.poll() is None:
            self.proc.send_signal(sig)
            try:
                self.proc.wait(timeout=timeout)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()
        return self.proc.returncode if self.proc else None

    def kill(self):
        return self.stop(signal.SIGKILL, 5)

    # -- management API

    def api(self, method, path, body=None, key=BOOTSTRAP, headers=None, port=None):
        return http(port or self.mgmt_port or self.port, method, path, self.mgmt_host, body, key, headers)

    def host(self, hostname, method="GET", path="/", **kw):
        return http(self.port, method, path, hostname, **kw)

    def create_app(self, app_id, hostname=None, mode=None, email="admin@example.test", password=SUPERUSER_PASSWORD):
        body = {"id": app_id, "superuser": {"email": email, "password": password}}
        if hostname:
            body["hostname"] = hostname
        if mode:
            body["mode"] = mode
        s, _, b = self.api("POST", "/api/v1/apps", body)
        assert s == 201, (s, b)
        return b

    def upload(self, app_id, data, key=BOOTSTRAP):
        return http(self.mgmt_port or self.port, "POST", f"/api/v1/apps/{app_id}/releases", self.mgmt_host, data, key,
                    {"Content-Type": "application/zip"}, timeout=60)

    def activate(self, app_id, version, key=BOOTSTRAP):
        return http(self.mgmt_port or self.port, "PUT", f"/api/v1/apps/{app_id}/active", self.mgmt_host,
                    {"version": version}, key, timeout=70)

    def set_vars(self, app_id, variables, key=BOOTSTRAP):
        return http(self.mgmt_port or self.port, "PATCH", f"/api/v1/apps/{app_id}/variables", self.mgmt_host,
                    {"variables": variables}, key, timeout=70)

    def db(self):
        c = sqlite3.connect(self.data / NAMES["PLATFORM_DB_FILE"], timeout=10)
        c.row_factory = sqlite3.Row
        return c

    def app_port(self, app_id):
        with self.db() as c:
            return c.execute("SELECT port FROM apps WHERE id = ?", (app_id,)).fetchone()[0]


def tree_hash(root):
    """D8, independently of the gateway: sha256sum lines of every regular file, sorted by path bytes."""
    lines = []
    for p in Path(root).rglob("*"):
        if p.is_file():
            rel = unicodedata.normalize("NFC", p.relative_to(root).as_posix())
            lines.append((rel.encode(), f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {rel}\n"))
    return "sha256:" + hashlib.sha256("".join(l for _, l in sorted(lines)).encode()).hexdigest()


def zip_release(fixture, overrides=None, compression=zipfile.ZIP_DEFLATED):
    """ZIP a fixture tree in memory (tests zip at run time, D8); `overrides` maps path -> bytes/str or None."""
    root = FIXTURES / fixture
    files = {p.relative_to(root).as_posix(): p.read_bytes() for p in sorted(root.rglob("*")) if p.is_file()}
    for k, v in (overrides or {}).items():
        if v is None:
            files.pop(k, None)
        else:
            files[k] = v.encode() if isinstance(v, str) else v
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w", compression) as z:
        for name, data in files.items():
            z.writestr(name, data)
    return buf.getvalue()


def _seed_row(c, app_id, version, root):
    manifest = json.dumps({"version": version, "pocketbase": "0.43.1"})
    size = sum(p.stat().st_size for p in Path(root).rglob("*") if p.is_file())
    c.execute(
        "INSERT OR REPLACE INTO releases(app_id,version,content_hash,size_bytes,manifest,uploaded_at) VALUES(?,?,?,?,?,'2026-01-01T00:00:00Z')",
        (app_id, version, tree_hash(root), size, manifest),
    )


def seed_release(data, app_id, version, fixture="basic"):
    """Test-only: place a native release tree and its row directly, and mark it active.

    Used where the gateway suites need many deployed apps quickly; the release suite uses
    the real upload and activation API. The gateway must be stopped while this runs.
    """
    dest = Path(data) / "apps" / app_id / "releases" / version
    if dest.exists():
        shutil.rmtree(dest)
    shutil.copytree(FIXTURES / fixture, dest)
    c = sqlite3.connect(Path(data) / NAMES["PLATFORM_DB_FILE"], timeout=10)
    with c:
        _seed_row(c, app_id, version, dest)
        c.execute("UPDATE apps SET lifecycle='deployed', active_version=? WHERE id=?", (version, app_id))
    c.close()


def seed_dormant_app(data, app_id, host, port, version="1"):
    """Test-only: a deployed app row and tree without PocketBase provisioning (never woken)."""
    root = Path(data) / "apps" / app_id
    for sub in ("pb_data", "tmp", "logs"):
        (root / sub).mkdir(parents=True, exist_ok=True)
    shutil.copytree(FIXTURES / "basic", root / "releases" / version)
    c = sqlite3.connect(Path(data) / NAMES["PLATFORM_DB_FILE"], timeout=10)
    with c:
        c.execute(
            "INSERT INTO apps(id,hostname,port,lifecycle,health,active_version,created_at) VALUES(?,?,?,'deployed','unknown',?,'2026-01-01T00:00:00Z')",
            (app_id, host, port, version),
        )
        for name, value in (("PLATFORM_HOSTNAME", host), ("PLATFORM_MODE", "on-demand")):
            c.execute("INSERT INTO app_variables(app_id,name,value,secret,updated_at) VALUES(?,?,?,0,'2026-01-01T00:00:00Z')", (app_id, name, value))
        _seed_row(c, app_id, version, root / "releases" / version)
    c.close()


class Workdir:
    """A fresh directory under the writable test root, removed afterwards."""

    def __enter__(self):
        TMP_ROOT.mkdir(parents=True, exist_ok=True)
        self.dir = Path(tempfile.mkdtemp(prefix="e2e-", dir=TMP_ROOT))
        return self.dir

    def __exit__(self, *exc):
        shutil.rmtree(self.dir, ignore_errors=True)


def pb_request(port, path, method="GET", body=None, token=None, expected=200, host=None):
    """Direct request to a PocketBase on 127.0.0.1:port."""
    s, _, b = http(port, method, path, host or f"127.0.0.1:{port}", body, headers={"Authorization": token} if token else None)
    assert s == expected, (method, path, s, b)
    return b


def sse_event(response):
    name, data = None, []
    while True:
        line = response.readline(65536)
        if not line:
            raise RuntimeError("SSE closed")
        if line in (b"\n", b"\r\n"):
            if data:
                return name, json.loads(b"\n".join(data))
        elif line.startswith(b"event:"):
            name = line[6:].strip().decode()
        elif line.startswith(b"data:"):
            data.append(line[5:].strip())
