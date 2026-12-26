"""Local, synthetic D80 app archives (D18 import) with stock PocketBase and isolated hosts."""
import concurrent.futures
import http.client as httpc
import io
import json
import os
import sqlite3
import socket
import subprocess
import time
import unittest
import zipfile

from harness import (BOOTSTRAP, pocketbase_rejected_auth, MGMT_HOST, POCKETBASE, SUPERUSER_PASSWORD, Gateway, Workdir,
                     code, free_port, http, note, tree_hash, wait_for, worker_pid, zip_release)
from test_releases import multipart as file_upload

BASE = "apps.example.test"
HOST = f"notes.{BASE}"
DEST_BASE = "restore.example.test"
DEST = f"notes.{DEST_BASE}"
DEST_KEY = "destination-host-key-for-tests-987654321"
NOTE = "Portable restore: migration + hook, note paging fixed"
SECRET = "ordinary-synthetic-secret-e00f6a"
USER_PASSWORD = "synthetic-native-user-12345"
USER = "user@example.test"
BACKUPS = "/api/v1/apps/notes/backups"
IMPORT = "/api/v1/imports"
RECORDS = "/api/collections/notes/records"
FORWARDED = {"X-Forwarded-Host": "foreign.example.test", "X-Forwarded-Proto": "https",
             "Forwarded": "host=foreign.example.test;proto=https"}
HOLD_HOOK = """
routerAdd("GET", "/api/notes/hold", (e) => {
    $os.writeFile($os.getenv("TMPDIR") + "/holding", "yes", 384)
    const end = Date.now() + 1700
    while (Date.now() < end) {}
    return e.json(200, {ok: true})
})
"""
CRON_HOOK = 'cronAdd("portable-schedule", "0 0 1 1 *", () => {})'


def import_body(blob, **options):
    boundary = "local-phase5-boundary"
    chunks = [
        f'--{boundary}\r\nContent-Disposition: form-data; name="archive"; filename="app.zip"\r\n'
        'Content-Type: application/zip\r\n\r\n'.encode(),
        blob,
        f'\r\n--{boundary}\r\nContent-Disposition: form-data; name="options"\r\n'
        'Content-Type: application/json\r\n\r\n'.encode(),
        json.dumps(options).encode(),
        f"\r\n--{boundary}--\r\n".encode(),
    ]
    return b"".join(chunks), f"multipart/form-data; boundary={boundary}"


def export(gw, key=BOOTSTRAP, host=MGMT_HOST, app="notes", **parts):
    """What the dashboard's export does: take one archive now, then download it. Answers the
    download's (status, headers, bytes), or the failed backup's error as JSON bytes."""
    s, h, b = http(gw.port, "POST", f"/api/v1/apps/{app}/backups", host, parts, key, FORWARDED, timeout=60)
    if s != 201:
        return s, h, json.dumps(b).encode()
    return http(gw.port, "GET", f"/api/v1/apps/{app}/backups/{b['id']}/download", host, None, key,
                FORWARDED, timeout=60, raw=True)


def import_app(gw, blob, key=DEST_KEY, **options):
    body, media = import_body(blob, **options)
    return http(gw.port, "POST", IMPORT, MGMT_HOST, body, key,
                {**FORWARDED, "Content-Type": media}, timeout=30)


def rebuild_zip(blob, files=None, meta_patch=None, repair_hashes=False):
    from hashlib import sha256
    buf = io.BytesIO()
    with zipfile.ZipFile(io.BytesIO(blob)) as old, zipfile.ZipFile(buf, "w") as new:
        metadata = json.loads(old.read("backup.json"))
        metadata.update(meta_patch or {})
        files = dict(files or {})
        for name in old.namelist():
            if name == "backup.json":
                continue
            data = files.pop(name, old.read(name))
            if data is not None:
                new.writestr(name, data)
        for name, data in files.items():
            if data is not None:
                new.writestr(name, data)
        if repair_hashes:
            metadata["files"] = {name: sha256(new.read(name)).hexdigest()
                                 for name in new.namelist() if not name.endswith("/")}
        new.writestr("backup.json", json.dumps(metadata))
    return buf.getvalue()


