"""D59 local backups with the real gateway, sandbox and pinned PocketBase: an opt-in
scheduled backup of the active release pair, a verified archive, a real restore of data
and uploads that passes readiness, pre-activation capture, and a failed required backup
blocking activation with the previous pair intact."""
import json
import sqlite3
import time
import unittest
import zipfile

from harness import *

BASE = "apps.example.test"
HOST = f"notes.{BASE}"


def write_data(pb_data, marker):
    storage = pb_data / "storage"
    storage.mkdir(parents=True, exist_ok=True)
    (storage / "upload.bin").write_text(marker)
    c = sqlite3.connect(pb_data / "data.db")
    with c:
        c.execute("PRAGMA journal_mode=DELETE")
        c.execute("CREATE TABLE IF NOT EXISTS e2e_marker(name TEXT PRIMARY KEY, value TEXT NOT NULL)")
        c.execute("INSERT OR REPLACE INTO e2e_marker(name, value) VALUES('m', ?)", (marker,))
    c.close()


def read_data(pb_data):
    upload = (pb_data / "storage" / "upload.bin")
    c = sqlite3.connect(pb_data / "data.db")
    row = c.execute("SELECT value FROM e2e_marker WHERE name='m'").fetchone()
    c.close()
    return (row[0] if row else None), (upload.read_text() if upload.exists() else None)


def archive_body(blob, name="notes-backup.zip"):
    boundary = "backup-import-e2e-boundary"
    chunks = [
        f'--{boundary}\r\nContent-Disposition: form-data; name="archive"; filename="{name}"\r\n'
        'Content-Type: application/zip\r\n\r\n'.encode(),
        blob,
        f"\r\n--{boundary}--\r\n".encode(),
    ]
    return b"".join(chunks), f"multipart/form-data; boundary={boundary}"


