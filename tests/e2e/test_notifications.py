"""Phase 6 notifications (D41) over real HTTP with local fake destinations only.

The gateway runs in this container and delivers to loopback mocks served
by this test process (an HTTP capture server and a hand-rolled SMTP
server speaking plaintext `tls: "none"`). Real events are triggered the
honest way: failed activations (broken fixtures), the host storage floor
crossing, and a killed worker. No message ever leaves the container.
"""
import json
import os
import signal
import socket
import threading
import time
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from harness import (BOOTSTRAP, Gateway, Workdir, code, wait_for, worker_pid,
                     zip_release)

BASE = "apps.example.test"
TOKEN = "123456789:AAe2eSyntheticTokenForNotifications1"
PASS = "e2e-smtp-password-marker"
HEADER = "e2e-header-marker-secret"


class CaptureHTTP:
    """Records POSTs; /fail answers 500, /stall sleeps past any client timeout."""

    def __init__(self):
        self.captured = []
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                pass

            def _handle(self):
                length = int(self.headers.get("Content-Length") or 0)
                body = self.rfile.read(length) if length else b""
                outer.captured.append({
                    "method": self.command,
                    "path": self.path,
                    "headers": dict(self.headers),
                    "body": body.decode("utf-8", "replace"),
                })
                if self.path.startswith("/stall"):
                    time.sleep(30)
                    status, payload = 200, b'{"ok":true}'
                elif self.path.startswith("/fail"):
                    status, payload = 500, b'{"ok":false}'
                else:
                    status, payload = 200, b'{"ok":true}'
                try:
                    self.send_response(status)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(payload)))
                    self.end_headers()
                    self.wfile.write(payload)
                except (BrokenPipeError, ConnectionResetError):
                    pass

            do_POST = _handle
            do_GET = _handle

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self.server.server_address[1]
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def close(self):
        self.server.shutdown()
        self.server.server_close()

    def bodies(self, needle):
        return [c for c in self.captured if needle in c["body"] or needle in c["path"]]


class SmtpMock(threading.Thread):
    """Minimal plaintext SMTP server: greeting, EHLO+AUTH LOGIN, MAIL/RCPT/DATA."""

    def __init__(self):
        super().__init__(daemon=True)
        self.sock = socket.socket()
        self.sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.sock.bind(("127.0.0.1", 0))
        self.sock.listen(8)
        self.sock.settimeout(0.5)
        self.port = self.sock.getsockname()[1]
        self.connections = []
        self.stopped = threading.Event()

    def stop(self):
        self.stopped.set()
        self.join(timeout=5)
        self.sock.close()

    def run(self):
        while not self.stopped.is_set():
            try:
                conn, _ = self.sock.accept()
            except socket.timeout:
                continue
            except OSError:
                return
            with conn:
                try:
                    self._conversation(conn)
                except OSError:
                    pass  # client went away mid-conversation; keep serving

    def _conversation(self, conn):
        f = conn.makefile("rb")
        record = {"lines": [], "data": []}
        self.connections.append(record)

        def send(text):
            conn.sendall((text + "\r\n").encode())

        send("220 mock ESMTP")
        in_data = False
        while True:
            raw = f.readline()
            if not raw:
                return
            line = raw.decode("utf-8", "replace").rstrip("\r\n")
            record["lines"].append(line)
            if in_data:
                if line == ".":
                    in_data = False
                    send("250 queued")
                else:
                    record["data"].append(line)
                continue
            upper = line.upper()
            if upper.startswith("EHLO"):
                send("250-AUTH LOGIN PLAIN")
                send("250 OK")
            elif upper == "AUTH LOGIN":
                send("334 VXNlcm5hbWU6")
                user = f.readline().decode("utf-8", "replace").rstrip("\r\n")
                record["lines"].append(user)
                send("334 UGFzc3dvcmQ6")
                pw = f.readline().decode("utf-8", "replace").rstrip("\r\n")
                record["lines"].append(pw)
                send("235 ok")
            elif upper.startswith("DATA"):
                in_data = True
                send("354 go ahead")
            elif upper.startswith("QUIT"):
                send("221 bye")
                return
            else:
                send("250 ok")


