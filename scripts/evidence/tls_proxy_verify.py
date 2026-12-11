"""Real TLS reverse-proxy verification for Phase 3 (synthetic data only, local only).

Vanilla Caddy in front of the gateway's ordinary HTTP listener:
  * `reverse_proxy` with NO `header_up`/`header` directives of any kind: the proxy's
    default behaviour passes the original Host through and appends X-Forwarded-For.
  * A real TLS handshake: Caddy's local CA issues a leaf for the app and management
    hostnames; the client pins that CA explicitly.
  * No proxy-specific app URL, no forced HTTPS, no trusted-proxy setting for the
    ordinary flow. Trusted proxies are configured only to prove the original-IP case.

Checks: ordinary HTTPS and app traffic work, the management host keeps its
separation, the native dashboard is off by default
on the app host, and with an explicit trusted proxy an allow-list sees the ORIGINAL
client IP while a spoofed header from an untrusted peer never is.
"""
import http.client as httpc
import io
import json
import os
import pty
import select
import signal
import socket
import ssl
import subprocess
import sys
import tempfile
import time
import zipfile
from pathlib import Path

sys.path.insert(0, "/opt/tests/e2e")
from harness import (BOOTSTRAP, MGMT_HOST, NAMES, SUPERUSER_PASSWORD, Gateway,  # noqa: E402
                     http, wait_for)

BASE = "apps.example.test"
APP = "notes"
HOST = f"{APP}.{BASE}"
RESTORED = f"portable.{BASE}"
CADDY = os.environ.get("CADDY_BIN", "/tmp/tlsproxy/caddy")


def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    p = s.getsockname()[1]
    s.close()
    return p


def tls(port, method, path, host, body=None, token=None, headers=None, ca=None, timeout=20,
        sni=None, source_address=None, raw_response=False):
    """One HTTPS request. Like a real client (browser, curl, NPM), SNI carries the hostname."""
    ctx = ssl.create_default_context(cafile=ca)
    if sni is not None:
        orig = ctx.wrap_socket
        def wrap(sock, **kw):
            kw["server_hostname"] = sni
            return orig(sock, **kw)
        ctx.wrap_socket = wrap
    conn = httpc.HTTPSConnection("127.0.0.1", port, context=ctx, timeout=timeout,
                                 source_address=source_address)
    h = {"Host": host}
    if token:
        h["Authorization"] = f"Bearer {token}" if not token.lower().startswith("bearer ") else token
    data = None
    if isinstance(body, bytes):
        data = body
    elif body is not None:
        data = json.dumps(body).encode()
        h["Content-Type"] = "application/json"
    h.update(headers or {})
    conn.request(method, path, body=data, headers=h)
    r = conn.getresponse()
    raw = r.read()
    conn.close()
    if raw_response:
        return r.status, dict(r.getheaders()), raw
    try:
        parsed = json.loads(raw) if raw else None
    except ValueError:
        parsed = raw.decode("utf-8", "replace")
    return r.status, dict(r.getheaders()), parsed


def caddyfile(port, http_port):
    return f"""{{
	admin off
	debug
	local_certs
	pki {{
		ca local {{
			name "Phase 3 test CA"
		}}
	}}
}}

https://{HOST}:{port} {{
	reverse_proxy 127.0.0.1:{http_port}
}}

https://{RESTORED}:{port} {{
	reverse_proxy 127.0.0.1:{http_port}
}}

https://{MGMT_HOST}:{port} {{
	reverse_proxy 127.0.0.1:{http_port}
}}
"""