class Portability(unittest.TestCase):
    def gateway(self, root, base=BASE, key=BOOTSTRAP):
        gw = Gateway(root, bootstrap=key).start()
        self.addCleanup(gw.stop)
        self.assertEqual(gw.api("PATCH", "/api/v1/host/settings", {"base_domain": base}, key=key)[0], 200)
        return gw

    def setup_notes(self, gw, schedule=False, hold=False, allow="unlimited"):
        gw.create_app("notes")
        additions = {"pb_hooks/schedule.pb.js": CRON_HOOK} if schedule else {}
        if schedule:
            additions["pb_public/" + "d/" * 30 + "x"] = b"depth"
            additions["pb_public/" + ("a" * 255 + "/") * 3 + "b" * 246] = b"length"
        if hold:
            additions["pb_hooks/hold.pb.js"] = HOLD_HOOK
        self.assertEqual(gw.upload("notes", zip_release("notes-v1", additions))[0], 201)
        s, _, b = gw.set_vars("notes", {"NOTES_GREETING": {"value": "portable hello"},
                                       "NOTES_SECRET": {"value": SECRET, "secret": True},
                                       "PLATFORM_IDLE_TIMEOUT": {"value": "2"},
                                       "PLATFORM_MEMORY_LIMIT": {"value": "268435456"},
                                       "PLATFORM_STORAGE_ALLOWANCE": {"value": allow},
                                       # D66: carried unless overridden.
                                       "PLATFORM_LAN_EGRESS": {"value": "on"},
                                       "PLATFORM_ADMIN_UI": {"value": "on"}})
        self.assertEqual(s, 200, b)
        s, _, b = gw.activate("notes", "1.0.0")
        self.assertEqual(s, 200, b)
        self.assertEqual(gw.host(HOST)[0], 200)
        s, _, b = gw.api("POST", "/api/v1/keys", {"name": "source-only", "scope": {"type": "app", "app": "notes"}})
        self.assertEqual(s, 201, b)
        return b["token"]

    def setup_sibling(self, gw):
        key = gw.bootstrap
        host = "sibling.example.test"
        self.assertEqual(gw.api("POST", "/api/v1/apps", {
            "id": "sibling", "hostnames": [host], "mode": "always-on",
            "superuser": {"email": "admin@example.test", "password": SUPERUSER_PASSWORD},
        }, key=key)[0], 201)
        self.assertEqual(gw.upload("sibling", zip_release("notes-v1"), key)[0], 201)
        self.assertEqual(gw.set_vars("sibling", {"NOTES_GREETING": {"value": "sibling only"}}, key)[0], 200)
        s, _, b = gw.activate("sibling", "1.0.0", key)
        self.assertEqual(s, 200, b)
        s, _, scoped = gw.api("POST", "/api/v1/keys", {"name": "sibling", "scope": {"type": "app", "app": "sibling"}}, key=key)
        self.assertEqual(s, 201, scoped)
        s, _, record = gw.host(host, "POST", RECORDS, body={"title": "sibling only"})
        self.assertEqual(s, 200, record)
        return worker_pid(gw.app_port("sibling")), scoped["token"], record["id"]

    def assert_sibling(self, gw, sibling):
        pid, key, record = sibling
        s, _, b = gw.host("sibling.example.test", path=f"{RECORDS}/{record}")
        self.assertEqual((s, b.get("title")), (200, "sibling only"), b)
        self.assertEqual(gw.api("GET", "/api/v1/apps/sibling", key=key)[0], 200)
        self.assertEqual(worker_pid(gw.app_port("sibling")), pid)

    def content(self, port, hostname):
        s, _, b = http(port, "POST", "/api/collections/users/records", hostname,
                       {"email": USER, "password": USER_PASSWORD, "passwordConfirm": USER_PASSWORD})
        self.assertEqual(s, 200, b)
        body, media = file_upload({"title": "portable note"}, {"attachment": ("sample.txt", b"portable attachment")})
        s, _, b = http(port, "POST", RECORDS, hostname, body, headers={"Content-Type": media})
        self.assertEqual(s, 200, b)
        return b["id"], b["attachment"]

    def assert_content(self, port, host, record, admin=False):
        rid, name = record
        s, _, b = http(port, "POST", "/api/collections/users/auth-with-password", host,
                       {"identity": USER, "password": USER_PASSWORD})
        self.assertEqual((s, b.get("record", {}).get("email")), (200, USER), b)
        s, _, b = http(port, "GET", f"{RECORDS}/{rid}", host)
        self.assertEqual((s, b.get("title")), (200, "portable note"), b)
        self.assertEqual(http(port, "GET", f"/api/files/notes/{rid}/{name}", host, raw=True)[2],
                         b"portable attachment")
        if admin:
            self.assertEqual(http(port, "POST", "/api/collections/_superusers/auth-with-password", host,
                                  {"identity": "admin@example.test", "password": SUPERUSER_PASSWORD})[0], 200)
        s, _, b = http(port, "PATCH", f"{RECORDS}/{rid}", host, {"title": "changed separately"})
        self.assertEqual((s, b.get("title")), (200, "changed separately"), b)

    def clean(self, gw, ids):
        self.assertEqual(set(p.name for p in (gw.data / "apps").iterdir()), set(ids))
        with gw.db() as db:
            self.assertEqual({r[0] for r in db.execute("SELECT id FROM apps")}, set(ids))

    def test_name_only_creation_backup_download_and_import(self):
        with Workdir() as root:
            src = self.gateway(root / "source")
            status, _, created = src.api("POST", "/api/v1/apps", {"id": "notes"})
            self.assertEqual(status, 201, created)
            self.assertNotIn("superuser", created)
            # D58: the active release carries a plain-text note into the archive.
            status, _, uploaded = http(src.port, "POST", "/api/v1/apps/notes/releases", MGMT_HOST,
                                       zip_release("notes-v1"), BOOTSTRAP,
                                       {"Content-Type": "application/zip", "X-Release-Notes": NOTE})
            self.assertEqual((status, uploaded["release"]["release_notes"]), (201, NOTE), uploaded)
            self.assertEqual(src.set_vars("notes", {"NOTES_GREETING": {"value": "hello"}})[0], 200)
            status, _, body = src.activate("notes", "1.0.0")
            self.assertEqual(status, 200, body)
            with src.db() as db:
                source_identity = db.execute("SELECT identity FROM delegated_admin WHERE app_id='notes'").fetchone()[0]
            status, _, blob = export(src)
            self.assertEqual(status, 200, (blob[:300], src.log_tail(30000)))
            with zipfile.ZipFile(io.BytesIO(blob)) as z:
                self.assertEqual(json.loads(z.read("backup.json"))["release_notes"], NOTE)
                database = root / "exported.db"
                database.write_bytes(z.read("pb_data/data.db"))
            with sqlite3.connect(database) as db:
                self.assertEqual(db.execute("SELECT count(*) FROM _superusers").fetchone()[0], 1)
            dst = self.gateway(root / "destination", DEST_BASE, DEST_KEY)
            status, _, imported = import_app(dst, blob)
            self.assertEqual(status, 201, imported)
            status, _, releases = dst.api("GET", "/api/v1/apps/notes/releases", key=DEST_KEY)
            self.assertEqual([(r["version"], r["release_notes"]) for r in releases["releases"]],
                             [("1.0.0", NOTE)], releases)
            # Backward compatibility: an archive written before D58 (no `release_notes`
            # key at all) imports exactly as it always did, with no note invented.
            legacy = rebuild_zip(blob)
            with zipfile.ZipFile(io.BytesIO(legacy)) as z:
                meta = json.loads(z.read("backup.json"))
            meta.pop("release_notes")
            legacy_zip = io.BytesIO()
            with zipfile.ZipFile(io.BytesIO(blob)) as old, zipfile.ZipFile(legacy_zip, "w") as new:
                for name in old.namelist():
                    data = json.dumps(meta).encode() if name == "backup.json" else old.read(name)
                    new.writestr(name, data)
            status, _, legacy_app = import_app(dst, legacy_zip.getvalue(), id="legacynote")
            self.assertEqual(status, 201, legacy_app)
            status, _, legacy_releases = dst.api("GET", "/api/v1/apps/legacynote/releases", key=DEST_KEY)
            self.assertEqual([(r["version"], r["release_notes"]) for r in legacy_releases["releases"]],
                             [("1.0.0", None)], legacy_releases)
            with dst.db() as db:
                destination_identity = db.execute("SELECT identity FROM delegated_admin WHERE app_id='notes'").fetchone()[0]
            self.assertNotEqual(source_identity, destination_identity)
            status, _, body = dst.activate("notes", "1.0.0", DEST_KEY)
            self.assertEqual(status, 200, body)
            self.assertEqual(dst.host(DEST)[0], 200)
            credentials = {"email": "later@example.test", "password": USER_PASSWORD}
            path = "/api/v1/apps/notes/superusers"
            status, _, key = dst.api("POST", "/api/v1/keys", {"name": "app", "scope": {"type": "app", "app": "notes"}}, key=DEST_KEY)
            self.assertEqual(status, 201, key)
            self.assertEqual(dst.api("POST", path, credentials, key=key["token"])[0], 403)
            status, _, result = dst.api("POST", path, credentials, key=DEST_KEY)
            self.assertEqual((status, result), (201, {"email": credentials["email"], "created": True}))
            status, _, result = dst.api("POST", path, credentials, key=DEST_KEY)
            self.assertEqual((status, code(result)), (409, "superuser_exists"))
            self.assertEqual(dst.set_vars("notes", {"PLATFORM_ADMIN_UI": {"value": "on"}}, DEST_KEY)[0], 200)
            self.assertEqual(dst.host(DEST, "POST", "/api/collections/_superusers/auth-with-password",
                                      body={"identity": credentials["email"], "password": USER_PASSWORD})[0], 200)
            with dst.db() as db:
                self.assertEqual(db.execute("SELECT identity FROM delegated_admin WHERE app_id='notes'").fetchone()[0], destination_identity)

    def test_two_hosts_and_vanilla_restore(self):
        from hashlib import sha256
        with Workdir() as root:
            src = self.gateway(root / "source")
            src_key = self.setup_notes(src, schedule=True)
            self.assertEqual(src.upload("notes", zip_release("notes-v2"))[0], 201)
            src_sibling = self.setup_sibling(src)
            record = self.content(src.port, HOST)
            before = worker_pid(src.app_port("notes"))
            for method, path in [("POST", BACKUPS), ("POST", IMPORT)]:
                self.assertEqual(src.api(method, path, key=src_key)[0], 403)
                self.assertEqual(src.api(method, path, key=None)[0], 401)
                s, _, b = src.host(HOST, method, path, key=BOOTSTRAP, headers=FORWARDED)
                self.assertTrue(pocketbase_rejected_auth(s, b), (s, b))  # the app's own PocketBase answers (0.42+: 401 on a foreign token)
                s, _, b = src.host(HOST, method, path, headers=FORWARDED)
                self.assertEqual((s, b.get("status")), (404, 404), "without a token the 404 comes from PocketBase")
            started = time.monotonic()
            s, h, blob = export(src)
            note(self, f"backup and download {len(blob)} bytes in {time.monotonic() - started:.3f} s")
            self.assertEqual((s, h.get("content-type"), h.get("cache-control")), (200, "application/zip", "no-store"), blob[:300])
            self.assertNotEqual(worker_pid(src.app_port("notes")), before)
            self.assert_sibling(src, src_sibling)
            vanilla = root / "vanilla"
            with zipfile.ZipFile(io.BytesIO(blob)) as z:
                meta = json.loads(z.read("backup.json"))
                self.assertEqual((meta["release"], meta["variables"], meta["data"]), ("1.0.0", True, True))
                self.assertEqual(meta["platform_settings"]["PLATFORM_ADMIN_UI"], "on")
                # D109: new apps inherit public egress on; D66's LAN setting remains separate.
                self.assertEqual(meta["platform_settings"]["PLATFORM_EGRESS"], "on")
                self.assertEqual(meta["platform_settings"]["PLATFORM_LAN_EGRESS"], "on")
                self.assertEqual(set(z.namelist()) - {n for n in z.namelist() if n.endswith("/")},
                                 {"backup.json", *meta["files"]})
                # D80: the variables part is plaintext by design; nothing is encrypted.
                self.assertIn(SECRET, {v["value"] for v in json.loads(z.read("variables.json"))})
                for name, digest in meta["files"].items():
                    self.assertEqual(sha256(z.read(name)).hexdigest(), digest)
                for name in z.namelist():
                    self.assertIn(name.split("/")[0], {"backup.json", "release", "pb_data", "variables.json", "identity.json"})
                identity = json.loads(z.read("identity.json"))["identity"]
                z.extractall(vanilla)
            for sensitive in (src_key, BOOTSTRAP):
                self.assertNotIn(sensitive.encode(), blob)
            for sensitive in (SECRET, "portable hello", src_key, BOOTSTRAP):
                self.assertNotIn(sensitive, src.log_tail(10**6))
            src.stop()
            dst = self.gateway(root / "destination", DEST_BASE, DEST_KEY)
            self.assertNotEqual((src.data / "platform.key").read_bytes(), (dst.data / "platform.key").read_bytes())
            sibling = self.setup_sibling(dst)
            started = time.monotonic()
            s, _, imported = import_app(dst, blob)
            note(self, f"import in {time.monotonic() - started:.3f} s")
            self.assertEqual(s, 201, imported)
            self.assertEqual((imported["hostname"], imported["state"]["lifecycle"], imported["state"]["mode"],
                              imported["resources"]["scheduled_jobs"]["status"]), (DEST, "undeployed", "on-demand", "unknown"))
            self.assertEqual(dst.host(DEST)[0], 503)
            for folder, relative in [("release", "releases/1.0.0"), ("pb_data", "pb_data")]:
                self.assertEqual(tree_hash(vanilla / folder), tree_hash(dst.data / "apps/notes" / relative))
            with dst.db() as db:
                self.assertIsNone(db.execute("SELECT 1 FROM cron_schedules WHERE app_id='notes'").fetchone())
                self.assertIsNone(db.execute("SELECT 1 FROM keys WHERE app_id='notes'").fetchone())
            self.assertEqual(dst.api("GET", "/api/v1/apps/notes", key=src_key)[0], 401)
            variables = dst.api("GET", "/api/v1/apps/notes/variables", key=DEST_KEY)[2]
            self.assertNotIn(SECRET, json.dumps(variables))
            vars_by_name = {v["name"]: v for v in variables["variables"]}
            for k, v in {"PLATFORM_ADMIN_UI": "on", "PLATFORM_EGRESS": "on",
                         "PLATFORM_LAN_EGRESS": "on",
                         "PLATFORM_MEMORY_LIMIT": "268435456", "PLATFORM_IDLE_TIMEOUT": "2",
                         "PLATFORM_STORAGE_ALLOWANCE": "unlimited"}.items():
                self.assertEqual(vars_by_name[k]["value"], v)
            releases = dst.api("GET", "/api/v1/apps/notes/releases", key=DEST_KEY)[2]["releases"]
            self.assertEqual([(r["version"], r["active"], r["content_hash"]) for r in releases],
                             [("1.0.0", False, tree_hash(vanilla / "release"))])
            s, _, b = dst.activate("notes", "1.0.0", DEST_KEY)
            self.assertEqual(s, 200, b)
            view = dst.api("GET", "/api/v1/apps/notes", key=DEST_KEY)[2]
            self.assertEqual(view["resources"]["scheduled_jobs"]["status"], "scheduled")
            self.assertIn("sleep is off in host settings", view["resources"]["scheduled_jobs"]["reason"])
            self.assertIsNone(view["resources"]["next_wake_at"])
            self.assertEqual(view["state"]["mode"], "on-demand")
            info = dst.host(DEST, path="/api/notes/info")[2]
            self.assertEqual((info["greeting"], info["secret_sha256"]),
                             ("portable hello", sha256(SECRET.encode()).hexdigest()))
            self.assertEqual(dst.host(DEST, path="/_/")[0], 200)
            self.assert_content(dst.port, DEST, record)
            self.assertEqual(dst.set_vars("notes", {"PLATFORM_ADMIN_UI": {"value": "on"}}, DEST_KEY)[0], 200)
            self.assertEqual(dst.host(DEST, "POST", "/api/collections/_superusers/auth-with-password",
                                     body={"identity": "admin@example.test", "password": SUPERUSER_PASSWORD})[0], 200)
            self.assert_sibling(dst, sibling)
            self.clean(dst, ["notes", "sibling"])
            for data in (True, False):
                for variables in (True, False):
                    app = f"copy{int(data)}{int(variables)}"
                    status, _, result = import_app(dst, blob, id=app, data=data, variables=variables,
                                                   security={"lan_egress": "off"})
                    self.assertEqual(status, 201, result)
                    rows = dst.api("GET", f"/api/v1/apps/{app}/variables", key=DEST_KEY)[2]["variables"]
                    values = {v["name"]: v["value"] for v in rows}
                    self.assertEqual(values["PLATFORM_LAN_EGRESS"], "off")
                    self.assertEqual("NOTES_SECRET" in values, variables)
                    if not variables:
                        self.assertNotIn("NOTES_GREETING", values)
                        self.assertEqual(dst.set_vars(app, {"NOTES_GREETING": {"value": "fresh"}}, DEST_KEY)[0], 200)
                    self.assertEqual(dst.activate(app, "1.0.0", DEST_KEY)[0], 200)
                    host = f"{app}.{DEST_BASE}"
                    self.assertEqual(dst.host(host, path=f"{RECORDS}/{record[0]}")[0], 200 if data else 404)
                    self.assertEqual(dst.host(host, path="/api/notes/info")[2]["greeting"],
                                     "portable hello" if variables else "fresh")
            dst.stop()
            src.start()
            self.assertEqual(src.host(HOST, path=f"{RECORDS}/{record[0]}")[2]["title"], "portable note")
            backup = src.api("GET", BACKUPS)[2]["backups"][0]["id"]
            for data in (True, False):
                for variables in (True, False):
                    self.assertEqual(src.set_vars("notes", {"NOTES_GREETING": {"value": "later"}})[0], 200)
                    self.assertEqual(src.host(HOST, "PATCH", f"{RECORDS}/{record[0]}", body={"title": "later"})[0], 200)
                    status, _, result = src.api("POST", "/api/v1/apps/notes/restores",
                                                {"id": backup, "confirm": True, "data": data, "variables": variables})
                    self.assertEqual(status, 200, result)
                    self.assertEqual(src.host(HOST, path=f"{RECORDS}/{record[0]}")[2]["title"],
                                     "portable note" if data else "later")
                    self.assertEqual(src.host(HOST, path="/api/notes/info")[2]["greeting"],
                                     "portable hello" if variables else "later")
            src.stop()

            # An independent stock PocketBase process, using only extracted native data and release.
            port = free_port()
            release = vanilla / "release"
            with subprocess.Popen([str(POCKETBASE), "serve", f"--http=127.0.0.1:{port}",
                                   f"--dir={vanilla / 'pb_data'}", f"--hooksDir={release / 'pb_hooks'}",
                                   f"--migrationsDir={release / 'pb_migrations'}",
                                   f"--publicDir={release / 'pb_public'}", "--encryptionEnv=TEST_KEY"], stdout=subprocess.DEVNULL,
                                  stderr=subprocess.DEVNULL, env={**os.environ, "HOME": str(vanilla), "TEST_KEY": identity["settings_key"]}) as pb:
                try:
                    wait_for(lambda: http(port, "GET", "/api/health", "127.0.0.1")[0] == 200, 10, "vanilla readiness")
                    self.assert_content(port, "127.0.0.1", record, admin=True)
                finally:
                    pb.terminate()
                    pb.wait(5)

    def test_managed_access_choice_survives_export_import_and_restore(self):
        """D110: the choice travels with an archive's data, an import without data of an off
        archive creates no managed account, and a restore cannot silently bring the account back."""
        with Workdir() as root:
            src = self.gateway(root / "source")
            self.setup_notes(src)

            def humans(gw, host):
                self.assertEqual(gw.host(host)[0], 200)
                s, _, auth = http(gw.port, "POST", "/api/collections/_superusers/auth-with-password", host,
                                  {"identity": "admin@example.test", "password": SUPERUSER_PASSWORD})
                self.assertEqual(s, 200, auth)
                s, _, listed = http(gw.port, "GET", "/api/collections/_superusers/records", host,
                                    headers={"Authorization": auth["token"]})
                self.assertEqual(s, 200)
                return len(listed["items"])

            def newest_backup():
                return src.api("GET", BACKUPS)[2]["backups"][0]["id"]

            def access(enabled):
                s, _, b = src.api("PUT", "/api/v1/apps/notes/managed-access", {"enabled": enabled})
                self.assertEqual((s, b.get("managed_access")), (200, enabled), b)

            self.assertEqual(export(src)[0], 200)
            on_backup = newest_backup()
            access(False)
            s, _, off_blob = export(src)
            self.assertEqual(s, 200)
            off_backup = newest_backup()
            self.assertEqual(humans(src, HOST), 1)
            with zipfile.ZipFile(io.BytesIO(off_blob)) as z:
                self.assertEqual(json.loads(z.read("backup.json"))["platform_settings"]["PLATFORM_MANAGED_ACCESS"], "off")

            # Restoring data that holds the managed account into an app with access off is refused.
            status, _, result = src.api("POST", "/api/v1/apps/notes/restores",
                                        {"id": on_backup, "confirm": True, "data": True, "variables": True})
            self.assertNotEqual(status, 200, result)
            self.assertIn("managed access is off", json.dumps(result))
            self.assertEqual(src.api("GET", "/api/v1/apps/notes")[2]["managed_access"], False)
            self.assertEqual(humans(src, HOST), 1)
            # A configuration-only restore leaves the app's own choice alone.
            status, _, result = src.api("POST", "/api/v1/apps/notes/restores",
                                        {"id": on_backup, "confirm": True, "data": False, "variables": True})
            self.assertEqual(status, 200, result)
            self.assertEqual(src.api("GET", "/api/v1/apps/notes")[2]["managed_access"], False)
            self.assertEqual(humans(src, HOST), 1)
            # A backup taken while off restores off, even after access was created again.
            access(True)
            self.assertEqual(humans(src, HOST), 2)
            status, _, result = src.api("POST", "/api/v1/apps/notes/restores",
                                        {"id": off_backup, "confirm": True, "data": True, "variables": True})
            self.assertEqual(status, 200, result)
            self.assertEqual(src.api("GET", "/api/v1/apps/notes")[2]["managed_access"], False)
            self.assertEqual(humans(src, HOST), 1)
            src.stop()

            dst = self.gateway(root / "destination", DEST_BASE, DEST_KEY)
            for name, data in (("copy-data", True), ("copy-fresh", False)):
                status, _, imported = import_app(dst, off_blob, id=name, data=data)
                self.assertEqual(status, 201, imported)
                self.assertEqual(imported["managed_access"], False)
                with dst.db() as db:
                    row = db.execute("SELECT 1 FROM delegated_admin WHERE app_id=?", (name,)).fetchone()
                self.assertEqual(row is not None, data, "identity rows travel only with data")
                self.assertEqual(dst.set_vars(name, {"NOTES_GREETING": {"value": "x"}, "PLATFORM_ADMIN_UI": {"value": "on"}}, DEST_KEY)[0], 200)
                self.assertEqual(dst.activate(name, "1.0.0", DEST_KEY)[0], 200)
                host = f"{name}.{DEST_BASE}"
                if data:
                    self.assertEqual(humans(dst, host), 1)
                else:
                    self.assertEqual(dst.host(host)[0], 200)
                    s, _, b = dst.api("POST", f"/api/v1/apps/{name}/superusers",
                                      {"email": "fresh@example.test", "password": "synthetic-superuser-pw-1"}, key=DEST_KEY)
                    self.assertEqual(s, 201, b)

    def test_app_creating_key_imports_take_host_defaults_not_archived_settings(self):
        """D142: a Create apps key gains nothing from an archive's host-only settings;
        a host key's import of the same archive still carries them."""
        with Workdir() as root:
            src = self.gateway(root / "source")
            self.setup_notes(src)
            self.assertEqual(src.set_vars("notes", {
                "PLATFORM_MODE": {"value": "always-on"}, "PLATFORM_EXEC_TIMEOUT": {"value": "99"},
                "PLATFORM_EGRESS": {"value": "off"}, "PLATFORM_NOTIFY": {"value": "off"},
                "PLATFORM_STORAGE_ALLOWANCE": {"value": "1073741824"}})[0], 200)

            def settings(gw, app, key):
                s, _, b = gw.api("GET", f"/api/v1/apps/{app}/variables", key=key)
                self.assertEqual(s, 200, b)
                return {v["name"]: v["value"] for v in b["variables"]
                        if v["reserved"] and not v["read_only"]}

            archived = settings(src, "notes", BOOTSTRAP)
            # Over the smallest allowance a host can set, for the last check.
            storage = src.data / "apps/notes/pb_data/storage"
            storage.mkdir(exist_ok=True)
            (storage / "filler").write_bytes(bytes(2 * 1024 * 1024))
            status, _, on_blob = export(src)
            self.assertEqual(status, 200)
            s, _, b = src.api("PUT", "/api/v1/apps/notes/managed-access", {"enabled": False})
            self.assertEqual(s, 200, b)
            status, _, off_blob = export(src)
            self.assertEqual(status, 200)
            src.stop()

            dst = self.gateway(root / "destination", DEST_BASE, DEST_KEY)
            defaults = {"egress": True, "lan_egress": False, "admin_ui": False, "managed_access": True,
                        "mode": "on-demand", "idle_timeout": 600, "exec_timeout": 45,
                        "storage_allowance": "2147483648", "memory_limit": "536870912"}

            def set_defaults(**changes):
                s, _, b = dst.api("PATCH", "/api/v1/host/settings",
                                  {"application_defaults": {**defaults, **changes}}, key=DEST_KEY)
                self.assertEqual(s, 200, b)

            set_defaults()
            s, _, b = dst.api("POST", "/api/v1/keys", {"name": "creator", "scope": {
                "type": "apps", "apps": [], "app_management": {"create_apps": True, "max_apps": 10}}},
                key=DEST_KEY)
            self.assertEqual(s, 201, b)
            key = b["token"]
            s, _, b = dst.api("POST", "/api/v1/apps", {"id": "plain", "mode": "always-on"}, key=key)
            self.assertEqual(s, 201, b)
            created = settings(dst, "plain", DEST_KEY)
            self.assertNotEqual(created, archived)

            for override in ({"security": {"lan_egress": "on"}}, {"security": {}}, {"hostnames": []},
                             {"superuser": {"email": "x@example.test", "password": USER_PASSWORD}}):
                status, _, b = import_app(dst, on_blob, key=key, id="refused", data=False, **override)
                self.assertEqual((status, code(b)), (403, "forbidden_scope"), b)
            self.assertEqual(dst.api("GET", "/api/v1/apps/refused", key=DEST_KEY)[0], 404)

            # A setting this gateway has never heard of is not read either.
            with zipfile.ZipFile(io.BytesIO(on_blob)) as z:
                meta = json.loads(z.read("backup.json"))
            crafted = rebuild_zip(on_blob, meta_patch={"platform_settings": {
                **meta["platform_settings"], "PLATFORM_FUTURE_GRANT": "on"}})
            for name, data in (("copy-data", True), ("copy-fresh", False)):
                status, _, imported = import_app(dst, crafted, key=key, id=name, data=data)
                self.assertEqual(status, 201, imported)
                self.assertEqual(imported["managed_access"], True)
                self.assertEqual(settings(dst, name, DEST_KEY), created)
                self.assertEqual(dst.set_vars(name, {"PLATFORM_LAN_EGRESS": {"value": "on"}}, key)[0], 403)
                s, _, b = dst.api("GET", f"/api/v1/apps/{name}/variables", key=key)
                ordinary = {v["name"]: (v["value"], v["secret"]) for v in b["variables"] if not v["reserved"]}
                self.assertEqual(ordinary, {"NOTES_GREETING": ("portable hello", False),
                                            "NOTES_SECRET": (None, True)})
                s, _, b = dst.activate(name, "1.0.0", key)
                self.assertEqual(s, 200, b)
            status, _, imported = import_app(dst, on_blob, id="hosted")
            self.assertEqual(status, 201, imported)
            self.assertEqual(settings(dst, "hosted", DEST_KEY), archived)

            def superusers(name):
                host = f"{name}.{DEST_BASE}"
                self.assertEqual(dst.set_vars(name, {"PLATFORM_ADMIN_UI": {"value": "on"}}, DEST_KEY)[0], 200)
                self.assertEqual(dst.host(host)[0], 200)
                s, _, auth = http(dst.port, "POST", "/api/collections/_superusers/auth-with-password", host,
                                  {"identity": "admin@example.test", "password": SUPERUSER_PASSWORD})
                self.assertEqual(s, 200, auth)
                s, _, listed = http(dst.port, "GET", "/api/collections/_superusers/records", host,
                                    headers={"Authorization": auth["token"]})
                self.assertEqual(s, 200, listed)
                return len(listed["items"])

            # The managed account that came with the data follows the host's choice as well.
            for name, blob, enabled, accounts in (("turned-off", on_blob, False, 1),
                                                  ("turned-on", off_blob, True, 2)):
                set_defaults(managed_access=enabled)
                status, _, imported = import_app(dst, blob, key=key, id=name)
                self.assertEqual(status, 201, imported)
                self.assertEqual(imported["managed_access"], enabled)
                wait_for(lambda: dst.api("GET", f"/api/v1/apps/{name}", key=DEST_KEY)[2]
                         ["managed_access_pending"] is None, seconds=30, what="managed access settled")
                s, _, b = dst.activate(name, "1.0.0", DEST_KEY)
                self.assertEqual(s, 200, b)
                self.assertEqual(superusers(name), accounts)

            # The host's storage allowance is the one enforced, not the archived one.
            set_defaults(storage_allowance="1048576")
            status, _, b = import_app(dst, on_blob, key=key, id="too-big")
            self.assertEqual((status, code(b)), (507, "storage_allowance_exceeded"), b)

    def test_rejected_restores_clean_staging_and_preserve_sibling(self):
        with Workdir() as root:
            src = self.gateway(root / "source")
            src.create_app("empty")
            self.assertEqual(code(src.api("POST", "/api/v1/apps/empty/backups", {})[2]), "app_undeployed")
            self.setup_notes(src)
            s, _, blob = export(src)
            self.assertEqual(s, 200, blob[:300])
            src.stop()
            dst = self.gateway(root / "destination", DEST_BASE, DEST_KEY)
            sibling = self.setup_sibling(dst)
            bad_settings = json.loads(zipfile.ZipFile(io.BytesIO(blob)).read("backup.json"))["platform_settings"]
            bad_settings["PLATFORM_IDLE_TIMEOUT"] = "no"
            small_allowance = {**bad_settings, "PLATFORM_IDLE_TIMEOUT": "2", "PLATFORM_STORAGE_ALLOWANCE": "1048576"}
            too_much = rebuild_zip(blob, {"pb_data/synthetic.bin": b"x" * (1024 * 1024)},
                                   {"platform_settings": small_allowance}, repair_hashes=True)
            cases = [
                (b"ordinary truncated file", {}, 422, "archive_invalid"),
                (rebuild_zip(blob, {"readme.txt": b"unexpected"}), {}, 422, "archive_invalid"),
                (rebuild_zip(blob, {"release/pb_public/index.html": b"changed"}), {}, 422, "integrity_failed"),
                (rebuild_zip(blob, meta_patch={"pocketbase": "0.0.1"}), {}, 422, "incompatible_runtime"),
                (rebuild_zip(blob, meta_patch={"platform_settings": bad_settings}), {}, 422, "validation_failed"),
                # The retired passphrase export format is not read any more.
                (rebuild_zip(blob, {"export.json": b"{}", "variables.age": b"x"}), {}, 422, "archive_invalid"),
                (rebuild_zip(blob, meta_patch={"variables": False}), {}, 422, "integrity_failed"),
                (rebuild_zip(blob, meta_patch={"data": False}), {}, 422, "integrity_failed"),
                (blob, {"id": "sibling"}, 409, "app_exists"),
                (blob, {"hostnames": ["sibling.example.test"]}, 409, "hostname_taken"),
                (blob, {"hostnames": [MGMT_HOST]}, 409, "hostname_taken"),
                (blob, {"superuser": {"email": "admin@example.test", "password": USER_PASSWORD}}, 422, "validation_failed"),
                (blob, {"superuser": {"email": "ADMIN@example.test", "password": USER_PASSWORD}}, 422, "validation_failed"),
                (too_much, {}, 507, "storage_allowance_exceeded"),
            ]
            for data, options, status, error in cases:
                s, _, b = import_app(dst, data, **options)
                self.assertEqual((s, code(b)), (status, error), b)
                self.clean(dst, ["sibling"])
                self.assert_sibling(dst, sibling)

            # Reject before staging and then after an upload fits but its extracted tree does not.
            free = dst.api("GET", "/api/v1/host/status", key=DEST_KEY)[2]["free_bytes"]
            for floor in (2**32, free - (len(blob) + 96 * 1024)):
                self.assertEqual(dst.api("PATCH", "/api/v1/host/settings", {"storage_floor_bytes": floor}, key=DEST_KEY)[0], 200)
                s, _, b = import_app(dst, blob)
                self.assertEqual((s, code(b)), (507, "insufficient_storage"), b)
                self.clean(dst, ["sibling"])
                self.assert_sibling(dst, sibling)
            self.assertEqual(dst.api("PATCH", "/api/v1/host/settings", {"storage_floor_bytes": 0}, key=DEST_KEY)[0], 200)
            s, _, b = import_app(dst, blob, data=False, id="copy", hostnames=["copy.example.test"],
                                 superuser={"email": "added@example.test", "password": USER_PASSWORD})
            self.assertEqual(s, 201, b)
            self.assertEqual(dst.activate("copy", "1.0.0", DEST_KEY)[0], 200)
            self.assertEqual(dst.set_vars("copy", {"PLATFORM_ADMIN_UI": {"value": "on"}}, DEST_KEY)[0], 200)
            for email, password in [("added@example.test", USER_PASSWORD)]:
                self.assertEqual(dst.host("copy.example.test", "POST", "/api/collections/_superusers/auth-with-password",
                                         body={"identity": email, "password": password})[0], 200)
            self.assert_sibling(dst, sibling)

    def test_copy_failure_disconnect_and_crash_recovery(self):
        with Workdir() as root, concurrent.futures.ThreadPoolExecutor(max_workers=3) as pool:
            gw = self.gateway(root / "source")
            self.setup_notes(gw, hold=True)
            sibling = self.setup_sibling(gw)
            app = gw.data / "apps" / "notes"
            intent = lambda: gw.api("GET", "/api/v1/apps/notes/active")[2]["in_progress"]

            def start_export():
                marker = app / "tmp" / "worker" / "holding"
                marker.unlink(missing_ok=True)
                held = pool.submit(gw.host, HOST, "GET", "/api/notes/hold")
                wait_for(marker.exists, 5, "ordinary request draining")
                result = pool.submit(export, gw)
                wait_for(intent, 5, "export maintenance")
                return held, result

            held, result = start_export()
            self.assert_sibling(gw, sibling)
            self.assertEqual(gw.api("PATCH", "/api/v1/host/settings", {"storage_floor_bytes": 2**32})[0], 200)
            self.assertEqual(held.result(5)[0], 200)
            s, _, blob = result.result(10)
            self.assertEqual((s, code(json.loads(blob))), (507, "insufficient_storage"))
            self.assertFalse(intent())
            self.assertEqual(gw.host(HOST)[0], 200)
            self.assertEqual(gw.api("GET", "/api/v1/apps/notes")[2]["state"]["mode"], "on-demand")
            self.assertFalse(list((app / "tmp").glob("staging-*")))
            self.assert_sibling(gw, sibling)
            self.assertEqual(gw.api("PATCH", "/api/v1/host/settings", {"storage_floor_bytes": 0})[0], 200)

            # A complete export request can disconnect during maintenance.
            marker = app / "tmp" / "worker" / "holding"
            marker.unlink(missing_ok=True)
            held = pool.submit(gw.host, HOST, "GET", "/api/notes/hold")
            wait_for(marker.exists, 5, "ordinary request in flight")
            data = json.dumps({}).encode()
            with socket.create_connection(("127.0.0.1", gw.port)) as client:
                client.sendall(f"POST {BACKUPS} HTTP/1.1\r\nHost: {MGMT_HOST}\r\nAuthorization: Bearer {BOOTSTRAP}\r\n"
                               f"Content-Type: application/json\r\nContent-Length: {len(data)}\r\n\r\n".encode() + data)
                wait_for(intent, 5, "export accepted before disconnect")
            self.assertEqual(held.result(5)[0], 200)
            wait_for(lambda: not intent() and not list((gw.data / "apps").glob(".portable-*")),
                     10, "disconnected export restoration and cleanup")
            self.assertEqual(gw.host(HOST)[0], 200)

            # Interrupt an import upload before its final multipart boundary.
            body, media = import_body(b"x" * (512 * 1024))
            with socket.create_connection(("127.0.0.1", gw.port)) as client:
                client.sendall(f"POST {IMPORT} HTTP/1.1\r\nHost: {MGMT_HOST}\r\nAuthorization: Bearer {BOOTSTRAP}\r\n"
                               f"Content-Type: {media}\r\nContent-Length: {len(body)}\r\n\r\n".encode() + body[:32768])
                wait_for(lambda: list((gw.data / "apps").glob(".portable-*")), 5, "import staging during upload")
            wait_for(lambda: not list((gw.data / "apps").glob(".portable-*")), 5, "disconnected upload cleanup")
            self.clean(gw, ["notes", "sibling"])

            # Move the floor while an accepted upload is actively staging.
            with socket.create_connection(("127.0.0.1", gw.port), timeout=10) as client:
                client.sendall(f"POST {IMPORT} HTTP/1.1\r\nHost: {MGMT_HOST}\r\nAuthorization: Bearer {BOOTSTRAP}\r\n"
                               f"Content-Type: {media}\r\nContent-Length: {len(body)}\r\n\r\n".encode() + body[:32768])
                wait_for(lambda: list((gw.data / "apps").glob(".portable-*/in.zip")), 5, "archive spooling")
                self.assertEqual(gw.api("PATCH", "/api/v1/host/settings", {"storage_floor_bytes": 2**32})[0], 200)
                client.sendall(body[32768:65536])
                response = httpc.HTTPResponse(client)
                response.begin()
                self.assertEqual((response.status, code(json.loads(response.read()))), (507, "insufficient_storage"))
            self.assertEqual(gw.api("PATCH", "/api/v1/host/settings", {"storage_floor_bytes": 0})[0], 200)
            self.clean(gw, ["notes", "sibling"])
            self.assert_sibling(gw, sibling)

            held, result = start_export()
            gw.kill()
            for future in [held, result]:
                with self.assertRaises((OSError, httpc.HTTPException)):
                    future.result(8)
            # Model leftovers from an interrupted import at the filesystem publication boundary.
            (gw.data / "apps" / "interrupted-import").mkdir()
            (gw.data / "apps" / ".portable-interrupted").mkdir()
            gw.start()
            view = gw.api("GET", "/api/v1/apps/notes/active")[2]
            # D59: an interrupted backup is cleared without rewriting the activation history.
            self.assertEqual((view["in_progress"], view["active_version"], view["last"]["outcome"]),
                             (False, "1.0.0", "activated"))
            self.assertFalse(list((app / "tmp").glob("staging-*")))
            self.clean(gw, ["notes", "sibling"])
            self.assertEqual(gw.host(HOST)[0], 200)
            self.assertEqual(gw.host("sibling.example.test", path=f"{RECORDS}/{sibling[2]}")[0], 200)