class Notifications(unittest.TestCase):
    def test_delivery_cooldown_toggle_failure_isolation_and_no_leaks(self):
        http_mock = CaptureHTTP()
        smtp_mock = SmtpMock()
        smtp_mock.start()
        self.addCleanup(http_mock.close)
        self.addCleanup(smtp_mock.stop)
        with Workdir() as root:
            gw = Gateway(root).start()
            try:
                self._run(gw, http_mock, smtp_mock)
            finally:
                gw.stop()

    def _run(self, gw, http_mock, smtp_mock):
        self.assertEqual(
            gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})[0], 200)
        gw.create_app("notes")
        s, _, b = gw.set_vars("notes", {"NOTES_GREETING": {"value": "notification hello"}})
        self.assertEqual(s, 200, b)
        self.assertEqual(gw.upload("notes", zip_release("notes-v1"))[0], 201)
        s, _, b = gw.activate("notes", "1.0.0")
        self.assertEqual(s, 200, b)

        cfg = {
            "events": ["activation_failed", "crash", "resource_breach", "low_storage"],
            "webhook": {
                "url": f"http://127.0.0.1:{http_mock.port}/alerts-topic",
                "preset": "ntfy",
                "headers": {"Authorization": HEADER},
            },
            "telegram": {
                "bot_token": TOKEN,
                "chat_id": "-42",
                "api_base": f"http://127.0.0.1:{http_mock.port}",
            },
            "smtp": {
                "host": "127.0.0.1", "port": smtp_mock.port,
                "username": "platform@example.test", "password": PASS,
                "from": "platform@example.test", "to": ["ops@example.test"], "tls": "none",
            },
        }
        s, _, b = gw.api("PATCH", "/api/v1/host/notifications", cfg)
        self.assertEqual(s, 200, b)
        text = json.dumps(b)
        for marker in (TOKEN, PASS, HEADER):
            self.assertNotIn(marker, text, "PATCH response leaked a credential")

        def test_channel(channel):
            return gw.api("POST", "/api/v1/host/notifications/test", {"channel": channel})

        # Test endpoint against all three loopback destinations.
        s, _, b = test_channel("webhook")
        self.assertEqual((s, b.get("delivered")), (200, True), b)
        wait_for(lambda: http_mock.bodies("alerts-topic") or http_mock.bodies('"topic"'),
                 15, "ntfy test capture")
        ntfy = [c for c in http_mock.captured if '"topic"' in c["body"]][-1]
        self.assertEqual(ntfy["path"], "/")
        payload = json.loads(ntfy["body"])
        self.assertEqual(payload["topic"], "alerts-topic")
        self.assertIn("test notification", payload["message"])

        s, _, b = test_channel("telegram")
        self.assertEqual((s, b.get("delivered")), (200, True), b)
        wait_for(lambda: http_mock.bodies("/sendMessage"), 15, "telegram test capture")
        tg = http_mock.bodies("/sendMessage")[-1]
        self.assertEqual(tg["path"], f"/bot{TOKEN}/sendMessage")
        self.assertEqual(json.loads(tg["body"])["chat_id"], "-42")
        tg_body = json.loads(tg["body"])
        self.assertEqual(tg_body.get("parse_mode"), "HTML")
        self.assertIn("Test notification", tg_body["text"])
        self.assertNotIn("fields:", tg_body["text"])

        s, _, b = test_channel("smtp")
        self.assertEqual((s, b.get("delivered")), (200, True), b)
        wait_for(lambda: smtp_mock.connections
                 and any("Subject:" in "\n".join(c["data"]) for c in smtp_mock.connections),
                 15, "smtp test capture")
        joined = "\n".join(line for c in smtp_mock.connections for line in c["lines"] + c["data"])
        self.assertIn("MAIL FROM:<platform@example.test>", joined)
        self.assertIn("RCPT TO:<ops@example.test>", joined)
        self.assertIn("test notification", joined)

        # Custom webhook template, delivered on a real failed activation.
        s, _, b = gw.api("PATCH", "/api/v1/host/notifications", {"webhook": {
            "url": f"http://127.0.0.1:{http_mock.port}/hook",
            "preset": "custom",
            "body_template": '{"app":"{{app}}","event":"{{event}}"}',
        }})
        self.assertEqual(s, 200, b)
        self.assertEqual(gw.upload("notes", zip_release("notes-broken-hook"))[0], 201)
        s, _, b = gw.activate("notes", "3.0.0-broken-hook")
        self.assertEqual((s, code(b)), (422, "activation_failed"), b)
        wait_for(lambda: [c for c in http_mock.bodies('"event":"app.activation_failed"')
                          if c["path"] == "/hook"], 20, "activation failure webhook")
        hook = [c for c in http_mock.bodies('"event":"app.activation_failed"')
                if c["path"] == "/hook"][-1]
        self.assertEqual(json.loads(hook["body"])["event"], "app.activation_failed")
        sent_header = next((v for k, v in hook["headers"].items()
                            if k.lower() == "authorization"), None)
        self.assertEqual(sent_header, HEADER,
                         "merged headers survive a preset/template-only patch")
        wait_for(lambda: http_mock.bodies("app.activation_failed"), 20, "telegram activation failure")
        wait_for(lambda: any("app.activation_failed" in "\n".join(c["data"])
                             for c in smtp_mock.connections), 20, "smtp activation failure")

        # Cooldown: a second failure of the same kind+app delivers nothing new.
        activations_before = len(http_mock.bodies('"event":"app.activation_failed"'))
        self.assertEqual(gw.upload("notes", zip_release("notes-broken-migration"))[0], 201)
        s, _, b = gw.activate("notes", "3.0.0-broken-migration")
        self.assertEqual(s, 422, b)
        time.sleep(3)
        self.assertEqual(len(http_mock.bodies('"event":"app.activation_failed"')),
                         activations_before, "cooldown suppresses the repeat")

        # Per-app toggle: other app suppressed while off, delivered when on.
        gw.create_app("other")
        self.assertEqual(gw.upload("other", zip_release("notes-broken-hook"))[0], 201)
        s, _, b = gw.set_vars("other", {"PLATFORM_NOTIFY": {"value": "off"}})
        self.assertEqual(s, 200, b)
        s, _, b = gw.activate("other", "3.0.0-broken-hook")
        self.assertEqual(s, 422, b)
        time.sleep(3)
        self.assertEqual(http_mock.bodies('"app":"other"'), [], "toggle off suppresses")
        s, _, b = gw.set_vars("other", {"PLATFORM_NOTIFY": {"value": "on"}})
        self.assertEqual(s, 200, b)
        self.assertEqual(gw.upload("other", zip_release("notes-broken-migration"))[0], 201)
        s, _, b = gw.activate("other", "3.0.0-broken-migration")
        self.assertEqual(s, 422, b)
        wait_for(lambda: http_mock.bodies('"app":"other"'), 20, "toggle on delivers")

        # Host low-storage event ignores the per-app toggle (notes is off).
        s, _, b = gw.set_vars("notes", {"PLATFORM_NOTIFY": {"value": "off"}})
        self.assertEqual(s, 200, b)
        lows_before = len(http_mock.bodies("host.storage_floor_crossed"))
        s, _, b = gw.api("PATCH", "/api/v1/host/settings", {"storage_floor_bytes": 1 << 49})
        self.assertEqual(s, 200, b)
        wait_for(lambda: len(http_mock.bodies("host.storage_floor_crossed")) > lows_before, 30,
                 "host low-storage delivery despite notes toggle off")
        s, _, b = gw.api("PATCH", "/api/v1/host/settings", {"storage_floor_bytes": 1 << 20})
        self.assertEqual(s, 200, b)
        wait_for(lambda: not gw.api("GET", "/api/v1/host/status")[2]["below_floor"],
                 30, "floor recovered")

        # Failure isolation: dead telegram port + stalled webhook endpoint.
        s, _, b = gw.api("PATCH", "/api/v1/host/notifications",
                         {"telegram": {"chat_id": "-42", "api_base": "http://127.0.0.1:9"}})
        self.assertEqual(s, 200, b)
        s, _, b = test_channel("telegram")
        self.assertEqual((s, b.get("delivered")), (200, False), b)
        self.assertNotIn(TOKEN, b.get("error") or "")
        s, _, b = gw.api("PATCH", "/api/v1/host/notifications", {"webhook": {
            "url": f"http://127.0.0.1:{http_mock.port}/stall", "preset": "custom", "body_template": ""}})
        self.assertEqual(s, 200, b)
        started = time.monotonic()
        s, _, b = test_channel("webhook")
        elapsed = time.monotonic() - started
        self.assertEqual((s, b.get("delivered")), (200, False), b)
        self.assertLess(elapsed, 25, f"stalled test bounded, took {elapsed:.1f}s")

        # A real crash on a fresh app: failing destinations log (sanitized)
        # lifecycle entries; the working SMTP mock still receives the event.
        s, _, b = gw.set_vars("notes", {"PLATFORM_NOTIFY": {"value": "on"}})
        self.assertEqual(s, 200, b)
        gw.create_app("third")
        s, _, b = gw.set_vars("third", {"PLATFORM_MODE": {"value": "always-on"}})
        self.assertEqual(s, 200, b)
        s, _, b = gw.set_vars("third", {"NOTES_GREETING": {"value": "notification hello"}})
        self.assertEqual(s, 200, b)
        self.assertEqual(gw.upload("third", zip_release("notes-v1"))[0], 201)
        s, _, b = gw.activate("third", "1.0.0")
        self.assertEqual(s, 200, b)
        pid = wait_for(lambda: worker_pid(gw.app_port("third")), 20, "third worker running")
        smtp_before = len(smtp_mock.connections)
        os.kill(pid, signal.SIGKILL)

        def failure_logged():
            s, _, b = gw.api("GET", "/api/v1/apps/third/logs?source=lifecycle")
            return any(e.get("fields", {}).get("event") == "notification.delivery_failed"
                       for e in b.get("entries", []))
        wait_for(failure_logged, 40, "sanitized delivery-failure log entry")
        wait_for(lambda: len(smtp_mock.connections) > smtp_before, 20,
                 "healthy channel still received the crash event")

        # Nothing secret reached the gateway log or the app lifecycle logs.
        tail = gw.log_tail(40000)
        for marker in (TOKEN, PASS, HEADER):
            self.assertNotIn(marker, tail, "credential leaked into gateway stderr")
        s, _, b = gw.api("GET", "/api/v1/apps/third/logs?source=lifecycle")
        self.assertNotIn(TOKEN, json.dumps(b))
        self.assertNotIn(PASS, json.dumps(b))


    def test_granular_kinds_reach_loopback_webhook(self):
        """D56 over real HTTP: the structured payloads for app/key/worker
        kinds reach a loopback webhook mock, safely and once each."""
        http_mock = CaptureHTTP()
        self.addCleanup(http_mock.close)
        with Workdir() as root:
            gw = Gateway(root).start()
            try:
                self.assertEqual(
                    gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})[0], 200)
                s, _, b = gw.api("PATCH", "/api/v1/host/notifications", {
                    "events": ["app_created", "app_updated", "app_deployed",
                               "app_deleted", "key_created", "worker_started",
                               "scheduled_wake"],
                    "webhook": {"url": f"http://127.0.0.1:{http_mock.port}/hook",
                                "preset": "custom", "body_template": ""},
                })
                self.assertEqual(s, 200, b)

                def payloads(kind):
                    out = []
                    for c in http_mock.captured:
                        if f'"type":"{kind}"' in c["body"]:
                            out.append(json.loads(c["body"]))
                    return out

                def wait_type(kind):
                    wait_for(lambda: payloads(kind), 20, f"{kind} webhook")
                    return payloads(kind)

                gw.create_app("gran")
                created = wait_type("app_created")
                self.assertEqual(created[0]["event"], "app.created")
                self.assertEqual(created[0]["app"], "gran")
                self.assertEqual(created[0]["fields"]["mode"], "on-demand")
                self.assertEqual(created[0]["fields"]["imported"], False)

                s, _, b = gw.api("POST", "/api/v1/keys", {
                    "name": "gran deployer",
                    "scope": {"type": "app", "app": "gran"}})
                self.assertEqual(s, 201, b)
                token = b["token"]
                keys = wait_type("key_created")
                self.assertEqual(keys[0]["event"], "key.created")
                self.assertEqual(keys[0]["fields"]["key_name"], "gran deployer")
                self.assertEqual(keys[0]["fields"]["scope_type"], "app")
                self.assertEqual(keys[0]["fields"]["app_id"], "gran")
                self.assertNotIn(token, json.dumps(keys))

                s, _, b = gw.set_vars("gran", {"NOTES_GREETING": {"value": "granular hello"}})
                self.assertEqual(s, 200, b)
                updated = [p for p in wait_type("app_updated") if p["app"] == "gran"]
                self.assertEqual(updated[0]["fields"]["variables"], ["NOTES_GREETING"])
                self.assertNotIn("granular hello", json.dumps(updated))

                self.assertEqual(gw.upload("gran", zip_release("notes-v1"))[0], 201)
                s, _, b = gw.activate("gran", "1.0.0")
                self.assertEqual(s, 200, b)
                deployed = wait_type("app_deployed")
                self.assertEqual(deployed[0]["fields"]["version"], "1.0.0")
                started = [p for p in wait_type("worker_started") if p["app"] == "gran"]
                self.assertEqual(started[0]["fields"]["reason"], "activation")
                self.assertEqual(payloads("scheduled_wake"), [],
                                 "an activation start is not a scheduled wake")

                s, _, b = gw.api("DELETE", "/api/v1/apps/gran?confirm=gran")
                self.assertEqual(s, 200, b)
                deleted = wait_type("app_deleted")
                self.assertEqual(deleted[0]["event"], "app.deleted")
                self.assertEqual(deleted[0]["fields"]["keys_removed"], 1)
                joined = "\n".join(c["body"] for c in http_mock.captured)
                self.assertNotIn(token, joined, "key token reached a webhook")
            finally:
                gw.stop()


if __name__ == "__main__":
    unittest.main()