def stock_age_decrypt(binary, source, passphrase):
    """Give stock age a controlling TTY, keeping decrypted values in memory."""
    reader, writer = os.pipe()
    pid, terminal = pty.fork()
    if pid == 0:
        os.close(reader)
        os.dup2(writer, 1)
        os.close(writer)
        os.execv(binary, [binary, "--decrypt", str(source)])
    os.close(writer)
    try:
        prompt = b""
        until = time.monotonic() + 10
        while b"passphrase" not in prompt.lower():
            assert select.select([terminal], [], [], max(0, until - time.monotonic()))[0], "age prompt timed out"
            prompt += os.read(terminal, 1024)
        os.write(terminal, passphrase.encode() + b"\n")
        plain = b""
        until = time.monotonic() + 15
        while True:
            assert select.select([reader], [], [], max(0, until - time.monotonic()))[0], "age decrypt timed out"
            chunk = os.read(reader, 16384)
            if not chunk:
                break
            plain += chunk
        _, status = os.waitpid(pid, 0)
        pid = None
        assert status == 0, status
        return json.loads(plain)
    finally:
        os.close(reader)
        os.close(terminal)
        if pid is not None:
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            os.waitpid(pid, 0)


def verify_portability(gw, port, ca, root, results):
    from test_phase5 import EXPORT, FORWARDED, IMPORT, PASSPHRASE, RECORDS, SECRET, import_body
    s, _, b = gw.set_vars(APP, {"NOTES_SECRET": {"value": SECRET, "secret": True}})
    assert s == 200, (s, b)
    def management(method, path, body=None, headers=None, **kw):
        return tls(port, method, path, MGMT_HOST, ca=ca, sni=MGMT_HOST, token=BOOTSTRAP, body=body,
                   headers={**FORWARDED, **(headers or {})}, **kw)
    s, _, archive = management("POST", EXPORT, {"passphrase": PASSPHRASE}, raw_response=True)
    assert s == 200 and archive.startswith(b"PK"), s
    results["export_over_tls"] = (s, len(archive))
    age = os.environ.get("AGE_BIN")
    if age:
        variables = root / "variables.age"
        with zipfile.ZipFile(io.BytesIO(archive)) as z:
            variables.write_bytes(z.read("variables.age"))
        payload = stock_age_decrypt(age, variables, PASSPHRASE)
        assert {"name": "NOTES_SECRET", "secret": True, "value": SECRET} in payload
        results["stock_age_decrypt"] = True
    body, media = import_body(archive, id="portable", hostname=RESTORED)
    s, _, app = management("POST", IMPORT, body, headers={"Content-Type": media})
    assert s == 201 and app["state"]["lifecycle"] == "undeployed", (s, app)
    results["import_over_tls"] = s
    s, _, b = management("PUT", "/api/v1/apps/portable/active", {"version": "1.0.0"})
    assert s == 200, (s, b)
    s, _, listing = tls(port, "GET", RECORDS, RESTORED, ca=ca, sni=RESTORED, headers=FORWARDED)
    assert s == 200 and {r["title"] for r in listing["items"]} >= {"over real TLS"}, (s, listing)
    s, _, b = tls(port, "POST", RECORDS, RESTORED, ca=ca, sni=RESTORED,
                  body={"title": "restored over real TLS"}, headers=FORWARDED)
    assert s == 200 and b["title"] == "restored over real TLS", (s, b)
    s, _, _ = tls(port, "POST", "/api/collections/_superusers/auth-with-password", RESTORED,
                  ca=ca, sni=RESTORED, body={"identity": "admin@example.test", "password": SUPERUSER_PASSWORD})
    assert s == 403, s
    s, _, b = management("PATCH", "/api/v1/apps/portable/variables", {
        "variables": {"PLATFORM_ADMIN_UI": {"value": "on"}},
    })
    assert s == 200, (s, b)
    s, _, auth = tls(port, "POST", "/api/collections/_superusers/auth-with-password", RESTORED,
                     ca=ca, sni=RESTORED, body={"identity": "admin@example.test", "password": SUPERUSER_PASSWORD},
                     headers=FORWARDED)
    assert s == 200 and auth.get("token"), s
    results["restored_native_auth_and_crud_over_tls"] = s


