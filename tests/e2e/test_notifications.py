"""Host notifications (D41) over real HTTP with local fake destinations only.

The gateway runs in this container and delivers to a loopback HTTP capture
server in this test process. Real events are triggered the honest way: failed
activations (broken fixtures), the host storage floor crossing, and a killed
worker. No message ever leaves the container. Email: test_mail.py.
"""
import json
import os
import signal
import threading
import time
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from harness import (BOOTSTRAP, Gateway, Workdir, code, wait_for, worker_pid,
                     zip_release)

BASE = "apps.example.test"
TOKEN = "123456789:AAe2eSyntheticTokenForNotifications1"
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


class Notifications(unittest.TestCase):
    def test_delivery_cooldown_toggle_failure_isolation_and_no_leaks(self):
        http_mock = CaptureHTTP()
        self.addCleanup(http_mock.close)
        with Workdir() as root:
            gw = Gateway(root).start()
            try:
                self._run(gw, http_mock)
            finally:
                gw.stop()

    def _run(self, gw, http_mock):
        def settings(patch):
            s, _, b = gw.api("PATCH", "/api/v1/host/notifications", patch)
            self.assertEqual(s, 200, b)
            return b

        def test_channel(channel):
            s, _, b = gw.api("POST", "/api/v1/host/notifications/test", {"channel": channel})
            self.assertEqual(s, 200, b)
            return b

        def alerts(event, app=None):
            sent = [json.loads(c["body"]) for c in http_mock.captured if c["path"] == "/hook"]
            return [a for a in sent if a["event"] == event and (app is None or a["app"] == app)]

        def fail_deploy(app, fixture):
            self.assertEqual(gw.upload(app, zip_release(fixture))[0], 201)
            s, _, b = gw.activate(app, "3.0.0-" + fixture.removeprefix("notes-"))
            self.assertEqual((s, code(b)), (422, "activation_failed"), b)

        def notify(app, value):
            s, _, b = gw.set_vars(app, {"PLATFORM_NOTIFY": {"value": value}})
            self.assertEqual(s, 200, b)

        self.assertEqual(
            gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})[0], 200)
        for app in ("notes", "third"):
            gw.create_app(app)
            s, _, b = gw.set_vars(app, {"NOTES_GREETING": {"value": "notification hello"},
                                        "PLATFORM_MODE": {"value": "always-on"}})
            self.assertEqual(s, 200, b)
            self.assertEqual(gw.upload(app, zip_release("notes-v1"))[0], 201)
            s, _, b = gw.activate(app, "1.0.0")
            self.assertEqual(s, 200, b)

        # Telegram cannot be reached from this container: it is the channel that always fails.
        hook = f"http://127.0.0.1:{http_mock.port}/hook"
        b = settings({"webhook": {"url": hook, "headers": {"Authorization": HEADER}},
                      "telegram": {"bot_token": TOKEN, "chat_id": "-42"}})
        for marker in (TOKEN, HEADER):
            self.assertNotIn(marker, json.dumps(b), "PATCH response leaked a credential")
        self.assertEqual(test_channel("webhook")["delivered"], True)
        self.assertEqual(alerts("test")[0]["title"], "Test notification")
        b = test_channel("telegram")
        self.assertEqual(b["delivered"], False)
        self.assertNotIn(TOKEN, json.dumps(b))

        # A real failed deployment reads as agreed (D134).
        fail_deploy("notes", "notes-broken-hook")
        wait_for(lambda: alerts("app.activation_failed", "notes"), 20, "activation failure webhook")
        alert = alerts("app.activation_failed", "notes")[0]
        self.assertEqual((alert["title"], alert["message"]), (
            "Deployment failed: notes",
            "Version 3.0.0-broken-hook didn't start. The previous version is running again."))
        self.assertRegex(alert["text"], r"\A.+\n.+\n\d{4}-\d\d-\d\d \d\d:\d\d UTC\Z")
        headers = [c for c in http_mock.captured if c["path"] == "/hook"][-1]["headers"]
        self.assertEqual({k.lower(): v for k, v in headers.items()}["authorization"], HEADER)

        # Cooldown: a second failure of the same app delivers nothing new, though a crash does.
        fail_deploy("notes", "notes-broken-migration")
        os.kill(wait_for(lambda: worker_pid(gw.app_port("third")), 20, "third worker"), signal.SIGKILL)
        wait_for(lambda: alerts("app.crashed", "third"), 20, "crash webhook")
        self.assertEqual(alerts("app.crashed", "third")[0]["title"], "App crashed: third")
        self.assertEqual(len(alerts("app.activation_failed", "notes")), 1, "cooldown")

        # The failing channel is logged for the app, and never held the other one back.
        def failure_logged():
            s, _, b = gw.api("GET", "/api/v1/apps/third/logs?source=lifecycle")
            return any(e.get("fields", {}).get("event") == "notification.delivery_failed"
                       for e in b.get("entries", []))
        wait_for(failure_logged, 40, "sanitised delivery-failure log entry")

        # Per-app toggle. The host's own alert is not subject to it.
        gw.create_app("other")
        for app in ("notes", "other"):
            notify(app, "off")
        fail_deploy("other", "notes-broken-hook")
        s, _, b = gw.api("PATCH", "/api/v1/host/settings", {"storage_floor_bytes": 1 << 49})
        self.assertEqual(s, 200, b)
        wait_for(lambda: alerts("host.storage_floor_crossed"), 30, "low disk alert")
        self.assertIsNone(alerts("host.storage_floor_crossed")[0]["app"])
        self.assertEqual(alerts("app.activation_failed", "other"), [], "toggle off suppresses")
        s, _, b = gw.api("PATCH", "/api/v1/host/settings", {"storage_floor_bytes": 1 << 20})
        self.assertEqual(s, 200, b)
        wait_for(lambda: not gw.api("GET", "/api/v1/host/status")[2]["below_floor"],
                 30, "floor recovered")
        notify("other", "on")
        fail_deploy("other", "notes-broken-migration")
        wait_for(lambda: alerts("app.activation_failed", "other"), 20, "toggle on delivers")

        # A stalled receiver is given up on.
        settings({"webhook": {"url": f"http://127.0.0.1:{http_mock.port}/stall"}})
        started = time.monotonic()
        self.assertEqual(test_channel("webhook")["delivered"], False)
        self.assertLess(time.monotonic() - started, 25)

        # Nothing secret reached the gateway log or the app lifecycle logs.
        s, _, b = gw.api("GET", "/api/v1/apps/third/logs?source=lifecycle")
        for marker in (TOKEN, HEADER):
            self.assertNotIn(marker, gw.log_tail(40000), "credential leaked into gateway stderr")
            self.assertNotIn(marker, json.dumps(b))

    def test_routine_events_and_changes_are_logged_and_not_sent(self):
        """D134: creating, changing, deploying and deleting an app, and its keys, raise no alert.
        The host log has them, app updates included, with names and never values."""
        http_mock = CaptureHTTP()
        self.addCleanup(http_mock.close)
        with Workdir() as root:
            gw = Gateway(root).start()
            try:
                self.assertEqual(
                    gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})[0], 200)
                s, _, b = gw.api("PATCH", "/api/v1/host/notifications", {
                    "webhook": {"url": f"http://127.0.0.1:{http_mock.port}/hook"}})
                self.assertEqual(s, 200, b)
                gw.create_app("gran")
                s, _, b = gw.api("POST", "/api/v1/keys", {
                    "name": "gran deployer", "scope": {"type": "app", "app": "gran"}})
                self.assertEqual(s, 201, b)
                token = b["token"]
                s, _, b = gw.set_vars("gran", {"NOTES_GREETING": {"value": "granular hello"}})
                self.assertEqual(s, 200, b)
                self.assertEqual(gw.upload("gran", zip_release("notes-v1"))[0], 201)
                s, _, b = gw.activate("gran", "1.0.0")
                self.assertEqual(s, 200, b)
                s, _, b = gw.api("DELETE", "/api/v1/apps/gran?confirm=gran")
                self.assertEqual(s, 200, b)

                def entries():
                    s, _, b = gw.api("GET", "/api/v1/host/logs?limit=200")
                    self.assertEqual(s, 200, b)
                    return [e["fields"] for e in b["entries"]]
                wait_for(lambda: any(f.get("event") == "host.app_deleted" for f in entries()),
                         20, "deletion in the host log")
                logged = entries()
                events = {f.get("event") for f in logged}
                self.assertLessEqual({"host.app_created", "host.app_updated", "host.app_deleted",
                                      "host.key_created"}, events)
                updated = next(f for f in logged if f.get("event") == "host.app_updated")
                self.assertEqual((updated["app_id"], updated["variables"]), ("gran", ["NOTES_GREETING"]))
                for secret in (token, "granular hello"):
                    self.assertNotIn(secret, json.dumps(logged))
                s, _, b = gw.api("GET", "/api/v1/host/notifications")
                counters = b["delivery"]
                self.assertEqual((counters["delivered"], counters["failed"], counters["dropped"]),
                                 (0, 0, 0), counters)
                self.assertEqual(http_mock.captured, [])
            finally:
                gw.stop()


if __name__ == "__main__":
    unittest.main()
