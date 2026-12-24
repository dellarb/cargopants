"""D108 opt-in managed mail, end to end with a real gateway, real stock PocketBase workers and a
disposable TLS SMTP sink. Nothing leaves the container: the sink and every client are loopback.

The sink stands in for the one authenticated TLS upstream. Real PocketBase sends its own OTP
email through the relay; the test also drives the relay directly with smtplib where it needs a
failure the app cannot produce (a forged sender, a revoked credential).
"""
import base64
import json
import os
import smtplib
import socket
import ssl
import threading
import time
import unittest
from email import message_from_string
from pathlib import Path

from harness import BOOTSTRAP, LATEST, SUPERUSER_PASSWORD, Gateway, Workdir, wait_for, zip_release

FIX = Path("/opt/tests/fixtures/mail")
BASE = "apps.example.test"
HOST_FROM = "host-mail@example.org"
UP_USER, UP_PASS = "upstream-user", "upstream-secret-e2e-marker"
RELAY = ("127.0.0.1", 2525)
PROBE = """
routerAdd("GET", "/api/test/smtp", (e) => {
    const s = $app.settings();
    return e.json(200, {enabled: s.smtp.enabled, host: s.smtp.host, port: s.smtp.port,
        username: s.smtp.username, password: s.smtp.password, tls: s.smtp.tls,
        authMethod: s.smtp.authMethod, senderName: s.meta.senderName, senderAddress: s.meta.senderAddress});
});
"""


class Sink:
    """A minimal STARTTLS + AUTH SMTP server that records what it accepts."""

    def __init__(self):
        self.port = None
        self.messages = []
        self.logins = []
        self.refuse = None  # e.g. "554 5.7.1 nope": the answer to DATA
        self._sock = None
        self._ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        self._ctx.load_cert_chain(FIX / "sink.pem", FIX / "sink.key.pem")

    def start(self):
        s = socket.socket()
        s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        s.bind(("127.0.0.1", self.port or 0))
        s.listen(8)
        self.port = s.getsockname()[1]
        self._sock = s
        threading.Thread(target=self._accept, args=(s,), daemon=True).start()

    def stop(self):
        if self._sock:
            try:
                self._sock.shutdown(socket.SHUT_RDWR)  # wakes accept(); close alone keeps listening
            except OSError:
                pass
            self._sock.close()
            self._sock = None

    def _accept(self, s):
        while True:
            try:
                conn, _ = s.accept()
            except OSError:
                return
            threading.Thread(target=self._serve, args=(conn,), daemon=True).start()

    def _serve(self, conn):
        f = conn.makefile("rwb", buffering=0)
        tls = False

        def send(line):
            f.write(line.encode() + b"\r\n")

        def read():
            return f.readline().decode(errors="replace").rstrip("\r\n")

        try:
            send("220 sink ESMTP")
            frm, rcpts, authed = None, [], False
            while True:
                line = read()
                cmd = line.upper()
                if not line:
                    return
                if cmd.startswith("EHLO"):
                    send("250-sink")
                    send("250 AUTH PLAIN LOGIN" if tls else "250 STARTTLS")
                elif cmd == "STARTTLS":
                    send("220 go")
                    conn = self._ctx.wrap_socket(conn, server_side=True)
                    f = conn.makefile("rwb", buffering=0)
                    tls = True
                elif cmd.startswith("AUTH PLAIN"):
                    arg = line[10:].strip() or (send("334 ") or read())
                    _, user, pw = base64.b64decode(arg).decode().split("\0")
                    authed = self._login(user, pw, send)
                elif cmd.startswith("AUTH LOGIN"):
                    send("334 VXNlcm5hbWU6")
                    user = base64.b64decode(read()).decode()
                    send("334 UGFzc3dvcmQ6")
                    pw = base64.b64decode(read()).decode()
                    authed = self._login(user, pw, send)
                elif cmd.startswith("MAIL FROM"):
                    if not authed:
                        send("530 authentication required")
                        continue
                    frm, rcpts = line[10:].strip(), []
                    send("250 ok")
                elif cmd.startswith("RCPT TO"):
                    rcpts.append(line[8:].strip())
                    send("250 ok")
                elif cmd == "DATA":
                    send("354 go")
                    data = b""
                    while not data.endswith(b"\r\n.\r\n"):
                        data += f.readline()
                    if self.refuse:
                        send(self.refuse)
                    else:
                        self.messages.append({"from": frm, "to": rcpts, "data": data[:-5].decode(errors="replace")})
                        send("250 accepted")
                elif cmd == "RSET" or cmd == "NOOP":
                    send("250 ok")
                elif cmd == "QUIT":
                    send("221 bye")
                    return
                else:
                    send("502 unsupported")
        except (OSError, ssl.SSLError, ValueError):
            pass
        finally:
            conn.close()

    def _login(self, user, pw, send):
        self.logins.append((user, pw))
        if (user, pw) == (UP_USER, UP_PASS):
            send("235 ok")
            return True
        send("535 bad credentials")
        return False