def main():
    root = Path(tempfile.mkdtemp(dir=os.environ.get("TLS_WORK", "/tmp/tlsproxy/work"), prefix="run-"))
    data = root / "data"
    http_port = free_port()
    tls_port = free_port()
    gw = Gateway(data, port=http_port)
    caddy = None
    gw.start()
    results = {}
    try:
        gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})
        gw.create_app(APP)
        # Real upload + activation of a stock PocketBase release through the management API.
        from harness import zip_release
        gw.set_vars(APP, {"NOTES_GREETING": {"value": "hello over TLS"}})
        s, _, b = gw.upload(APP, zip_release("notes-v1"))
        assert s == 201, (s, b)
        s, _, b = gw.activate(APP, "1.0.0")
        assert s in (200, 201), (s, b)
        gw.stop()

        # Vanilla Caddy: local CA, real TLS, plain reverse_proxy.
        cfg = root / "Caddyfile"
        cfg.write_text(caddyfile(tls_port, http_port))
        caddy_env = dict(os.environ, XDG_DATA_HOME=str(root / "caddy-data"),
                         XDG_CONFIG_HOME=str(root / "caddy-config"))
        with open(root / "caddy.log", "wb") as log:
            caddy = subprocess.Popen([CADDY, "run", "--config", str(cfg), "--adapter", "caddyfile"],
                                     env=caddy_env, stdout=log, stderr=subprocess.STDOUT)
        gw.start()
        ca = root / "caddy-data" / "caddy" / "pki" / "authorities" / "local" / "root.crt"

        def tls_ready():
            return ca.exists() and tls(tls_port, "GET", "/api/v1/info", MGMT_HOST,
                                       ca=ca, sni=MGMT_HOST)[0] == 200

        wait_for(tls_ready, 30, "caddy serving TLS")

        # 1. Ordinary HTTPS through vanilla Caddy, no special URL and no forwarded-HTTPS flag.
        s, h, page = tls(tls_port, "GET", "/", HOST, ca=ca, sni=HOST)
        results["app_root_https"] = (s, "notes v1" in page)
        assert s == 200 and "notes v1" in page, (s, page)  # the fixture's static frontend

        # 2. The fixture's public notes collection accepts a create and read back over TLS.
        s, _, rec = tls(tls_port, "POST", "/api/collections/notes/records", HOST, ca=ca, sni=HOST,
                        body={"title": "over real TLS"})
        assert s == 200, (s, rec)
        s, _, items = tls(tls_port, "GET", "/api/collections/notes/records", HOST, ca=ca, sni=HOST)
        results["app_crud_over_tls"] = (s, [i["title"] for i in items["items"]])
        assert s == 200 and items["items"][0]["title"] == "over real TLS", (s, items)
        s, _, health = tls(tls_port, "GET", "/api/health", HOST, ca=ca, sni=HOST)
        results["app_health"] = s
        assert s == 200, (s, health)

        # 3. The dashboard is off by default on the app host, over TLS too, and ordinary auth
        #    is untouched by that policy.
        blocked = []
        for path in ("/_/", "/api/settings", "/api/collections", "/api/collections/_superusers/auth-with-password"):
            s, _, b = tls(tls_port, "GET", path, HOST, ca=ca, sni=HOST)
            blocked.append((path, s, (b or {}).get("error", {}).get("code") if isinstance(b, dict) else b))
        results["dashboard_off_by_default"] = blocked
        assert all(s == 403 for _, s, _ in blocked), blocked

        # 3b. Native PocketBase superuser authentication over TLS works when the app enables the
        #     dashboard, and is PocketBase's own auth (a wrong password is refused by PocketBase).
        gw.set_vars(APP, {"PLATFORM_ADMIN_UI": {"value": "on"}})
        s, _, page = tls(tls_port, "GET", "/_/", HOST, ca=ca, sni=HOST)
        results["dashboard_on_over_tls"] = (s, "PocketBase" in str(page))
        assert s == 200, (s, page)
        s, _, bad = tls(tls_port, "POST", "/api/collections/_superusers/auth-with-password", HOST,
                        ca=ca, sni=HOST, body={"identity": "admin@example.test", "password": "wrong-password-123"})
        results["native_auth_rejects_bad_password"] = (s, bad.get("status"))
        assert s == 400, (s, bad)
        s, _, auth = tls(tls_port, "POST", "/api/collections/_superusers/auth-with-password", HOST,
                         ca=ca, sni=HOST, body={"identity": "admin@example.test", "password": SUPERUSER_PASSWORD})
        results["native_auth_over_tls"] = s
        assert s == 200, (s, auth)
        su = auth["token"]
        s, _, settings = tls(tls_port, "GET", "/api/settings", HOST, ca=ca, sni=HOST, token=su)
        results["native_settings_with_superuser_token"] = s
        assert s == 200, (s, settings)
        s, _, b = tls(tls_port, "PATCH", "/api/settings", HOST, ca=ca, sni=HOST, token=su,
                      body={"batch": {"enabled": True, "maxRequests": 10, "timeout": 5}})
        assert s == 200, (s, b)
        batch = {"requests": [{"method": "POST", "url": "/api/collections/notes/records",
                               "body": {"title": "batch over real TLS"}}]}
        s, _, b = tls(tls_port, "POST", "/api/batch", HOST, ca=ca, sni=HOST, token=su, body=batch)
        results["superuser_batch_allowed"] = s
        assert s == 200 and b[0]["status"] == 200, (s, b)
        gw.set_vars(APP, {"PLATFORM_ADMIN_UI": {"value": "off"}})
        s, _, b = tls(tls_port, "GET", "/api/settings", HOST, ca=ca, sni=HOST, token=su)
        results["native_off_again_with_same_token"] = (s, (b or {}).get("error", {}).get("code"))
        assert s == 403, (s, b)
        s, _, b = tls(tls_port, "POST", "/api/batch", HOST, ca=ca, sni=HOST, token=su, body=batch)
        results["superuser_batch_blocked"] = s
        assert s == 403 and b["error"]["code"] == "admin_ui_blocked", (s, b)
        s, _, b = tls(tls_port, "POST", "/api/batch", HOST, ca=ca, sni=HOST, body=batch)
        results["ordinary_batch_allowed"] = s
        assert s == 200 and b[0]["body"]["title"] == "batch over real TLS", (s, b)
        # App traffic (unaffected by the dashboard policy) still works.
        s, _, items = tls(tls_port, "GET", "/api/collections/notes/records", HOST, ca=ca, sni=HOST)
        assert s == 200 and items["items"], (s, items)

        # 4. Management host stays dedicated, also through the proxy.
        s, _, b = tls(tls_port, "GET", "/api/v1/apps", MGMT_HOST, token=BOOTSTRAP, ca=ca, sni=MGMT_HOST)
        results["management_via_proxy"] = (s, (b or {}).get("error") or list((b or {}).keys()))
        assert s == 200, (s, b)
        # Management auth headers are not honoured on an app host: the request is just an app
        # request (here the fixture's static homepage), never a management answer.
        s, _, b = tls(tls_port, "GET", "/api/v1/apps", HOST, token=BOOTSTRAP, ca=ca, sni=HOST)
        results["management_not_on_app_host"] = (s, str(b)[:60] if isinstance(b, str) else (b or {}).get("error"))
        assert s == 200 and isinstance(b, str) and "notes v1" in b, (s, b)
        # The management host does not serve app data or the native dashboard either.
        s, _, b = tls(tls_port, "GET", "/api/collections/notes/records", MGMT_HOST, ca=ca, sni=MGMT_HOST)
        results["app_data_not_on_management"] = (s, (b or {}).get("error", {}).get("code") if isinstance(b, dict) else str(b)[:60])
        assert s != 200, (s, b)
        s, _, b = tls(tls_port, "GET", "/_/", MGMT_HOST, ca=ca, sni=MGMT_HOST)
        results["native_routes_not_on_management"] = (s, (b or {}).get("error", {}).get("code") if isinstance(b, dict) else str(b)[:60])
        assert s == 404, (s, b)

        # 5. Use distinct local addresses for the browser and Caddy's gateway connection.
        browser = ("127.0.0.2", 0)
        gw.set_vars(APP, {"PLATFORM_ADMIN_UI": {"value": "127.0.0.2/32"}})
        s, _, b = tls(tls_port, "GET", "/_/", HOST, ca=ca, sni=HOST, source_address=browser)
        results["original_client_without_proxy_trust"] = s
        assert s == 403, (s, b)
        gw.stop()
        gw.extra_env = {f"{NAMES['ENV_PREFIX']}_TRUSTED_PROXIES": "127.0.0.1/32"}
        gw.start()
        s, _, b = tls(tls_port, "GET", "/_/", HOST, ca=ca, sni=HOST, source_address=browser)
        results["allow_list_via_trusted_proxy"] = s
        assert s == 200, (s, b)
        gw.set_vars(APP, {"PLATFORM_ADMIN_UI": {"value": "203.0.113.0/24"}})
        s, _, b = tls(tls_port, "GET", "/_/", HOST, ca=ca, sni=HOST)
        results["allow_list_rejects_real_ip"] = s
        assert s == 403, (s, b)
        # A spoofed client header for a trusted chain cannot beat the rightmost entry Caddy set.
        s, _, b = tls(tls_port, "GET", "/_/", HOST, ca=ca, sni=HOST, headers={"X-Forwarded-For": "203.0.113.9"})
        results["spoofed_header_through_proxy"] = s
        assert s == 403, (s, b)
        # Without a trusted proxy the same client cannot reach the dashboard at all.
        gw.stop()
        gw.extra_env = {}
        gw.start()
        s, _, b = tls(tls_port, "GET", "/_/", HOST, ca=ca, sni=HOST, headers={"X-Forwarded-For": "203.0.113.9"})
        results["untrusted_proxy_header_ignored"] = s
        assert s == 403, (s, b)
        gw.set_vars(APP, {"PLATFORM_ADMIN_UI": {"value": "127.0.0.0/8"}})
        s, _, b = tls(tls_port, "GET", "/_/", HOST, ca=ca, sni=HOST)
        results["direct_peer_used_when_no_trust"] = s
        assert s == 200, (s, b)
        # The management API still works over TLS after the restart, and the app still serves.
        s, _, b = tls(tls_port, "GET", "/api/v1/apps", MGMT_HOST, token=BOOTSTRAP, ca=ca, sni=MGMT_HOST)
        assert s == 200, (s, b)
        s, _, b = tls(tls_port, "GET", "/api/collections/notes/records", HOST, ca=ca, sni=HOST)
        results["app_after_restart_over_tls"] = (s, len(b["items"]))
        assert s == 200, (s, b)

        # 6. The same paths over plain HTTP on the gateway's ordinary listener keep working
        #    when the proxy talks to it (this is what reverse_proxy sends).
        s, _, b = http(http_port, "GET", "/api/health", HOST)
        results["plain_http_listener"] = s
        assert s == 200, (s, b)
        if os.environ.get("VERIFY_PORTABILITY") == "1":
            verify_portability(gw, tls_port, ca, root, results)
    finally:
        try:
            if caddy is not None:
                caddy.terminate()
                caddy.wait(timeout=10)
        finally:
            gw.stop()
    print(json.dumps(results, indent=2, default=str))
    print("TLS PROXY VERIFICATION: PASS")
    print("RUN DIR:", root)


if __name__ == "__main__":
    main()
