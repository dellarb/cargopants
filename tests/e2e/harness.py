"""Stdlib-only helpers for the container e2e tests: processes, HTTP, the platform DB.

Synthetic data only. Everything runs inside the test image under the ordinary Docker
restrictions (read-only rootfs, no network, default seccomp, no-new-privileges) with the
production Compose capability set: the harness starts as root like the image entry point, so
every gateway it starts bootstraps and drops to 10001 with only the supervisor capabilities
(D49), and direct launcher tests run workers as per-app identities.
"""
import ctypes
import errno
import fcntl
import http.client as httpc
import select
import struct
import threading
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
# D137: the test image carries every catalogue runtime, `<version>/pocketbase`, to seed each
# gateway's cache (no network here). POCKETBASE is the default (newest) runtime;
# POCKETBASE_ANY matches a worker of any runtime, cached or seed, in an argv.
ARCH = {"aarch64": "arm64", "x86_64": "amd64"}[os.uname().machine]
RUNTIME_DIR = Path("/opt/seed/runtimes") / ARCH
RUNTIMES = sorted((p.name for p in RUNTIME_DIR.iterdir() if (p / "pocketbase").is_file()),
                  key=lambda v: tuple(int(x) for x in v.split(".")))
LATEST = RUNTIMES[-1]
POCKETBASE = RUNTIME_DIR / LATEST / "pocketbase"
POCKETBASE_ANY = f"/runtimes/{ARCH}/".encode()


def runtime(version):
    return RUNTIME_DIR / version / "pocketbase"

FIXTURES = Path("/opt/tests/fixtures/apps")
TMP_ROOT = Path(os.environ.get("E2E_TMP", "/data"))
PASSWORD = "synthetic-password-123456"
SUPERUSER_PASSWORD = "synthetic-superuser-pw-98765"


def _names():
    out = subprocess.run([str(GATEWAY), "names"], check=True, capture_output=True, text=True).stdout
    return dict(line.split("=", 1) for line in out.splitlines())


NAMES = _names()
LAUNCHER = BIN / NAMES["LAUNCHER_NAME"]
MGMT_HOST = "manage.example.test"
BOOTSTRAP = "bootstrap-key-for-tests-0123456789-abcdef"
GATEWAY_UID = 10001
APP_ID_MIN = 30000


def _landlock_abi():
    try:
        return int(subprocess.run([str(LAUNCHER), "--abi"], capture_output=True, text=True, timeout=10).stdout)
    except (OSError, ValueError, subprocess.TimeoutExpired):
        return 0


LANDLOCK_ABI = _landlock_abi()
# The launcher's LANDLOCK argument for direct launcher tests; the gateway decides its own
# from ISOLATION (E2E_ISOLATION selects the mode for every gateway a test starts).
LANDLOCK = "on" if LANDLOCK_ABI >= 6 and os.environ.get("E2E_ISOLATION") != "standard" else "off"
ISOLATION = os.environ.get("E2E_ISOLATION")


def env_name(suffix):
    """D116: operator variables are bare, unprefixed names (the function stays so
    tests keep naming the variable they mean)."""
    return suffix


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
    Every supported runtime is 0.42 or newer (D148).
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
    pids = pids_by_cmdline([POCKETBASE_ANY, f"--http=127.0.0.1:{port}".encode()])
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