class LocalBackups(unittest.TestCase):
    def gateway(self, root, **kw):
        gw = Gateway(root / "data", **kw)
        gw.start()
        self.addCleanup(gw.stop)
        return gw

    def provision(self, gw, app="notes"):
        self.assertEqual(gw.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})[0], 200)
        gw.create_app(app)
        return gw

    def release(self, version, fixture="notes-v2"):
        """A notes fixture re-versioned through its manifest (the fixture sets the version)."""
        manifest = json.dumps({"version": version, "pocketbase": "0.43.1",
                               "required_variables": ["NOTES_GREETING"],
                               "name": "Notes", "description": "backup fixture"})
        return zip_release(fixture, {"manifest.json": manifest})

    def deploy(self, gw, app, version):
        fixture = "notes-v1" if version == "1.0.0" else "notes-v2"
        self.assertEqual(gw.upload(app, self.release(version, fixture))[0], 201)
        s, _, b = gw.set_vars(app, {"NOTES_GREETING": {"value": "hello"}})
        self.assertEqual(s, 200, b)
        s, _, b = gw.activate(app, version)
        self.assertEqual((s, b.get("outcome")), (200, "activated"), b)

    def settings(self, gw, app="notes"):
        """The app's backup view: history and the host policies that apply to it."""
        s, _, b = gw.api("GET", f"/api/v1/apps/{app}/backups")
        self.assertEqual(s, 200, b)
        return b

    def schedule(self, gw, **body):
        """Add a host schedule that runs every minute unless told otherwise."""
        s, _, b = gw.api("POST", "/api/v1/backup-schedules", {"name": "every minute", "cron": "* * * * *", **body})
        self.assertEqual(s, 201, b)
        return b

    def release_hashes(self, gw, app="notes"):
        """version -> recorded D8 content hash of every stored release."""
        s, _, body = gw.api("GET", f"/api/v1/apps/{app}/releases")
        self.assertEqual(s, 200, body)
        return {r["version"]: r["content_hash"] for r in body["releases"]}

    def backups_dir(self, gw, app="notes", trigger="scheduled"):
        return gw.data / "backups" / app / trigger

    def wait_for_archive(self, gw, app="notes", seconds=70):
        def one():
            b = self.settings(gw, app)
            return b if b["backups"] else None
        return wait_for(one, seconds=seconds, what=f"a {app} backup archive")

    def test_scheduled_backup_and_restore_round_trip(self):
        with Workdir() as root:
            gw = self.provision(self.gateway(root))
            self.deploy(gw, "notes", "1.0.0")
            pb_data = gw.data / "apps" / "notes" / "pb_data"
            write_data(pb_data, "before")

            sched = self.schedule(gw, keep=1)
            first = self.wait_for_archive(gw)
            row = first["backups"][0]
            self.assertEqual((row["type"], row["release"], row["schedule_id"], row["notes"]),
                             ("scheduled", "1.0.0", sched["id"], "every minute"))
            self.assertRegex(row["id"], r"^[0-9a-f]{64}$")
            self.assertGreater(row["size_bytes"], 0)
            self.assertEqual(row["files"] >= 2, True)
            s, _, listed = gw.api("GET", "/api/v1/backup-schedules")
            self.assertEqual(listed["schedules"][0]["last_result"], "ok", listed)

            # Private archive next to the data, never served over HTTP.
            archive = self.backups_dir(gw) / f"{row['id']}.zip"
            self.assertTrue(archive.is_file(), archive)
            self.assertEqual(archive.stat().st_mode & 0o777, 0o600, "archive mode")
            self.assertEqual(archive.parent.stat().st_mode & 0o777, 0o700, "archive directory mode")
            with zipfile.ZipFile(archive) as z:
                names = z.namelist()
            for expected in ("pb_data/data.db", "pb_data/storage/upload.bin", "release/manifest.json", "backup.json"):
                self.assertIn(expected, names)
            self.assertFalse(any("platform.db" in n for n in names), names)
            s, _, body = gw.api("GET", f"/api/v1/apps/notes/backups")
            self.assertNotIn("password", json.dumps(body).lower())

            # Newer writes, then a deliberate restore of that moment.
            def policy():
                return (gw.api("GET", "/api/v1/backup-deploy")[2],
                        [{k: v for k, v in x.items() if not k.startswith(("last_", "next_"))}
                         for x in gw.api("GET", "/api/v1/backup-schedules")[2]["schedules"]])
            policy_before = policy()
            write_data(pb_data, "after")
            (pb_data / "storage" / "newer.bin").write_text("newer")
            s, _, result = gw.api("POST", "/api/v1/apps/notes/restores",
                                  {"id": row["id"], "confirm": True})
            self.assertEqual((s, result["outcome"]), (200, "restored"), result)
            self.assertEqual(result["previous_release"], "1.0.0")
            self.assertEqual(result["captured_at"], row["created_at"])
            self.assertEqual(policy(), policy_before, "a restore never changes the host's backup policy")
            marker, upload = read_data(pb_data)
            self.assertEqual((marker, upload), ("before", "before"))
            self.assertFalse((pb_data / "storage" / "newer.bin").exists(),
                             "data written after the backup is gone")
            self.assertFalse((gw.data / "apps" / "notes" / ".restore-old").exists())
            self.assertEqual([p.name for p in gw.data.joinpath("apps/notes").glob(".restore-stage-*")], [])

            # The restored pair serves normally.
            s, _, body = gw.host(HOST, "GET", "/")
            self.assertEqual(s, 200, body)

            # Count retention: the second scheduled run replaces the first, per trigger.
            second = wait_for(
                lambda: (lambda b: b if len(b["backups"]) == 1 and b["backups"][0]["id"] != row["id"] else None)(self.settings(gw)),
                seconds=90, what="the older archive to be rotated out")
            newest = second["backups"][0]["id"]
            self.assertEqual([p.name for p in self.backups_dir(gw).glob("*.zip")], [f"{newest}.zip"])
            self.assertFalse((self.backups_dir(gw) / f"{row['id']}.zip").exists())

            # The dashboard exposes the same settings, history and restore flow.
            s, _, js = gw.host(gw.mgmt_host, "GET", "/assets/app.js")
            self.assertEqual(s, 200)
            for needle in ("Backups", "/backups", "/restores", "Restore this backup"):
                self.assertIn(needle, js)

    def test_importing_an_archive_on_an_app_attaches_it_to_that_app(self):
        """D93: the same name is the point; the archive joins the app's backups, then restores."""
        with Workdir() as root:
            gw = self.provision(self.gateway(root))
            self.deploy(gw, "notes", "1.0.0")
            pb_data = gw.data / "apps" / "notes" / "pb_data"
            write_data(pb_data, "before")
            s, _, made = gw.api("POST", "/api/v1/apps/notes/backups", {})
            self.assertEqual(s, 201, made)
            s, _, blob = http(gw.port, "GET", f"/api/v1/apps/notes/backups/{made['id']}/download",
                              MGMT_HOST, None, BOOTSTRAP, timeout=60, raw=True)
            self.assertEqual(s, 200)
            self.assertEqual(gw.api("DELETE", f"/api/v1/apps/notes/backups/{made['id']}")[0], 204)
            write_data(pb_data, "after")

            body, ctype = archive_body(blob)
            s, _, row = http(gw.port, "POST", "/api/v1/apps/notes/backups/import", MGMT_HOST, body,
                             BOOTSTRAP, {"Content-Type": ctype}, timeout=60)
            self.assertEqual((s, row["type"], row["release"], row["notes"], row["variables"], row["data"]),
                             (201, "manual", "1.0.0", "Imported from notes-backup.zip", True, True), row)
            self.assertNotEqual(row["id"], made["id"])
            self.assertEqual([b["id"] for b in self.settings(gw)["backups"]], [row["id"]])
            self.assertTrue((self.backups_dir(gw, trigger="manual") / f"{row['id']}.zip").is_file())

            s, _, result = gw.api("POST", "/api/v1/apps/notes/restores", {"id": row["id"], "confirm": True})
            self.assertEqual((s, result["outcome"]), (200, "restored"), result)
            self.assertEqual(read_data(pb_data), ("before", "before"))

            # Another app's archive is refused, naming where to import it as a new app.
            gw.create_app("other")
            s, _, b = http(gw.port, "POST", "/api/v1/apps/other/backups/import", MGMT_HOST, body,
                           BOOTSTRAP, {"Content-Type": ctype}, timeout=60)
            self.assertEqual(s, 422, b)
            self.assertIn("belongs to app notes", b["error"]["message"])
            self.assertEqual(gw.api("GET", "/api/v1/apps/other/backups")[2]["backups"], [])
            self.assertEqual([p.name for p in gw.data.joinpath("backups").glob(".incoming-*")], [])
            # Not a ZIP, and no archive part.
            junk, ctype2 = archive_body(b"not a zip")
            s, _, b = http(gw.port, "POST", "/api/v1/apps/notes/backups/import", MGMT_HOST, junk,
                           BOOTSTRAP, {"Content-Type": ctype2}, timeout=60)
            self.assertIn(s, (400, 422), b)

    def test_restore_rebuilds_a_missing_or_damaged_release(self):
        """D81: a self-contained archive restores even when the app's own release is gone."""
        with Workdir() as root:
            gw = self.provision(self.gateway(root))
            self.deploy(gw, "notes", "1.0.0")
            pb_data = gw.data / "apps" / "notes" / "pb_data"
            write_data(pb_data, "before")
            self.schedule(gw, keep=2)
            row = self.wait_for_archive(gw)["backups"][0]
            release_dir = gw.data / "apps" / "notes" / "releases" / "1.0.0"
            recorded = self.release_hashes(gw)
            self.assertEqual(list(recorded), ["1.0.0"])
            with zipfile.ZipFile(self.backups_dir(gw) / f"{row['id']}.zip") as z:
                archived = {n[len("release/"):]: z.read(n) for n in z.namelist()
                            if n.startswith("release/") and not n.endswith("/")}
            self.assertIn("manifest.json", archived)

            self.assertEqual(gw.api("PUT", "/api/v1/apps/notes/extensions/pdfium")[0], 200)

            def restore():
                s, _, body = gw.api("POST", "/api/v1/apps/notes/restores",
                                    {"id": row["id"], "confirm": True})
                self.assertEqual(s, 200, body)
                self.assertEqual((body["outcome"], body["release"], body["release_recovered"]),
                                 ("restored", "1.0.0", True), body)
                # D95: extension grants are the host's own and survive a restore unchanged.
                ext = gw.api("GET", "/api/v1/apps/notes/extensions")[2]["extensions"]
                self.assertTrue(next(e["granted"] for e in ext if e["id"] == "pdfium"))
                self.assertEqual(read_data(pb_data), ("before", "before"),
                                 "the archive's data is restored")
                self.assertEqual(self.release_hashes(gw), recorded,
                                 "the same release, rebuilt from the archive")
                for relative, want in archived.items():
                    self.assertEqual((release_dir / relative).read_bytes(), want, relative)
                for native in ("pb_hooks", "pb_migrations", "pb_public"):
                    self.assertTrue((release_dir / native).is_dir(), native)
                self.assertEqual(release_dir.stat().st_mode & 0o777, 0o555, "a sealed release")
                s, _, body = gw.host(HOST, "GET", "/")
                self.assertEqual(s, 200, body)

            # Missing: the row is lost, and startup sweeps the tree that has none. Writes
            # made while the platform is stopped are what a restore of that moment discards.
            gw.stop()
            c = sqlite3.connect(gw.data / "platform.db")
            with c:
                c.execute("DELETE FROM releases WHERE app_id='notes' AND version='1.0.0'")
            c.close()
            write_data(pb_data, "after-loss")
            gw.start()
            self.assertFalse(release_dir.exists(), "a tree without a row is swept at startup")
            restore()

            # Damaged: the stored tree no longer hashes to its row.
            damaged = release_dir / "pb_public" / "index.html"
            damaged.chmod(0o644)
            damaged.write_bytes(b"damaged")
            self.assertEqual(self.release_hashes(gw), recorded, "the row still records it")
            restore()

    def test_pre_activation_backup_and_a_failed_one_blocks_activation(self):
        with Workdir() as root:
            gw = self.provision(self.gateway(root))
            self.deploy(gw, "notes", "1.0.0")
            pb_data = gw.data / "apps" / "notes" / "pb_data"
            write_data(pb_data, "v1")
            s, _, policy = gw.api("GET", "/api/v1/backup-deploy")
            self.assertEqual((s, policy["enabled"], policy["selection"], policy["keep"]), (200, True, "all", 3))

            # Activating a second release captures the pair it replaces, in the same operation.
            self.deploy(gw, "notes", "2.0.0")
            pre = wait_for(lambda: (lambda b: b if b["backups"] else None)(self.settings(gw)),
                           seconds=30, what="a pre-activation backup")
            self.assertEqual((pre["backups"][0]["type"], pre["backups"][0]["notes"]), ("deploy", "v1.0.0 \u2192 v2.0.0"))
            self.assertEqual(pre["backups"][0]["release"], "1.0.0")
            write_data(pb_data, "v2")

            # A required backup that cannot complete blocks activation before the target runs.
            # A link inside pb_data is a data problem only the backup refuses (the archive
            # cannot represent it), so activation itself is otherwise ready to proceed.
            self.assertEqual(gw.upload("notes", self.release("3.0.0"))[0], 201)
            blocker = pb_data / "storage" / "link"
            os.symlink("/etc/hostname", blocker)
            s, _, failure = gw.activate("notes", "3.0.0")
            self.assertEqual((s, failure["error"]["code"]), (422, "activation_failed"), failure)
            record = failure["error"]["details"]["record"]
            self.assertEqual(record["attempted_version"], "3.0.0")
            self.assertEqual(failure["error"]["details"]["active_version"], "2.0.0", failure)
            stages = [e["stage"] for e in failure["error"]["details"]["errors"]]
            self.assertIn("snapshot", stages, failure)
            self.assertFalse(record["data_may_have_changed"], record)
            still = self.settings(gw)["backups"]
            self.assertEqual([r["release"] for r in still], ["1.0.0"], "no incomplete archive is recorded")
            self.assertEqual(read_data(pb_data), ("v2", "v2"), "the data is untouched")
            self.assertIn("cannot be backed up", json.dumps(failure["error"]["details"]["errors"]))
            s, _, app = gw.api("GET", "/api/v1/apps/notes")
            self.assertEqual((app["state"]["active_version"], app["state"]["lifecycle"]), ("2.0.0", "deployed"))
            s, _, body = gw.host(HOST, "GET", "/")
            self.assertEqual(s, 200, "the previous release still serves")

            # Once the data can be copied again, the same activation succeeds and captures
            # the pair it replaces first.
            blocker.unlink()
            s, _, b = gw.activate("notes", "3.0.0")
            self.assertEqual((s, b.get("outcome")), (200, "activated"), b)
            releases = [r["release"] for r in self.settings(gw)["backups"]]
            self.assertEqual(releases[0], "2.0.0", "the newest deploy backup captures v2")