def relay_send(user, password, mail_from, to, message):
    """One submission straight to the private relay. Returns None or the SMTP error code."""
    s = smtplib.SMTP(*RELAY, timeout=30)
    try:
        s.ehlo()
        try:
            s.login(user, password)
        except smtplib.SMTPAuthenticationError as e:
            return e.smtp_code
        try:
            s.sendmail(mail_from, [to], message)
        except smtplib.SMTPResponseException as e:
            return e.smtp_code
        except smtplib.SMTPRecipientsRefused as e:
            return next(iter(e.recipients.values()))[0]
        return None
    finally:
        s.close()


class ManagedMail(unittest.TestCase):
    def pb(self, gw, app, method, path, body=None, token=None, expect=200):
        s, _, b = gw.host(f"{app}.{BASE}", method, path, body=body,
                          headers={"Authorization": token} if token else None)
        self.assertEqual(s, expect, (method, path, b))
        return b

    def token(self, gw, app):
        return self.pb(gw, app, "POST", "/api/collections/_superusers/auth-with-password",
                       {"identity": "admin@example.test", "password": SUPERUSER_PASSWORD})["token"]

    def deploy(self, gw, app):
        gw.create_app(app)
        self.assertEqual(gw.set_vars(app, {"PLATFORM_ADMIN_UI": {"value": "on"}})[0], 200)
        release = zip_release("phase4", {"pb_migrations/.keep": None, "pb_hooks/mailprobe.pb.js": PROBE,
                                         "manifest.json": json.dumps({"version": "1", "pocketbase": LATEST})})
        s, _, b = gw.upload(app, release)
        self.assertEqual(s, 201, b)
        s, _, b = gw.activate(app, "1")
        self.assertEqual(s, 200, b)

    def probe(self, gw, app):
        return self.pb(gw, app, "GET", "/api/test/smtp")

    def fetch(self, gw, app, url):
        return self.pb(gw, app, "GET", "/api/test/fetch?url=" + url)

    def mail(self, gw, app, body=None, expect=200):
        s, _, b = gw.api("PUT" if body is not None else "GET", f"/api/v1/apps/{app}/mail", body)
        self.assertEqual(s, expect, b)
        return b

    def test_managed_mail(self):
        sink = Sink()
        sink.start()
        self.addCleanup(sink.stop)
        root = Workdir().__enter__()
        self.addCleanup(lambda: Workdir.__exit__(type("W", (), {"dir": root})(), None, None, None))
        gw = Gateway(root / "data", env={"SSL_CERT_FILE": str(FIX / "ca.pem")}).start()
        self.addCleanup(gw.stop)
        self.assertEqual(gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})[0], 200)

        # Off by default: no account, no listener, nothing changed for any app.
        s, _, b = gw.api("GET", "/api/v1/host/mail")
        self.assertEqual((s, b["configured"], b["password_set"]), (200, False, False))
        with self.assertRaises(OSError):
            socket.create_connection(RELAY, timeout=2).close()
        self.deploy(gw, "alpha")
        self.deploy(gw, "beta")
        beta_before = self.probe(gw, "beta")
        self.assertEqual(self.mail(gw, "alpha")["use_host_mail"], False)
        s, _, b = gw.api("PUT", "/api/v1/apps/alpha/mail", {"use_host_mail": True})
        self.assertEqual((s, b["error"]["code"]), (409, "mail_not_configured"))

        # alpha has its own mail settings; host mail replaces them.
        own = {"smtp": {"enabled": True, "host": "own.example", "port": 25, "username": "own-user",
                        "password": "own-secret", "tls": False, "authMethod": "PLAIN"},
               "meta": {"senderName": "Own Sender", "senderAddress": "own@example.org"}}
        self.pb(gw, "alpha", "PATCH", "/api/settings", own, self.token(gw, "alpha"))
        self.assertEqual(self.probe(gw, "alpha")["host"], "own.example")

        # Host account: validated, secret never returned.
        s, _, b = gw.api("PATCH", "/api/v1/host/mail", {"host": "127.0.0.1", "port": RELAY[1], "username": "u",
                                                        "password": "p", "from": HOST_FROM})
        self.assertEqual(s, 422, b)  # the relay may not be its own upstream
        account = {"host": "127.0.0.1", "port": sink.port, "username": UP_USER,
                   "password": UP_PASS, "from": HOST_FROM}
        s, _, b = gw.api("PATCH", "/api/v1/host/mail", account)
        self.assertEqual((s, b["configured"], b["password_set"]), (200, True, True), b)
        self.assertNotIn(UP_PASS, json.dumps(b))
        self.assertNotIn(UP_PASS, json.dumps(gw.api("GET", "/api/v1/host/mail")[2]))
        s, _, b = gw.api("POST", "/api/v1/host/mail/test", {"to": "operator@example.net"})
        self.assertEqual((s, b), (200, {"sent": True}))
        self.assertEqual([(m["from"], m["to"]) for m in sink.messages],
                         [(f"<{HOST_FROM}>", ["<operator@example.net>"])])
        self.assertRegex(sink.messages[0]["data"], r"(?m)^From: <?host-mail@example\.org>?\s*$")
        self.assertEqual(gw.api("PATCH", "/api/v1/host/mail", account)[0], 200)

        # D134: email alerts use this account and need only recipients.
        s, _, b = gw.api("PATCH", "/api/v1/host/notifications", {"email": {"to": ["ops@example.net", "two@example.net"]}})
        self.assertEqual((s, b["email"]), (200, {"to": ["ops@example.net", "two@example.net"]}), b)
        self.assertEqual(gw.api("POST", "/api/v1/host/notifications/test", {"channel": "email"})[2]["delivered"], True)
        self.assertEqual(gw.upload("beta", zip_release("notes-broken-hook"))[0], 201)
        s, _, b = gw.activate("beta", "3.0.0-broken-hook")
        self.assertEqual((s, b["error"]["code"]), (422, "activation_failed"), b)
        wait_for(lambda: any("Deployment failed: beta" in m["data"] for m in sink.messages), 20, "alert email")
        alert = sink.messages[-1]
        self.assertEqual((alert["from"], sorted(alert["to"])),
                         (f"<{HOST_FROM}>", ["<ops@example.net>", "<two@example.net>"]))
        self.assertRegex(alert["data"], r"(?m)^Message-ID: <[0-9a-f]+@example\.org>\s*$")
        body = message_from_string(alert["data"]).get_payload(decode=True).decode()
        self.assertRegex(body, r"\AVersion 3\.0\.0-broken-hook didn't start\. The previous version is running again\."
                               r"\r?\n\d{4}-\d\d-\d\d \d\d:\d\d UTC\s*\Z")
        self.assertEqual(gw.api("PATCH", "/api/v1/host/notifications", {"email": None})[0], 200)

        # Opt in: stock PocketBase settings now name the relay; the host From is read-only.
        mail = self.mail(gw, "alpha", {"use_host_mail": True, "sender_name": "Alpha Mail"})
        self.assertEqual((mail["use_host_mail"], mail["host_from"], mail["sender_name"]),
                         (True, HOST_FROM, "Alpha Mail"))
        used = self.probe(gw, "alpha")
        self.assertEqual((used["host"], used["port"], used["username"], used["enabled"], used["tls"]),
                         ("127.0.0.1", 2525, "alpha", True, False))
        self.assertNotEqual(used["password"], "own-secret")
        self.assertEqual((used["senderName"], used["senderAddress"]), ("Alpha Mail", HOST_FROM))
        credential = used["password"]
        self.assertNotIn(UP_PASS, json.dumps(used))
        self.assertNotEqual(credential, "")
        self.assertEqual(self.probe(gw, "beta"), beta_before)  # independent apps are untouched

        # Stock PocketBase sends its own OTP email, with egress off, through the relay.
        token = self.token(gw, "alpha")
        self.pb(gw, "alpha", "PATCH", "/api/collections/users", {"otp": {"enabled": True, "duration": 300, "length": 6}}, token)
        self.pb(gw, "alpha", "POST", "/api/collections/users/records",
                {"email": "member@example.net", "password": "member-password-1", "passwordConfirm": "member-password-1"})
        before = len(sink.messages)
        self.pb(gw, "alpha", "POST", "/api/collections/users/request-otp", {"email": "member@example.net"})
        wait_for(lambda: len(sink.messages) > before, 20, "OTP at the upstream")
        otp = sink.messages[-1]
        self.assertEqual((otp["from"], otp["to"]), (f"<{HOST_FROM}>", ["<member@example.net>"]))
        self.assertRegex(otp["data"], r'(?m)^From: "?Alpha Mail"? <host-mail@example\.org>\s*$')
        self.assertEqual(sink.logins[-1], (UP_USER, UP_PASS))

        # Egress stays off: only the relay's one address opens, for this app only.
        denied = self.fetch(gw, "alpha", f"http://127.0.0.1:{gw.port}/")
        self.assertIn("error", denied, denied)
        relay_probe = self.fetch(gw, "alpha", "http://127.0.0.1:2525/")
        self.assertNotIn("permission denied", json.dumps(relay_probe).lower(), relay_probe)
        beta_probe = self.fetch(gw, "beta", "http://127.0.0.1:2525/")
        self.assertIn("permission denied", json.dumps(beta_probe).lower(), beta_probe)

        # The relay enforces the host sender, header and envelope, and the stored sender name.
        forged = ('From: "Mallory" <ceo@evil.example>\r\nSender: x@evil.example\r\nTo: member@example.net\r\n'
                  'Subject: forged\r\n\r\nbody\r\n')
        before = len(sink.messages)
        self.assertIsNone(relay_send("alpha", credential, "ceo@evil.example", "member@example.net", forged))
        sent = sink.messages[before]
        self.assertEqual(sent["from"], f"<{HOST_FROM}>")
        self.assertIn(f"From: Alpha Mail <{HOST_FROM}>", sent["data"])
        self.assertNotIn("Mallory", sent["data"])
        self.assertNotIn("evil.example", sent["data"])
        # An ungranted app, a wrong secret and another app's name cannot relay.
        for user, secret in (("beta", credential), ("alpha", "wrong"), ("alpha", ""), ("nobody", credential)):
            self.assertIn(relay_send(user, secret, HOST_FROM, "x@example.net", forged), (500, 535), (user, secret))

        # Upstream trouble is visible and nothing is acknowledged early.
        count = len(sink.messages)
        sink.refuse = "451 4.3.0 try later"
        self.assertEqual(relay_send("alpha", credential, HOST_FROM, "x@example.net", forged), 451)
        sink.refuse = "554 5.7.1 rejected"
        self.assertEqual(relay_send("alpha", credential, HOST_FROM, "x@example.net", forged), 554)
        sink.refuse = None
        sink.stop()
        self.assertEqual(relay_send("alpha", credential, HOST_FROM, "x@example.net", forged), 451)
        # PocketBase's own settings "test email" is synchronous and shows the failure.
        s, _, b = gw.host(f"alpha.{BASE}", "POST", "/api/settings/test/email", body={"email": "member@example.net", "template": "verification"},
                          headers={"Authorization": self.token(gw, "alpha")})
        self.assertEqual(s, 400, b)
        s, _, b = gw.api("POST", "/api/v1/host/mail/test", {"to": "operator@example.net"})
        self.assertEqual((s, b["error"]["code"]), (503, "mail_upstream_failed"), b)
        self.assertEqual(len(sink.messages), count)
        sink.start()
        self.assertIsNone(relay_send("alpha", credential, HOST_FROM, "x@example.net", forged))

        # Switching off revokes the credential and the broker grant, and disables PocketBase's SMTP.
        self.mail(gw, "alpha", {"use_host_mail": False})
        off = self.probe(gw, "alpha")
        self.assertEqual((off["enabled"], off["host"], off["password"]), (False, "", ""))
        self.assertEqual(relay_send("alpha", credential, HOST_FROM, "x@example.net", forged), 535)
        self.assertIn("permission denied", json.dumps(self.fetch(gw, "alpha", "http://127.0.0.1:2525/")).lower())

        # A new opt-in gets a new credential; deleting the app removes it again.
        self.mail(gw, "alpha", {"use_host_mail": True})
        again = self.probe(gw, "alpha")["password"]
        self.assertNotIn(again, ("", credential))
        self.assertEqual(relay_send("alpha", again, HOST_FROM, "x@example.net", forged), None)
        # D110: removing managed access ends host mail (credential revoked, SMTP cleared) but
        # never a human's own SMTP settings, and host mail cannot be turned on while it is off.
        self.deploy(gw, "gamma")
        self.pb(gw, "gamma", "PATCH", "/api/settings", own, self.token(gw, "gamma"))
        s, _, b = gw.api("PUT", "/api/v1/apps/gamma/managed-access", {"enabled": False})
        self.assertEqual((s, b["managed_access"]), (200, False), b)
        kept = self.probe(gw, "gamma")
        self.assertEqual((kept["enabled"], kept["host"], kept["password"]), (True, "own.example", "own-secret"))
        s, _, b = gw.api("PUT", "/api/v1/apps/alpha/managed-access", {"enabled": False})
        self.assertEqual((s, b["managed_access"]), (200, False), b)
        gone = self.probe(gw, "alpha")
        self.assertEqual((gone["enabled"], gone["host"], gone["password"]), (False, "", ""))
        self.assertEqual(relay_send("alpha", again, HOST_FROM, "x@example.net", forged), 535)
        self.assertEqual(self.mail(gw, "alpha")["use_host_mail"], False)
        s, _, b = gw.api("PUT", "/api/v1/apps/alpha/mail", {"use_host_mail": True})
        self.assertEqual((s, b["error"]["code"]), (409, "managed_access_disabled"))
        s, _, b = gw.api("DELETE", "/api/v1/apps/alpha?confirm=alpha")
        self.assertIn(s, (200, 204), b)
        self.assertEqual(relay_send("alpha", again, HOST_FROM, "x@example.net", forged), 535)
        self.assertEqual(self.probe(gw, "beta"), beta_before)
        self.assertNotIn(UP_PASS, gw.log_tail(200000))


if __name__ == "__main__":
    unittest.main()