def private_kib(pid):
    """Resident memory that is the process's own (heap, stacks), without its mapped files."""
    for line in Path(f"/proc/{pid}/status").read_text().splitlines():
        if line.startswith("RssAnon:"):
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

    def __init__(self, data, port=None, mgmt_port=None, env=None, bootstrap=BOOTSTRAP, mgmt_host=MGMT_HOST, log=None,
                 seed=True):
        self.data = Path(data)
        self.seed = seed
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
        }
        if self.mgmt_host:
            e[env_name("MANAGEMENT_HOST")] = self.mgmt_host
        if self.mgmt_port:
            e[env_name("MANAGEMENT_LISTEN")] = f"127.0.0.1:{self.mgmt_port}"
        if self.bootstrap:
            e[env_name("MANAGEMENT_KEY")] = self.bootstrap
        if ISOLATION:
            e[env_name("ISOLATION")] = ISOLATION
        e.update(self.extra_env)
        return e

    def start(self, expect_failure=False):
        self.data.mkdir(parents=True, exist_ok=True)
        hand_to_gateway(self.data)
        if self.seed:
            self.seed_runtimes()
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

    def runtime(self, version):
        """Where this gateway caches one runtime (D137)."""
        return self.data.resolve() / "runtimes" / ARCH / version / "pocketbase"

    def seed_runtimes(self):
        """Put every catalogue runtime in the cache: one copy per filesystem, hard-linked."""
        for version in RUNTIMES:
            target = self.runtime(version)
            if target.exists():
                continue
            shared = TMP_ROOT / ".runtime-seed" / version
            if not shared.exists():
                shared.parent.mkdir(mode=0o711, parents=True, exist_ok=True)
                shared.parent.chmod(0o711)
                shutil.copyfile(runtime(version), shared)
                shared.chmod(0o755)
            for parent in (target.parents[2], target.parents[1], target.parent):
                parent.mkdir(exist_ok=True)
                parent.chmod(0o755)
            try:
                os.link(shared, target)
            except OSError as e:
                if e.errno != errno.EXDEV:
                    raise
                shutil.copy(shared, target)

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
        body = {"id": app_id}
        if email is not None:  # None: no named superuser, only the platform-managed one
            body["superuser"] = {"email": email, "password": password}
        if hostname:
            body["hostnames"] = [hostname]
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
    manifest = json.dumps({"version": version, "pocketbase": LATEST})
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
            "INSERT INTO apps(id,hostname,port,lifecycle,health,active_version,created_at,pocketbase) VALUES(?,?,?,'deployed','unknown',?,'2026-01-01T00:00:00Z',?)",
            (app_id, host, port, version, LATEST),
        )
        for name, value in (("PLATFORM_MODE", "on-demand"),):
            c.execute("INSERT INTO app_variables(app_id,name,value,secret,updated_at) VALUES(?,?,?,0,'2026-01-01T00:00:00Z')", (app_id, name, value))
        _seed_row(c, app_id, version, root / "releases" / version)
    c.close()


def hand_to_gateway(data):
    """What an operator's data directory looks like: owned by the runtime user. The harness
    runs as root, so anything it seeded directly (rows, trees) is handed over first; the
    gateway's own startup then applies the per-app layout (D49)."""
    if os.geteuid() != 0:
        return
    for p in [Path(data), *Path(data).rglob("*")]:
        try:
            if p.lstat().st_uid == 0:
                os.lchown(p, GATEWAY_UID, GATEWAY_UID)
        except FileNotFoundError:
            pass


def app_layout(app, uid, release="release"):
    """The D49 per-app layout for a hand-built app tree (direct launcher tests): the app root
    is gateway:app 0710, pb_data and tmp belong to the app identity, the release stays
    read-only for it."""
    os.chown(app, GATEWAY_UID, uid)
    os.chmod(app, 0o710)
    for d in ("pb_data", "tmp"):
        for p in [app / d, *(app / d).rglob("*")]:
            os.lchown(p, uid, uid)
        os.chmod(app / d, 0o700)
    rel = app / release
    if rel.exists():
        for p in [rel, *rel.rglob("*")]:
            os.lchown(p, GATEWAY_UID, GATEWAY_UID)
            if not p.is_symlink():
                os.chmod(p, 0o755 if p.is_dir() else 0o644)


def as_app(uid):
    """preexec_fn: become app identity `uid` with no supplementary groups, as the gateway does."""
    def drop():
        os.setgroups([])
        os.setresgid(uid, uid, uid)
        os.setresuid(uid, uid, uid)
    return drop


_libc = ctypes.CDLL(None, use_errno=True)
NOTIF_RECV, NOTIF_SEND, NOTIF_ID_VALID, NOTIF_ADDFD = 0xC0502100, 0xC0182101, 0x40082102, 0x40182103
SYS_BIND = {"x86_64": 49, "aarch64": 200}[os.uname().machine]
SYS_CONNECT = {"x86_64": 42, "aarch64": 203}[os.uname().machine]


