"""D42 positive and permission regressions using only synthetic local fixtures."""

import io
import json
import os
import signal
import subprocess
import threading
import time
import unittest
import zipfile

from harness import BOOTSTRAP, POCKETBASE, SUPERUSER_PASSWORD, Workdir, children, pocketbase_rejected_auth, free_port, http, wait_for, worker_pid, zip_release
from test_phase5 import BASE, DEST, DEST_BASE, DEST_KEY, HOST, USER, USER_PASSWORD
import test_phase5
from test_phase5 import export, import_app


class DelegatedAdministration(unittest.TestCase):
    # Reuse the same synthetic native users, files and restore fixture as the portability tests.
    gateway = test_phase5.Portability.gateway
    setup_notes = test_phase5.Portability.setup_notes
    assert_content = test_phase5.Portability.assert_content
    content = test_phase5.Portability.content

    def request(self, gw, method, path, status, body=None, key=BOOTSTRAP, app="notes"):
        prefix = f"/api/v1/apps/{app}/pocketbase"
        actual, _, result = gw.api(method, prefix + path, body, key=key)
        self.assertEqual(actual, status, (method, path, result.get("error") if isinstance(result, dict) else None))
        return result

    def key(self, gw, label, **permissions):
        status, _, result = gw.api("POST", "/api/v1/keys", {
            "name": label, "scope": {"type": "app", "app": "notes", "permissions": permissions},
        })
        self.assertEqual(status, 201)
        return result

    def native_superusers(self, port, hostname):
        status, _, auth = http(port, "POST", "/api/collections/_superusers/auth-with-password",
                               hostname, {"identity": "admin@example.test", "password": SUPERUSER_PASSWORD})
        self.assertEqual(status, 200)
        status, _, result = http(port, "GET", "/api/collections/_superusers/records", hostname,
                                 headers={"Authorization": auth["token"]})
        self.assertEqual(status, 200)
        return {record["id"] for record in result["items"]}

    def exercise(self, source, legacy, record, collection, policy):
        route = f"/records/{collection}"
        rid, _ = record
        read = self.key(source, "read", read_records=True)["token"]
        edit = self.key(source, "edit", edit_records=True)["token"]
        users = self.key(source, "users", manage_users=True)["token"]
        admin = self.key(source, "admin", administer_app=True)["token"]
        deploy = self.key(source, "deploy", deploy=True)["token"]
        empty = self.key(source, "empty")["token"]

        for key in (legacy, read, edit, users, admin, deploy, empty):
            self.request(source, "PUT", "/policy", 403, policy, key=key)
            self.request(source, "POST", "/identity/rotate", 403, key=key)
        # D69: Administer is the full grant for this app, so it also reads, edits, manages
        # users and deploys; the policy and identity routes stay host-only.
        for key in (legacy, edit, users, deploy, empty):
            self.request(source, "GET", route, 403, key=key)
        for key in (legacy, read, users, deploy, empty):
            self.request(source, "PATCH", f"{route}/{rid}", 403, {"title": "denied"}, key=key)
        for key in (legacy, read, edit, deploy, empty):
            self.request(source, "GET", "/users", 403, key=key)
        self.request(source, "GET", "/users", 200, key=admin)
        self.request(source, "GET", route, 200, key=admin)
        for key in (legacy, read, edit, users, deploy, empty):
            self.request(source, "GET", "/settings", 403, key=key)
        for key in (read, edit, users, empty):
            self.assertEqual(source.api("GET", "/api/v1/apps/notes/releases", key=key)[0], 403)
        for key in (deploy, legacy, admin):
            self.assertEqual(source.api("GET", "/api/v1/apps/notes/releases", key=key)[0], 200)
        # The four ordinary grants together never reach settings, accounts or superusers.
        ordinary = self.key(source, "ordinary", deploy=True, read_records=True, edit_records=True,
                            manage_users=True)["token"]
        self.request(source, "GET", "/settings", 403, key=ordinary)
        self.request(source, "GET", "/superusers", 403, key=ordinary)
        self.request(source, "POST", "/superusers", 403, {"email": "x@example.test", "password": "synthetic-superuser-pw-1"}, key=ordinary)
        self.request(source, "GET", route, 404, key=read, app="sibling")
        self.request(source, "GET", "/records/pbc_3142635823", 403, key=read)
        self.request(source, "GET", route + "?page=1&expand=attachment", 400, key=read)
        self.request(source, "PATCH", f"{route}/{rid}", 422, {"attachment": "denied"}, key=edit)
        self.assertEqual(self.request(source, "GET", route + "?page=1", 200, key=read)["items"],
                         [{"id": rid, "title": "portable note"}])
        self.request(source, "POST", route, 204, {"title": "new note"}, key=edit)
        listed = self.request(source, "GET", route, 200, key=read)["items"]
        created = next(row["id"] for row in listed if row["title"] == "new note")
        self.request(source, "PATCH", f"{route}/{created}", 204, {"title": "updated"}, key=edit)
        self.assertEqual(self.request(source, "GET", f"{route}/{created}", 200, key=read)["title"], "updated")
        self.request(source, "DELETE", f"{route}/{created}", 204, key=edit)
        self.request(source, "GET", f"{route}/{created}", 404, key=read)

        delegated_password = "phase10-synthetic-user-234"
        delegated = "delegated@example.test"
        self.request(source, "POST", "/users", 204,
                     {"email": delegated, "name": "Test account", "password": delegated_password}, key=users)
        accounts = self.request(source, "GET", "/users", 200, key=users)
        row = next(row for row in accounts["items"] if row["email"] == delegated)
        self.assertNotIn("password", json.dumps(accounts).lower())
        self.request(source, "PATCH", f"/users/{row['id']}", 204, {"name": "Updated"}, key=users)
        self.assertEqual(self.request(source, "GET", f"/users/{row['id']}", 200, key=users)["name"], "Updated")
        self.assertEqual(source.host(HOST, "POST", "/api/collections/users/auth-with-password",
                                     body={"identity": delegated, "password": delegated_password})[0], 200)
        self.request(source, "DELETE", f"/users/{row['id']}", 204, key=users)

        for password in ("fixture-smtp-original-abcdef", "fixture-smtp-replacement-fedcba"):
            settings = self.request(source, "PATCH", "/settings", 200, {
                "appName": "Synthetic display name",
                "smtp": {"host": "localhost", "username": "test", "password": password},
            }, key=admin)
            self.assertEqual(settings["appName"], "Synthetic display name")
            self.assertEqual(settings["smtp"]["host"], "localhost")
            self.assertNotIn("password", settings["smtp"])
            self.assertNotIn(password, json.dumps(settings))
        self.request(source, "PATCH", "/settings", 422, {"smtp": {"host": "other.test"}}, key=admin)
        self.request(source, "PATCH", "/settings", 422, {"backups": {"cron": "* * * * *"}}, key=admin)

    def test_scoped_api_identity_and_portability(self):
        with Workdir() as root:
            source = self.gateway(root / "source")
            legacy = self.setup_notes(source)
            source.create_app("sibling", hostname=f"sibling.{BASE}")
            # Keep the app awake during the permission matrix.
            self.assertEqual(source.set_vars("notes", {"PLATFORM_IDLE_TIMEOUT": {"value": "30"}})[0], 200)
            record = self.content(source.port, HOST)
            original = self.native_superusers(source.port, HOST)
            status, _, existing = source.host(HOST, path=f"/api/collections/notes/records/{record[0]}")
            self.assertEqual(status, 200)
            collection = existing["collectionId"]
            policy = {"collections": {collection: ["title"]}}
            self.request(source, "GET", "/settings", 403)
            self.request(source, "PUT", "/policy", 204, policy)
            self.request(source, "GET", "/settings", 503)
            self.assertEqual(source.host(HOST)[0], 200)
            # The managed identity exists from creation; enrolling adds policy, not a second one.
            enrolled = self.native_superusers(source.port, HOST)
            self.assertEqual(enrolled, original)
            humans = {row["id"] for row in self.request(
                source, "GET", "/superusers", 200, key=self.key(source, "listing", administer_app=True)["token"])["items"] if not row["managed"]}
            source_managed = original - humans
            self.assertEqual(len(source_managed), 1)
            self.exercise(source, legacy, record, collection, policy)
            status, _, auth = source.host(HOST, "POST", "/api/collections/_superusers/auth-with-password",
                                          body={"identity": "admin@example.test", "password": SUPERUSER_PASSWORD})
            self.assertEqual(status, 200)
            status, _, _ = source.host(HOST, "PATCH", "/api/settings",
                                        headers={"Authorization": auth["token"]},
                                        body={"s3": {"enabled": False, "secret": "synthetic-storage-secret"}})
            self.assertEqual(status, 200)
            self.request(source, "PUT", "/policy", 204, policy)
            self.request(source, "POST", "/identity/rotate", 204)
            self.assertEqual(source.host(HOST)[0], 200)
            self.assertEqual(self.native_superusers(source.port, HOST), enrolled)
            loaded = self.request(source, "GET", "/settings", 200)
            self.assertEqual(loaded["appName"], "Synthetic display name")
            self.assertNotIn("password", loaded["smtp"])
            self.assertEqual(source.host(HOST, "POST", "/api/collections/users/auth-with-password",
                                         body={"identity": USER, "password": USER_PASSWORD})[0], 200)
            self.assertEqual(source.set_vars("notes", {"PLATFORM_ADMIN_UI": {"value": "off"}})[0], 200)
            self.assertEqual(source.host(HOST, path="/_/")[0], 403)
            status, _, body = source.host(HOST, path="/api/v1/apps/notes/pocketbase/settings", key=BOOTSTRAP)
            self.assertTrue(pocketbase_rejected_auth(status, body), (status, body))  # PocketBase's own 401 (0.42+), never ours
            self.assertNotIn("Synthetic display name", json.dumps(body))
            status, headers, body = source.host(HOST, path="/api/v1/apps/notes/pocketbase/settings")
            self.assertTrue(headers.get("content-type", "").startswith("text/html"), (status, headers))
            self.assertNotIn("Synthetic display name", body)
            status, _, blob = export(source)
            self.assertEqual(status, 200, blob[:300] if status != 200 else None)
            vanilla = root / "vanilla"
            with zipfile.ZipFile(io.BytesIO(blob)) as archive:
                identity = json.loads(archive.read("identity.json"))["identity"]
                self.assertEqual({identity["id"]}, source_managed)
                for secret in (b"fixture-smtp-original-abcdef", b"fixture-smtp-replacement-fedcba"):
                    for name in archive.namelist():
                        self.assertNotIn(secret, archive.read(name))
                    self.assertNotIn(secret.decode(), source.log_tail(10**6))
                archive.extractall(vanilla)

            # Both logical hosts run in this container's network namespace.
            source.stop()
            destination = self.gateway(root / "destination", DEST_BASE, DEST_KEY)
            self.assertEqual(import_app(destination, blob)[0], 201)
            status, _, activation = destination.activate("notes", "1.0.0", DEST_KEY)
            self.assertEqual(status, 200, activation)
            self.assert_content(destination.port, DEST, record)
            self.assertEqual(destination.set_vars("notes", {"PLATFORM_ADMIN_UI": {"value": "on"}}, key=DEST_KEY)[0], 200)
            self.assertEqual(self.native_superusers(destination.port, DEST), original)
            imported_settings = self.request(destination, "GET", "/settings", 200, key=DEST_KEY)
            self.assertEqual(imported_settings["appName"], "Synthetic display name")
            self.assertEqual(imported_settings["smtp"]["host"], "localhost")

            hooks = vanilla / "pb_hooks"
            hooks.mkdir()
            (hooks / "check.pb.js").write_text(
                'routerAdd("GET", "/check", (e) => { const s = $app.settings();'
                'return e.json(200, [s.smtp.password === "fixture-smtp-replacement-fedcba",'
                's.s3.secret === "synthetic-storage-secret"]) })')
            port = free_port()
            with subprocess.Popen([str(POCKETBASE), "serve", f"--http=127.0.0.1:{port}",
                                   f"--dir={vanilla / 'pb_data'}", f"--hooksDir={hooks}", "--automigrate=false", "--encryptionEnv=TEST_KEY"],
                                  env={**os.environ, "TEST_KEY": identity["settings_key"]},
                                  stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as process:
                try:
                    wait_for(lambda: http(port, "GET", "/api/health", "127.0.0.1")[0] == 200,
                             10, "vanilla PocketBase readiness")
                    self.assertEqual(http(port, "GET", "/check", "127.0.0.1")[2], [True, True])
                    self.assert_content(port, "127.0.0.1", record, admin=True)
                    self.assertEqual(self.native_superusers(port, "127.0.0.1"), original)
                finally:
                    process.terminate()

    def test_account_administration_with_required_custom_field(self):
        """D46: an explicit app admin provisions the first user of an unmodified bundle."""
        from harness import zip_release
        users, host = "_pb_users_auth_", f"roster.{BASE}"
        with Workdir() as root:
            gw = self.gateway(root / "source")
            gw.create_app("roster", hostname=host)
            gw.create_app("sibling", hostname=f"sibling.{BASE}")
            self.assertEqual(gw.upload("roster", zip_release("users-required-role"))[0], 201)
            self.assertEqual(gw.activate("roster", "1.0.0")[0], 200)
            self.assertEqual(gw.host(host)[0], 200)

            def issue(label, **permissions):
                status, _, result = gw.api("POST", "/api/v1/keys", {
                    "name": label, "scope": {"type": "app", "app": "roster", "permissions": permissions}})
                self.assertEqual(status, 201)
                return result["token"]

            def call(method, path, status, body=None, key=BOOTSTRAP, app="roster"):
                return self.request(gw, method, path, status, body, key=key, app=app)

            admin = issue("admin", administer_app=True)
            manager = issue("manager", manage_users=True)
            others = [issue("deploy", deploy=True), issue("read", read_records=True),
                      issue("edit", edit_records=True), issue("none")]
            legacy = gw.api("POST", "/api/v1/keys", {"name": "legacy", "scope": {"type": "app", "app": "roster"}})[2]["token"]
            call("PUT", "/policy", 204, {"collections": {}})
            gw.host(host)

            call("GET", "/accounts", 403, key=manager)
            schemas = call("GET", "/accounts", 200, key=admin)["items"]
            self.assertNotIn("_superusers", json.dumps(schemas))
            schema = next(item for item in schemas if item["id"] == users)
            role = next(field for field in schema["fields"] if field["name"] == "role")
            self.assertTrue(role["required"])
            self.assertIn("admin", role["values"])
            account = f"/accounts/{users}"
            password = "synthetic-first-admin-pw-1"
            body = {"email": "first-admin@example.test", "password": password, "role": "admin"}
            # Not enabled by default, and not implied by any other switch.
            for key in (manager, legacy, *others):
                call("POST", account, 403, body, key=key)
                call("GET", account, 403, key=key)
            # Manage users keeps its fixed allowlist: no custom fields, so no broadening.
            call("POST", "/users", 422, {"email": "m@example.test", "password": password, "role": "admin"}, key=manager)
            call("POST", "/users", 422, {"email": "m@example.test", "password": password}, key=manager)
            # The admin switch reaches its own app only, and never a system collection.
            call("POST", account, 404, body, key=admin, app="sibling")
            call("GET", "/accounts/_superusers", 403, key=admin)
            call("POST", "/accounts/_superusers", 403, {"email": "x@example.test", "password": password}, key=admin)
            call("GET", "/accounts/_pb_users_auth_x", 404, key=admin)
            # Credential-shaped and unknown fields stay outside the field set.
            for extra in ({"tokenKey": "x"}, {"unknown": "x"}, {"passwordHash": "x"}):
                call("POST", account, 422, {**body, **extra}, key=admin)
            # Stock PocketBase validation: required and select constraints.
            call("POST", account, 422, {"email": "first-admin@example.test", "password": password}, key=admin)
            call("POST", account, 422, {**body, "role": "owner"}, key=admin)
            call("POST", account, 204, body, key=admin)
            call("POST", account, 422, body, key=admin)  # duplicate email, refused natively
            listed = call("GET", account, 200, key=admin)
            row = next(row for row in listed["items"] if row["email"] == body["email"])
            self.assertEqual(row["role"], "admin")
            for secret in (password, "tokenKey", "passwordHash"):
                self.assertNotIn(secret, json.dumps(listed))
            call("PATCH", f"{account}/{row['id']}", 204, {"role": "member", "verified": True}, key=admin)
            fetched = call("GET", f"{account}/{row['id']}", 200, key=admin)
            self.assertEqual((fetched["role"], fetched["verified"]), ("member", True))
            call("PATCH", f"{account}/{row['id']}", 422, {"role": "owner"}, key=admin)
            call("PATCH", f"{account}/{row['id']}", 204, {"role": "admin"}, key=admin)
            self.assertNotIn(password, gw.log_tail(10**6))

            def login():
                status, _, auth = gw.host(host, "POST", "/api/collections/users/auth-with-password",
                                          body={"identity": body["email"], "password": password})
                self.assertEqual(status, 200)
                return auth["token"]

            token = login()
            self.assertEqual(gw.host(host, "POST", "/api/collections/entries/records",
                                     body={"title": "kept"}, headers={"Authorization": token})[0], 200)
            gw.stop()
            gw.start()
            status, _, page = gw.host(host, path="/api/collections/entries/records", headers={"Authorization": login()})
            self.assertEqual(status, 200)
            self.assertEqual([item["title"] for item in page["items"]], ["kept"])
            self.request(gw, "GET", account, 200, key=admin, app="roster")

            path = f"{account}/{row['id']}"
            token = login()
            call("PATCH", path, 204, {"@revokeTokens": True}, key=admin)
            self.assertNotEqual(gw.host(host, "POST", "/api/collections/users/auth-refresh",
                                        headers={"Authorization": token})[0], 200)
            login()
            # A password reset is the same PATCH with a new password: the old password and
            # any session opened with it both stop working, and the new one signs in.
            token = login()
            reset = "synthetic-reset-pw-2"
            call("PATCH", path, 422, {"password": "short"}, key=admin)
            call("PATCH", path, 204, {"password": reset}, key=admin)
            self.assertEqual(gw.host(host, "POST", "/api/collections/users/auth-with-password",
                                     body={"identity": body["email"], "password": password})[0], 400)
            self.assertNotEqual(gw.host(host, "POST", "/api/collections/users/auth-refresh",
                                        headers={"Authorization": token})[0], 200)
            password = reset
            login()
            self.assertNotIn(reset, json.dumps(call("GET", path, 200, key=admin)))
            self.assertNotIn(reset, gw.log_tail(10**6))
            call("DELETE", path, 403, key=manager)
            call("DELETE", path, 204, key=admin)
            call("GET", path, 404, key=admin)

    def test_superuser_administration(self):
        """D69: full Admin manages human native superusers; the managed identity is untouchable."""
        with Workdir() as root:
            gw = self.gateway(root / "source")
            legacy = self.setup_notes(gw)
            gw.create_app("sibling", hostname=f"sibling.{BASE}")
            original = self.native_superusers(gw.port, HOST)
            # No record policy is configured. A host request wakes the stopped worker.
            self.assertEqual(gw.api("POST", "/api/v1/apps/notes/stop", {})[0], 200)
            rows = self.request(gw, "GET", "/superusers", 200)["items"]
            self.assertEqual({row["id"] for row in rows}, original)
            admin = self.key(gw, "admin", administer_app=True)["token"]
            ordinary = self.key(gw, "ordinary", deploy=True, read_records=True, edit_records=True,
                                manage_users=True)["token"]
            password = "synthetic-superuser-pw-1"
            new = "synthetic-superuser-pw-2"

            def call(method, path, status, body=None, key=admin, app="notes"):
                return self.request(gw, method, path, status, body, key=key, app=app)

            # Not conferred by any other grant, and only for the app it names.
            for key in (legacy, ordinary):
                call("GET", "/superusers", 403, key=key)
                call("POST", "/superusers", 403, {"email": "h@example.test", "password": password}, key=key)
            call("GET", "/superusers", 404, app="sibling")
            call("POST", "/superusers", 404, {"email": "h@example.test", "password": password}, app="sibling")

            listed = call("GET", "/superusers", 200)["items"]
            self.assertEqual(listed, rows)
            managed, = [row for row in listed if row["managed"]]
            human, = [row for row in listed if not row["managed"]]
            self.assertEqual(human["email"], "admin@example.test")
            for row in listed:
                self.assertEqual(set(row), {"id", "email", "managed", "created", "updated"})
                self.assertTrue(row["created"] and row["updated"])
            path = f"/superusers/{managed['id']}"
            self.assertEqual(call("GET", path, 200), managed)
            for body in ({"password": new}, {"email": "x@example.test"}, {"revoke_tokens": True}):
                call("PATCH", path, 404, body)
            call("DELETE", path, 404)
            call("PATCH", f"/superusers/{human['id']}", 422, {"email": managed["email"]})

            # Create, read, update and remove a human superuser.
            call("POST", "/superusers", 422, {"email": "h@example.test"})
            call("POST", "/superusers", 422, {"email": "h@example.test", "password": password, "verified": True})
            call("POST", "/superusers", 422, {"email": "h@example.test", "password": "short"})
            created = call("POST", "/superusers", 201, {"email": "h@example.test", "password": password})
            self.assertEqual(set(created), set(human))
            self.assertFalse(created["managed"])
            call("POST", "/superusers", 422, {"email": "h@example.test", "password": password})  # duplicate
            self.assertEqual(call("GET", f"/superusers/{created['id']}", 200)["email"], "h@example.test")
            self.assertEqual(self.native_superusers(gw.port, HOST) & {created["id"]}, {created["id"]})

            def login(email, secret):
                return http(gw.port, "POST", "/api/collections/_superusers/auth-with-password", HOST,
                            {"identity": email, "password": secret})[0]

            native = "/api/collections/_superusers"
            token = http(gw.port, "POST", native + "/auth-with-password", HOST,
                         {"identity": "h@example.test", "password": password})[2]["token"]

            def list_with_token():
                return http(gw.port, "GET", native + "/records", HOST,
                            headers={"Authorization": token})[0]

            self.assertEqual(list_with_token(), 200)
            call("PATCH", f"/superusers/{created['id']}", 422, {"tokenKey": password})
            call("PATCH", f"/superusers/{created['id']}", 204, {"revoke_tokens": True})
            self.assertEqual(list_with_token(), 401)
            self.assertEqual(login("h@example.test", password), 200)
            call("PATCH", f"/superusers/{created['id']}", 204, {"password": new})
            self.assertEqual(login("h@example.test", password), 400)
            self.assertEqual(login("h@example.test", new), 200)
            call("PATCH", f"/superusers/{created['id']}", 204, {"email": "h2@example.test"})
            call("PATCH", f"/superusers/{created['id']}", 422, {"role": "x"})
            self.assertEqual(login("h2@example.test", new), 200)
            call("DELETE", f"/superusers/{created['id']}", 204)
            call("GET", f"/superusers/{created['id']}", 404)

            # Audited with the account and field names, never a secret.
            status, _, logged = gw.api("GET", "/api/v1/apps/notes/logs?source=lifecycle&limit=1000")
            self.assertEqual(status, 200)
            events = [e["fields"] for e in logged["entries"]
                      if e.get("fields", {}).get("event") == "app.pocketbase_delegation"
                      and str(e["fields"].get("operation", "")).startswith("superusers.")]
            self.assertEqual({e["operation"] for e in events},
                             {"superusers.read", "superusers.create", "superusers.update", "superusers.delete"})
            created_event = next(e for e in events if e["operation"] == "superusers.create" and e["status"] == 201)
            self.assertEqual(created_event["superuser"]["email"], "h@example.test")
            self.assertEqual(created_event["superuser"]["fields"], ["email", "password"])
            updates = [e["superuser"]["fields"] for e in events
                       if e["operation"] == "superusers.update" and e["status"] == 204]
            self.assertEqual(sorted(updates), [["email"], ["password"], ["revoke_tokens"]])
            everything = json.dumps(logged) + gw.log_tail(10**6)
            for secret in (password, new, token):
                self.assertNotIn(secret, everything)

            # Host recovery survives: removing every human superuser leaves the managed identity
            # (the app still serves) and the host-key route can add one again.
            for row in call("GET", "/superusers", 200)["items"]:
                if not row["managed"]:
                    call("DELETE", f"/superusers/{row['id']}", 204)
            self.assertEqual(call("GET", "/superusers", 200)["items"], [managed])
            self.assertEqual(gw.host(HOST)[0], 200)
            status, _, result = gw.api("POST", "/api/v1/apps/notes/superusers",
                                       {"email": "recovery@example.test", "password": password})
            self.assertEqual(status, 201, result)
            self.assertEqual(gw.host(HOST)[0], 200)  # the provisioning stopped the worker; wake it
            self.assertEqual([row["email"] for row in call("GET", "/superusers", 200)["items"] if not row["managed"]],
                             ["recovery@example.test"])

    def test_human_login_survives_managed_identity_drift(self):
        """D71: a drifted managed identity is reported, not used to refuse a host creating a
        human superuser, and it is never altered or reset by that request."""
        with Workdir() as root:
            gw = self.gateway(root / "source")
            self.setup_notes(gw)
            self.assertEqual(gw.host(HOST)[0], 200)  # a running worker, so the app answers

            def sealed():
                with gw.db() as c:
                    return c.execute("SELECT identity FROM delegated_admin WHERE app_id = 'notes'").fetchone()

            before = bytes(sealed()["identity"])
            managed = self.native_superusers(gw.port, HOST)
            # Drift the managed record from outside the platform: change its native password.
            status, _, auth = http(gw.port, "POST", "/api/collections/_superusers/auth-with-password",
                                   HOST, {"identity": "admin@example.test", "password": SUPERUSER_PASSWORD})
            self.assertEqual(status, 200)
            status, _, listed = http(gw.port, "GET", "/api/collections/_superusers/records", HOST,
                                     headers={"Authorization": auth["token"]})
            self.assertEqual(status, 200)
            managed_id = next(r["id"] for r in listed["items"] if r["email"] != "admin@example.test")
            status, _, _ = http(gw.port, "PATCH", f"/api/collections/_superusers/records/{managed_id}", HOST,
                                {"password": "drifted-native-password-1",
                                 "passwordConfirm": "drifted-native-password-1"},
                                headers={"Authorization": auth["token"]})
            self.assertIn(status, (200, 204))
            # The host can still create a human login, and the stored identity is untouched.
            status, _, result = gw.api("POST", "/api/v1/apps/notes/superusers",
                                       {"email": "drifted-human@example.test", "password": "synthetic-superuser-pw-1"})
            self.assertEqual(status, 201, result)
            self.assertEqual(result["email"], "drifted-human@example.test")
            self.assertEqual(bytes(sealed()["identity"]), before)
            # The drift is reported for repair, never silently, and never with the password.
            status, _, events = gw.api("GET", "/api/v1/apps/notes/logs?source=lifecycle&limit=200")
            self.assertEqual(status, 200)
            text = json.dumps(events)
            self.assertIn("drifted", text)
            self.assertNotIn("synthetic-superuser-pw-1", text)

    def test_managed_access_is_created_and_removed_without_touching_human_admins_or_data(self):
        """D110: removal deletes only the managed account, keeps data and encrypted settings, and
        keeps access off across a restart; an app created with access off never had the account."""
        with Workdir() as root:
            gw = self.gateway(root / "source")
            self.setup_notes(gw)

            def request(method, path, status, body=None, key=BOOTSTRAP, app="notes"):
                # Settings and superuser calls need a running worker; the fixture idles in 2 s.
                gw.host(HOST if app == "notes" else f"{app}.{BASE}")
                return self.request(gw, method, path, status, body, key=key, app=app)

            self.assertEqual(len(self.native_superusers(gw.port, HOST)), 2)  # human + managed
            admin = self.key(gw, "admin", administer_app=True)["token"]
            request("PUT", "/policy", 204, {"collections": {"notes": ["title"]}})
            request("PATCH", "/settings", 200, {"appName": "Kept through removal"}, key=admin)
            status, _, note = gw.host(HOST, "POST", "/api/collections/notes/records", body={"title": "survives"})
            self.assertEqual(status, 200, note)

            status, _, result = gw.api("PUT", "/api/v1/apps/notes/managed-access", {"enabled": False})
            self.assertEqual((status, result.get("managed_access")), (200, False), result)
            human = self.native_superusers(gw.port, HOST)
            self.assertEqual(len(human), 1, "only the managed account was removed")
            status, _, auth = http(gw.port, "POST", "/api/collections/_superusers/auth-with-password",
                                   HOST, {"identity": "admin@example.test", "password": SUPERUSER_PASSWORD})
            self.assertEqual(status, 200)
            token = {"Authorization": auth["token"]}
            status, _, saved = http(gw.port, "GET", "/api/settings", HOST, headers=token)
            self.assertEqual((status, saved["meta"]["appName"]), (200, "Kept through removal"))
            status, _, listed = http(gw.port, "GET", "/api/collections/notes/records", HOST, headers=token)
            self.assertEqual(status, 200)
            self.assertIn("survives", [r["title"] for r in listed["items"]])
            # Managed-account features are refused, and the account is not recreated by asking.
            request("GET", "/settings", 409, key=admin)
            request("GET", "/superusers", 409, key=admin)
            status, _, minted = gw.api("POST", "/api/v1/apps/notes/superusers",
                                       {"email": "second@example.test", "password": "synthetic-superuser-pw-1"})
            self.assertEqual(status, 201, minted)
            self.assertEqual(len(self.native_superusers(gw.port, HOST)), 2)  # human + second human
            status, _, _ = gw.api("POST", "/api/v1/apps/notes/restart")
            self.assertEqual(status, 200)
            self.assertEqual(gw.host(HOST)[0], 200)
            request("GET", "/settings", 409, key=admin)

            status, _, result = gw.api("PUT", "/api/v1/apps/notes/managed-access", {"enabled": True})
            self.assertEqual((status, result.get("managed_access")), (200, True), result)
            self.assertEqual(gw.host(HOST)[0], 200)
            self.assertEqual(len(self.native_superusers(gw.port, HOST)), 3)  # two humans + managed
            # A re-created account starts with no policy, as a new app does.
            request("GET", "/settings", 403, key=admin)
            request("PUT", "/policy", 204, {"collections": {"notes": ["title"]}})
            self.assertEqual(request("GET", "/settings", 200, key=admin)["appName"], "Kept through removal")

            # Created with access off: stock PocketBase, no managed account, ever.
            plain_host = f"plain.{BASE}"
            status, _, created = gw.api("POST", "/api/v1/apps", {
                "id": "plain", "managed_access": False,
                "superuser": {"email": "admin@example.test", "password": SUPERUSER_PASSWORD}})
            self.assertEqual((status, created.get("managed_access")), (201, False), created)
            self.assertEqual(gw.upload("plain", zip_release("notes-v1"))[0], 201)
            self.assertEqual(gw.set_vars("plain", {"NOTES_GREETING": {"value": "plain"}, "PLATFORM_ADMIN_UI": {"value": "on"}})[0], 200)
            self.assertEqual(gw.activate("plain", "1.0.0")[0], 200)
            self.assertEqual(gw.host(plain_host)[0], 200)
            self.assertEqual(len(self.native_superusers(gw.port, plain_host)), 1)
            status, _, plain_key = gw.api("POST", "/api/v1/keys", {
                "name": "plain admin", "scope": {"type": "app", "app": "plain", "permissions": {"administer_app": True}}})
            self.assertEqual(status, 201, plain_key)
            request("GET", "/settings", 409, app="plain", key=plain_key["token"])
            status, _, result = gw.api("PUT", "/api/v1/apps/plain/managed-access", {"enabled": True})
            self.assertEqual((status, result.get("managed_access")), (200, True), result)
            self.assertEqual(gw.host(plain_host)[0], 200)
            self.assertEqual(len(self.native_superusers(gw.port, plain_host)), 2)
            request("PUT", "/policy", 204, {"collections": {"notes": ["title"]}}, app="plain")
            request("GET", "/settings", 200, app="plain", key=plain_key["token"])

    def test_existing_app_gets_identity_on_first_need(self):
        """An app without a managed identity gets one on host recovery, once, with no policy."""
        with Workdir() as root:
            gw = self.gateway(root / "source")
            self.setup_notes(gw)
            with gw.db() as c:
                c.execute("DELETE FROM delegated_admin WHERE app_id = 'notes'")
            self.request(gw, "GET", "/settings", 403)
            self.assertEqual(gw.host(HOST)[0], 200)

            def sealed():
                with gw.db() as c:
                    return c.execute("SELECT identity, policy FROM delegated_admin WHERE app_id = 'notes'").fetchone()

            self.assertIsNone(sealed())
            status, _, result = gw.api("POST", "/api/v1/apps/notes/superusers",
                                       {"email": "r1@example.test", "password": "synthetic-superuser-pw-1"})
            self.assertEqual(status, 201, result)
            first = sealed()
            self.assertIsNone(first["policy"])
            status, _, result = gw.api("POST", "/api/v1/apps/notes/superusers",
                                       {"email": "r2@example.test", "password": "synthetic-superuser-pw-1"})
            self.assertEqual(status, 201, result)
            self.assertEqual(tuple(sealed()), tuple(first))
            self.request(gw, "GET", "/settings", 403)

    def test_revoked_expired_and_disabled_dispatch(self):
        with Workdir() as root:
            source = self.gateway(root / "source")
            self.setup_notes(source)
            self.request(source, "PUT", "/policy", 204, {"collections": {}})
            self.assertEqual(source.host(HOST)[0], 200)
            admin = self.key(source, "admin", administer_app=True)
            self.assertEqual(source.api("DELETE", f"/api/v1/keys/{admin['id']}")[0], 200)
            self.request(source, "GET", "/settings", 401, key=admin["token"])
            self.request(source, "GET", "/superusers", 401, key=admin["token"])
            from datetime import datetime, timedelta, timezone
            expires = (datetime.now(timezone.utc) + timedelta(seconds=2)).isoformat()
            status, _, key = source.api("POST", "/api/v1/keys", {
                "name": "brief", "expires_at": expires, "scope": {
                    "type": "app", "app": "notes", "permissions": {"administer_app": True},
                },
            })
            self.assertEqual(status, 201)
            wait_for(lambda: source.api(
                "GET", "/api/v1/apps/notes/pocketbase/settings", key=key["token"])[0] == 401,
                10, "delegated key expiry")
            self.request(source, "GET", "/settings", 401, key=key["token"])
            self.request(source, "GET", "/superusers", 401, key=key["token"])
            self.assertEqual(source.set_vars("notes", {"PLATFORM_MODE": {"value": "disabled"}})[0], 200)
            self.request(source, "GET", "/settings", 503)

    def test_worker_down_dispatch_and_recovery(self):
        with Workdir() as root:
            source = self.gateway(root / "source")
            self.setup_notes(source)
            self.assertEqual(source.host(HOST)[0], 200)
            self.request(source, "PUT", "/policy", 204, {"collections": {}})
            # D42: enrollment may stop the live worker; the next ordinary request
            # restarts it, and only then are delegated calls dispatched.
            self.assertEqual(source.host(HOST)[0], 200)
            wait_for(lambda: children(source.proc.pid), 20, "worker after ordinary request")
            self.request(source, "GET", "/settings", 200)
            worker = children(source.proc.pid)
            self.assertEqual(len(worker), 1, worker)
            pid = worker.pop()
            # D42: a down worker is refused with 503 and a delegated call never
            # wakes it — measured: no worker reappears across repeated refusal.
            os.kill(pid, signal.SIGKILL)
            self.request(source, "GET", "/settings", 503)
            self.request(source, "POST", "/users", 503, {"email": "down@example.test", "password": "down-synthetic-user-1"})
            time.sleep(0.5)
            self.assertEqual(children(source.proc.pid), [], "delegated calls must not wake the app")
            self.request(source, "GET", "/settings", 503)
            # The ordinary path still wakes it, and delegated dispatch resumes
            # against the restarted worker with the same managed identity.
            self.assertEqual(source.host(HOST)[0], 200)
            wait_for(lambda: children(source.proc.pid), 20, "worker after ordinary request")
            self.assertNotIn(pid, children(source.proc.pid))
            self.request(source, "GET", "/settings", 200)
            # Disabled mode refuses delegated dispatch with 503.
            self.assertEqual(source.set_vars("notes", {"PLATFORM_MODE": {"value": "disabled"}})[0], 200)
            self.request(source, "GET", "/settings", 503)

    def test_record_calls_wake_idle_worker_and_respect_explicit_stop(self):
        with Workdir() as root:
            source = self.gateway(root / "source")
            self.setup_notes(source)
            record, _ = self.content(source.port, HOST)
            status, _, existing = source.host(HOST, path=f"/api/collections/notes/records/{record}")
            self.assertEqual(status, 200)
            collection = existing["collectionId"]
            self.assertEqual(source.set_vars("notes", {
                "PLATFORM_IDLE_TIMEOUT": {"value": "1"},
            })[0], 200)
            read = self.key(source, "record-read", read_records=True)["token"]
            edit = self.key(source, "record-edit", edit_records=True)["token"]
            denied = self.key(source, "record-denied")["token"]
            policy = {"collections": {collection: ["title"]}}
            self.request(source, "PUT", "/policy", 204, policy)
            wait_for(lambda: not children(source.proc.pid), 20, "worker stopped after policy save")

            prefix = f"/api/v1/apps/notes/pocketbase/records/{collection}"
            self.assertEqual(source.api("GET", prefix, key=denied)[0], 403)
            self.assertEqual(children(source.proc.pid), [], "unauthorized record call must not wake app")
            outside_policy = f"/api/v1/apps/notes/pocketbase/records/_pb_users_auth_"
            self.assertEqual(source.api("GET", outside_policy, key=read)[0], 403)
            self.assertEqual(children(source.proc.pid), [], "out-of-policy collection must not wake app")

            status, _, listed = source.api("GET", prefix, key=read)
            self.assertEqual(status, 200)
            self.assertTrue(children(source.proc.pid), "authorized read wakes sleeping app")
            status, _, created = source.api("POST", prefix, {"title": "wake write"}, key=edit)
            self.assertEqual(status, 204)
            self.assertEqual(source.api("GET", f"{prefix}/{record}", key=read)[0], 200)
            wait_for(lambda: not children(source.proc.pid), 20, "worker idle-stops after delegated record calls")

            self.assertEqual(source.api("POST", "/api/v1/apps/notes/stop", {})[0], 200)
            status, _, stopped = source.api("GET", prefix, key=read)
            self.assertEqual(status, 503)
            self.assertEqual(stopped["error"]["details"]["reason"], "app_explicitly_stopped")
            self.assertEqual(children(source.proc.pid), [], "explicitly stopped app must not wake")
            self.assertEqual(source.set_vars("notes", {"PLATFORM_MODE": {"value": "disabled"}})[0], 200)
            status, _, unavailable = source.api("GET", prefix, key=read)
            self.assertEqual(status, 503)
            self.assertEqual(unavailable["error"]["details"]["reason"], "worker_unavailable")

    def test_delegated_burst_reuses_one_managed_sign_in(self):
        """D114: PocketBase allows two sign-ins per window; many delegated calls need only one."""
        with Workdir() as root:
            source = self.gateway(root / "source")
            self.setup_notes(source)
            status, _, auth = source.host(HOST, "POST", "/api/collections/_superusers/auth-with-password",
                                          body={"identity": "admin@example.test", "password": SUPERUSER_PASSWORD})
            self.assertEqual(status, 200)
            status, _, body = source.host(
                HOST, "PATCH", "/api/settings", headers={"Authorization": auth["token"]},
                body={"rateLimits": {"enabled": True, "excludedIPs": [],
                                     "rules": [{"label": "*:auth", "audience": "", "maxRequests": 2,
                                                "duration": 600}]}})
            self.assertEqual(status, 200, body)
            admin = self.key(source, "admin", administer_app=True)["token"]
            for _ in range(8):
                self.request(source, "GET", "/superusers", 200, key=admin)

    def test_record_write_connection_failure_gives_check_before_retry_guidance(self):
        with Workdir() as root:
            source = self.gateway(root / "source")
            self.setup_notes(source)
            record, _ = self.content(source.port, HOST)
            status, _, existing = source.host(HOST, path=f"/api/collections/notes/records/{record}")
            self.assertEqual(status, 200)
            collection = existing["collectionId"]
            self.request(source, "PUT", "/policy", 204, {"collections": {collection: ["title"]}})
            edit = self.key(source, "uncertain-write", edit_records=True)["token"]
            self.assertEqual(source.host(HOST)[0], 200)
            wait_for(lambda: children(source.proc.pid), 20, "worker after policy save")
            pid = children(source.proc.pid)[0]
            os.kill(pid, signal.SIGSTOP)
            try:
                status, _, result = source.api(
                    "POST",
                    f"/api/v1/apps/notes/pocketbase/records/{collection}",
                    {"title": "stalled synthetic write"},
                    key=edit,
                )
            finally:
                os.kill(pid, signal.SIGCONT)
            self.assertEqual(status, 503, result)
            self.assertEqual(result["error"]["details"]["reason"], "pocketbase_connection_failed")
            self.assertIn("check a write before retrying", result["error"]["message"])
            page = self.request(source, "GET", f"/records/{collection}", 200,
                                key=self.key(source, "uncertain-read", read_records=True)["token"])
            matches = [row for row in page["items"] if row.get("title") == "stalled synthetic write"]
            self.assertLessEqual(len(matches), 1, "gateway must not retry an uncertain write")

    def test_slow_delegated_call_does_not_queue_app_traffic(self):
        # A delegated call to a stalled worker waits out the native timeout (D42: bounded,
        # then 503). Ordinary app traffic must not wait behind it for the worker lock: the
        # request is admitted (visible as http_inflight) while the delegated call is still
        # running. SIGSTOP on the app's own disposable worker makes the native call slow.
        with Workdir() as root:
            source = self.gateway(root / "source")
            self.setup_notes(source)
            self.request(source, "PUT", "/policy", 204, {"collections": {}})
            self.assertEqual(source.host(HOST)[0], 200)
            wait_for(lambda: children(source.proc.pid), 20, "worker after ordinary request")
            self.request(source, "GET", "/settings", 200)
            pid = children(source.proc.pid)[0]
            results = {}
            admin_done = threading.Event()

            def delegated():
                results["admin"] = source.api("GET", "/api/v1/apps/notes/pocketbase/settings")[0]
                admin_done.set()

            def ordinary():
                try:
                    results["ordinary"] = source.host(HOST)[0]
                except OSError as err:
                    results["ordinary"] = repr(err)

            def inflight():
                return source.api("GET", "/api/v1/apps/notes")[2]["resources"]["http_inflight"]

            os.kill(pid, signal.SIGSTOP)
            threads = [threading.Thread(target=delegated), threading.Thread(target=ordinary)]
            try:
                threads[0].start()
                time.sleep(0.5)
                self.assertFalse(admin_done.is_set(), "the delegated call must still be in progress")
                threads[1].start()
                # Old behaviour: admitted only after the delegated call released the worker lock.
                wait_for(lambda: inflight() == 1, 2.5, "ordinary request admitted during delegated call")
                self.assertFalse(admin_done.is_set(), "admission waited for the delegated call")
            finally:
                os.kill(pid, signal.SIGCONT)
                for thread in threads:
                    thread.join(30)
            self.assertEqual(results.get("ordinary"), 200, results)
            self.assertIn(results.get("admin"), (200, 503), results)
            self.assertEqual(children(source.proc.pid), [pid], "the same worker generation kept serving")
            self.request(source, "GET", "/settings", 200)