class TestBroker:
    """The gateway's socket-broker role for direct launcher tests (D35/D49), via the same
    ioctls: binds are allowed only on TCP 127.0.0.1:<port> (answered with our own bound
    socket injected over the worker's descriptor); connects are refused. The thread takes the
    worker's file-system identity to read the call, as the gateway's broker does."""

    def __init__(self, listener, uid, port):
        self.listener, self.uid, self.port = listener, uid, port
        self.done = threading.Event()
        self.binds, self.refused = [], []
        self.thread = threading.Thread(target=self.run, daemon=True)
        self.thread.start()

    def run(self):
        _libc.setfsgid(self.uid)
        _libc.setfsuid(self.uid)
        p = select.poll()
        p.register(self.listener, select.POLLIN)
        while not self.done.is_set():
            for _, ev in p.poll(200):
                if ev & select.POLLIN:
                    buf = bytearray(80)
                    try:
                        fcntl.ioctl(self.listener, NOTIF_RECV, buf, True)
                    except OSError:
                        continue
                    self.handle(buf)
                elif ev & (select.POLLHUP | select.POLLERR):
                    return

    def answer(self, nid, err):
        try:
            fcntl.ioctl(self.listener, NOTIF_SEND, struct.pack("QqiI", nid, 0, -err, 0))
        except OSError:
            pass

    def handle(self, buf):
        nid, pid, _flags, nr, _arch, _ip = struct.unpack_from("QIIiIQ", buf, 0)
        args = struct.unpack_from("6Q", buf, 32)
        addr = None
        try:
            with open(f"/proc/{pid}/mem", "rb", buffering=0) as mem:
                mem.seek(args[1])
                raw = mem.read(min(args[2], 128))
            family, port = struct.unpack_from("=H", raw, 0)[0], struct.unpack_from("!H", raw, 2)[0]
            proto = os.getxattr(f"/proc/{pid}/fd/{args[0]}", "system.sockprotoname").rstrip(b"\0")
            if family == socket.AF_INET:
                addr = (proto, socket.inet_ntoa(raw[4:8]), port)
            elif family == socket.AF_INET6:
                addr = (proto, socket.inet_ntop(socket.AF_INET6, raw[8:24]), port)
        except OSError:
            pass
        try:
            fcntl.ioctl(self.listener, NOTIF_ID_VALID, struct.pack("Q", nid))
        except OSError:
            return
        if nr == SYS_BIND and addr == (b"TCP", "127.0.0.1", self.port):
            s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
            s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            s.setblocking(False)
            s.bind(("127.0.0.1", self.port))
            try:
                fcntl.ioctl(self.listener, NOTIF_ADDFD, struct.pack("QIIII", nid, 1, s.fileno(), args[0], os.O_CLOEXEC))
            except OSError:
                s.close()
                return
            s.close()
            self.binds.append(addr)
            self.answer(nid, 0)
        else:
            self.refused.append((nr, addr))
            self.answer(nid, errno.EACCES)

    def stop(self):
        self.done.set()


def process_metadata(path):
    """Read a synthetic worker's proc entry using its filesystem credentials."""
    uid = path.parent.stat().st_uid
    gid = _libc.setfsgid(uid)
    old = _libc.setfsuid(uid)
    try:
        return path.read_bytes()
    finally:
        _libc.setfsuid(old)
        _libc.setfsgid(gid)


def launch(cmd, uid, port=0, block=None, **kw):
    """Start the launcher as app identity `uid` with a socket broker on fd 3, like the gateway.
    Returns (process, broker); broker is None if the launcher never handed over a listener."""
    ours, theirs = socket.socketpair()
    drop = as_app(uid)

    def pre():
        drop()
        os.dup2(theirs.fileno(), 3)
    proc = subprocess.Popen(cmd, close_fds=False, preexec_fn=pre, **kw)
    theirs.close()
    # The launcher consumes the variable block before handing over the listener.
    if block is not None:
        proc.stdin.write(block)
        proc.stdin.close()
    ours.settimeout(15)
    broker = None
    try:
        _, fds, _, _ = socket.recv_fds(ours, 1, 1)
        if fds:
            broker = TestBroker(fds[0], uid, port)
    except (OSError, socket.timeout):
        pass
    ours.close()
    return proc, broker


class Workdir:
    """A fresh directory under the writable test root, removed afterwards. Mode 0711 like
    every ancestor of a data directory: app identities must be able to traverse it (D49)."""

    def __enter__(self):
        TMP_ROOT.mkdir(parents=True, exist_ok=True)
        self.dir = Path(tempfile.mkdtemp(prefix="e2e-", dir=TMP_ROOT))
        os.chmod(self.dir, 0o711)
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
