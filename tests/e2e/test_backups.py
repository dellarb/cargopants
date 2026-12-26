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
        manifest = json.dumps({"version": version, "pocketbase": LATEST,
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

            # A pre-UUID local ZIP still attaches manually. A v3 ZIP cannot
            # bypass the UUID check by losing its identity or reusing an ID.
            import io
            import uuid
            def with_identity(version, identity):
                out = io.BytesIO()
                with zipfile.ZipFile(io.BytesIO(blob)) as source, zipfile.ZipFile(out, "w") as target:
                    for entry in source.infolist():
                        content = source.read(entry)
                        if entry.filename == "backup.json":
                            meta = json.loads(content)
                            self.assertEqual(uuid.UUID(meta.pop("app_uuid")).version, 4)
                            meta["format_version"] = version
                            if identity:
                                meta["app_uuid"] = identity
                            content = json.dumps(meta).encode()
                        target.writestr(entry, content)
                payload, media = archive_body(out.getvalue())
                return http(gw.port, "POST", "/api/v1/apps/notes/backups/import", MGMT_HOST,
                            payload, BOOTSTRAP, {"Content-Type": media}, timeout=60)
            self.assertEqual(with_identity(3, str(uuid.uuid4()))[0], 422)
            self.assertEqual(with_identity(3, None)[0], 422)
            status, _, legacy = with_identity(2, None)
            self.assertEqual(status, 201, legacy)
            self.assertEqual(gw.api("POST", "/api/v1/apps/notes/restores",
                                    {"id": legacy["id"], "confirm": True})[0], 200)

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

            def restore():
                s, _, body = gw.api("POST", "/api/v1/apps/notes/restores",
                                    {"id": row["id"], "confirm": True})
                self.assertEqual(s, 200, body)
                self.assertEqual((body["outcome"], body["release"], body["release_recovered"]),
                                 ("restored", "1.0.0", True), body)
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

            # D133: a required backup that cannot be made refuses the deploy while the app still
            # runs. A link inside pb_data is a problem only the backup has (the archive cannot
            # represent it), so activation itself is otherwise ready to proceed.
            self.assertEqual(gw.upload("notes", self.release("3.0.0"))[0], 201)
            self.assertEqual(gw.host(HOST, "GET", "/")[0], 200)
            running = worker_pid(gw.app_port("notes"))
            self.assertIsNotNone(running)
            blocker = pb_data / "storage" / "link"
            os.symlink("/etc/hostname", blocker)
            s, _, failure = gw.activate("notes", "3.0.0")
            self.assertEqual((s, failure["error"]["code"]), (422, "deploy_backup_impossible"), failure)
            self.assertIn("cannot be backed up", failure["error"]["message"])
            self.assertEqual(worker_pid(gw.app_port("notes")), running, "the app was never stopped")
            still = self.settings(gw)["backups"]
            self.assertEqual([r["release"] for r in still], ["1.0.0"], "no incomplete archive is recorded")
            self.assertEqual(read_data(pb_data), ("v2", "v2"), "the data is untouched")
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

    def test_remote_restic_and_clean_host_recovery(self):
        """Real authenticated REST backend. The only surviving state is off-host."""
        from concurrent.futures import ThreadPoolExecutor
        from test_notifications import CaptureHTTP
        with Workdir() as remote, Workdir() as root:
            port = free_port()
            (remote / ".htpasswd").write_text("operator:$2b$04$VuAy/hElM2t8s3lhYUJpCuDLhMdfSSZphsdnXw7ncbc605x3JSuxy\n")
            server = subprocess.Popen(["restic-rest-server", "--path", str(remote),
                                       "--listen", f"127.0.0.1:{port}"], stderr=subprocess.DEVNULL)
            self.addCleanup(server.wait)
            self.addCleanup(server.kill)
            dest = "/api/v1/backup-destination"
            history = "/api/v1/apps/notes/backups"
            snapshots = "/api/v1/backup-snapshots"
            url = f"http://127.0.0.1:{port}/private-repo/"
            settings = dict(storage="remote_restic", repository_url=url, username="operator",
                            password="synthetic-access", repository_password="separate-recovery-key")
            gw = self.provision(self.gateway(root))
            self.deploy(gw, "notes", "1.0.0")
            data = gw.data / "apps/notes/pb_data"
            secret = "app-value-for-disaster-recovery"
            self.assertEqual(gw.set_vars("notes", {"NOTES_SECRET": {"value": secret, "secret": True}})[0], 200)
            write_data(data, "recover-me")
            self.assertEqual(gw.set_vars("notes", {"PLATFORM_LAN_EGRESS": {"value": "on"},
                                                   "PLATFORM_IDLE_TIMEOUT": {"value": "777"}})[0], 200)
            (data / "storage/zeros").write_bytes(bytes(2 * 1024 * 1024))
            self.assertEqual(gw.api("GET", dest)[2], {"storage": "local_zip", "configured": False})
            local = gw.api("POST", history, {})[2]
            self.assertEqual(local["storage"], "local_zip")
            self.assertEqual(gw.api("PATCH", dest, dict(settings, password="wrong"))[0], 422)
            self.assertFalse((remote / "private-repo/config").exists())
            enabled = {"storage": "remote_restic", "configured": True}
            self.assertEqual(gw.api("PATCH", dest, settings)[2], enabled)
            config = remote / "private-repo/config"
            original = config.read_bytes()
            self.assertEqual(gw.api("PATCH", dest, dict(settings, repository_password="wrong"))[0], 422)
            self.assertEqual(config.read_bytes(), original)
            self.assertEqual(gw.api("GET", dest)[2], enabled)

            # Block the backend until the worker is serving from the live tree again.
            with ThreadPoolExecutor(max_workers=1) as pool:
                server.send_signal(signal.SIGSTOP)
                try:
                    pending = pool.submit(gw.api, "POST", history, {})
                    wait_for(lambda: list((gw.data / "backups").glob(".incoming-*/backup.json")),
                             what="staged directory")
                    wait_for(lambda: gw.host(HOST)[0] == 200, what="serving during upload")
                    self.assertFalse(pending.done())
                    (data / "storage/upload.bin").write_text("newer")
                finally:
                    server.send_signal(signal.SIGCONT)
                status, _, row = pending.result()
            self.assertEqual(status, 201, row)
            self.assertEqual(row["storage"], "remote_restic")
            self.assertEqual(list((gw.data / "backups").glob(".incoming-*")), [])
            env = dict(os.environ, RESTIC_REPOSITORY="rest:" + url, RESTIC_PASSWORD=settings["repository_password"],
                       RESTIC_REST_USERNAME=settings["username"], RESTIC_REST_PASSWORD=settings["password"],
                       TMPDIR=str(root))

            def restic(*args):
                return subprocess.check_output(["restic", "--no-cache", *args], env=env, timeout=30)

            tree = restic("ls", row["id"]).decode()
            self.assertIn("/pb_data/data.db", tree)
            self.assertIn("/release/manifest.json", tree)
            self.assertNotIn(".zip", tree)
            # Another tool can share this repository and use the same host and trigger.
            unrelated = root / "unrelated"
            unrelated.write_text("not managed by this gateway")
            other = json.loads(restic("--json", "--quiet", "backup", "--host", "notes", "--tag",
                                      "scheduled", str(unrelated)))["snapshot_id"]
            schedule = self.schedule(gw, enabled=False, keep=1)
            run = "/api/v1/backup-schedules/" + schedule["id"] + "/run"
            for _ in range(2):
                result = gw.api("POST", run)[2]
                self.assertEqual(result["last_result"], "ok", result)
            retained = json.loads(restic("--json", "snapshots"))
            self.assertIn(other, [s["id"] for s in retained])
            retained = [s for s in retained if s["id"] != other]
            self.assertEqual(len(retained), 2)
            scheduled = next(s for s in retained if "trigger=scheduled" in s["tags"])
            self.assertIn("parent", scheduled)
            self.assertLess(scheduled["summary"]["data_added"], scheduled["summary"]["total_bytes_processed"])
            self.assertEqual(gw.api("PATCH", dest, {"storage": "local_zip"})[2],
                             {"storage": "local_zip", "configured": True})
            gw.stop()
            gw.start()
            rows = self.settings(gw)["backups"]
            self.assertEqual([r["storage"] for r in rows], ["remote_restic", "remote_restic", "local_zip"])
            for backup in (row, local):
                s, _, blob = http(gw.port, "GET", history + "/" + backup["id"] + "/download",
                                  MGMT_HOST, None, BOOTSTRAP, timeout=60, raw=True)
                self.assertEqual(s, 200, blob[:200])
                with zipfile.ZipFile(io.BytesIO(blob)) as archive:
                    self.assertEqual(archive.read("pb_data/storage/upload.bin"), b"recover-me")
            s, _, result = gw.api("POST", "/api/v1/apps/notes/restores", {"id": row["id"], "confirm": True})
            self.assertEqual(s, 200, result)
            self.assertEqual(read_data(data), ("recover-me", "recover-me"))
            self.assertEqual(gw.api("DELETE", history + "/" + scheduled["id"])[0], 204)
            self.assertEqual(gw.api("PATCH", dest, {"storage": "remote_restic"})[2], enabled)
            self.deploy(gw, "notes", "2.0.0")
            deploy = self.settings(gw)["backups"][0]
            self.assertEqual((deploy["type"], deploy["storage"]), ("deploy", "remote_restic"))

            # D113: the remote snapshot's tags are the archive's own identity block, field for
            # field, so a repository listing and a downloaded ZIP say the same thing.
            snapshots_json = json.loads(restic("--json", "snapshots"))
            tagged = next(x for x in snapshots_json if x["id"] == deploy["id"])
            s, _, blob = http(gw.port, "GET", history + "/" + deploy["id"] + "/download",
                              MGMT_HOST, None, BOOTSTRAP, timeout=60, raw=True)
            self.assertEqual(s, 200, blob[:200])
            with zipfile.ZipFile(io.BytesIO(blob)) as archive:
                meta = json.loads(archive.read("backup.json"))
            self.assertEqual(tagged["tags"], [
                "app-backup-v3",
                "app-uuid=" + meta["app_uuid"],
                "app=" + meta["app_id"],
                "trigger=" + meta["trigger"],
                "release=" + meta["release"],
                "pocketbase=" + meta["pocketbase"],
                "captured_at=" + meta["captured_at"],
                "variables=%s" % ("true" if meta["variables"] else "false"),
                "data=%s" % ("true" if meta["data"] else "false"),
            ])

            alerts = CaptureHTTP()
            self.addCleanup(alerts.close)
            self.assertEqual(gw.api("PATCH", "/api/v1/host/notifications", {
                "webhook": {"url": f"http://127.0.0.1:{alerts.port}/hook"}})[0], 200)
            config.rename(remote / "offline")
            self.assertEqual(gw.upload("notes", self.release("3.0.0"))[0], 201)
            s, _, failure = gw.activate("notes", "3.0.0")
            self.assertEqual(s, 422, failure)
            self.assertEqual(failure["error"]["details"]["active_version"], "2.0.0")
            self.assertEqual(gw.host(HOST)[0], 200)
            wait_for(lambda: any('"event":"app.backup_failed"' in c["body"] for c in alerts.captured),
                     what="backup failure webhook")
            self.assertEqual(gw.api("POST", history, {})[0], 500)
            self.assertEqual(gw.api("POST", run)[2]["last_result"], "failed")
            self.assertFalse(config.exists())
            self.assertEqual(len(list((gw.data / "backups").rglob("*.zip"))), 1)
            self.assertEqual(len(self.settings(gw)["backups"]), 3)
            (remote / "offline").rename(config)
            gw.stop()
            for credential in (url, settings["password"], settings["repository_password"]):
                self.assertNotIn(credential, gw.log.read_text())
                self.assertNotIn(credential.encode(), (gw.data / NAMES["PLATFORM_DB_FILE"]).read_bytes())
                self.assertNotIn(credential, json.dumps(alerts.captured))
            shutil.rmtree(gw.data)

            # No host metadata or snapshot ID supplied to the replacement host.
            fresh = self.gateway(root)
            self.assertEqual(fresh.api("PATCH", "/api/v1/host/settings", {"base_domain": BASE})[0], 200)
            self.assertEqual(fresh.api("PATCH", dest, settings)[2], enabled)
            found = fresh.api("GET", snapshots)[2]["snapshots"]
            self.assertEqual(len(found), 2)
            self.assertEqual(found[-1]["app_id"], "notes")
            self.assertTrue(all(s["local_app_id"] is None for s in found))
            self.assertEqual(len({s["app_uuid"] for s in found}), 1)
            self.assertEqual(found[-1]["hostname"], "https://" + MGMT_HOST)
            s, _, imported = fresh.api("POST", snapshots + "/" + found[-1]["id"] + "/import", {})
            self.assertEqual(s, 201, imported)
            self.assertEqual(self.settings(fresh)["backups"], [])
            # D142: a host recovery keeps the archived security settings.
            restored = {v["name"]: v["value"]
                        for v in fresh.api("GET", "/api/v1/apps/notes/variables")[2]["variables"]}
            self.assertEqual((restored["PLATFORM_LAN_EGRESS"], restored["PLATFORM_IDLE_TIMEOUT"]), ("on", "777"))
            self.assertEqual(fresh.activate("notes", "1.0.0")[0], 200)
            self.assertEqual(fresh.api("POST", history, {})[0], 201)
            after = fresh.api("GET", snapshots)[2]["snapshots"]
            self.assertEqual([s for s in after if s["local_app_id"] is None], found)
            self.assertEqual(after[0]["local_app_id"], "notes")
            self.assertNotEqual(after[0]["app_uuid"], found[0]["app_uuid"])
            info = fresh.host(HOST, path="/api/notes/info")[2]
            self.assertEqual((info["version"], info["greeting"], info["secret_sha256"]),
                             ("1.0.0", "hello", hashlib.sha256(secret.encode()).hexdigest()))
            self.assertEqual(read_data(fresh.data / "apps/notes/pb_data"), ("recover-me", "recover-me"))
            # Rehearse the documented CLI route too, independently of the gateway connection.
            recovered = root / "from-cli"
            restic("restore", found[-1]["id"], "--target", str(recovered), "--verify")
            buf = io.BytesIO()
            with zipfile.ZipFile(buf, "w", zipfile.ZIP_STORED) as archive:
                for path in recovered.rglob("*"):
                    self.assertFalse(path.is_symlink())
                    archive.write(path, path.relative_to(recovered))
            from test_phase5 import import_body
            body, media = import_body(buf.getvalue(), id="from-cli")
            status, _, result = fresh.api("POST", "/api/v1/imports", body, headers={"Content-Type": media})
            self.assertEqual(status, 201, result)
            self.assertEqual(fresh.activate("from-cli", "1.0.0")[0], 200)
            self.assertEqual(read_data(fresh.data / "apps/from-cli/pb_data"), ("recover-me", "recover-me"))
            self.assertEqual(fresh.api("PATCH", dest, {"storage": "local_zip", "clear": True})[2],
                             {"storage": "local_zip", "configured": False})

    def test_remote_backup_identity_and_retention(self):
        """A reused name never adopts the old history or its retention."""
        with Workdir() as remote, Workdir() as root:
            port = free_port()
            server = subprocess.Popen(["restic-rest-server", "--no-auth", "--path", str(remote),
                                       "--listen", f"127.0.0.1:{port}"], stderr=subprocess.DEVNULL)
            self.addCleanup(server.wait)
            self.addCleanup(server.kill)
            gw = self.provision(self.gateway(root))
            dest = "/api/v1/backup-destination"
            history = "/api/v1/apps/notes/backups"
            settings = dict(storage="remote_restic", repository_url=f"http://127.0.0.1:{port}/deploy/",
                            repository_password="synthetic-restic-recovery")
            enabled = {"storage": "remote_restic", "configured": True}
            self.assertEqual(gw.api("PATCH", dest, settings)[2], enabled)
            self.deploy(gw, "notes", "1.0.0")
            self.assertEqual(self.settings(gw)["backups"], [])
            import uuid
            snapshots = "/api/v1/backup-snapshots"
            def listed():
                return gw.api("GET", snapshots)[2]["snapshots"]
            schedule = self.schedule(gw, enabled=False, keep=1)
            run = "/api/v1/backup-schedules/" + schedule["id"] + "/run"
            self.assertEqual(gw.api("POST", run)[2]["last_result"], "ok")
            old, = listed()
            self.assertEqual(uuid.UUID(old["app_uuid"]).version, 4)
            self.assertEqual(old["local_app_id"], "notes")
            gw.stop()
            gw.start()
            self.assertEqual(listed(), [old])
            self.assertTrue(any((gw.data / "backups/.restic-cache").iterdir()))
            self.assertIn(gw.api("DELETE", "/api/v1/apps/notes?confirm=notes")[0], (200, 204))
            gw.create_app("notes")
            self.deploy(gw, "notes", "1.0.0")
            for _ in range(2):
                self.assertEqual(gw.api("POST", run)[2]["last_result"], "ok")
            new, unlinked = listed()
            self.assertNotEqual(new["app_uuid"], old["app_uuid"])
            self.assertEqual(unlinked, dict(old, local_app_id=None))
            self.assertEqual(gw.api("POST", snapshots + "/" + old["id"] + "/import", {"id": "copy"})[0], 201)
            self.assertEqual(self.settings(gw, "copy")["backups"], [])
            self.assertEqual(listed(), [new, unlinked])
            # Rewrite tags outside the gateway. A valid UUID alone cannot authorize recovery.
            env = dict(os.environ, RESTIC_REPOSITORY="rest:" + settings["repository_url"],
                       RESTIC_PASSWORD=settings["repository_password"], TMPDIR=str(root))
            subprocess.check_call(["restic", "--no-cache", "tag", "--remove", "app-uuid=" + old["app_uuid"],
                                   "--add", "app-uuid=" + new["app_uuid"], old["id"]], env=env, timeout=30)
            changed = next(s for s in listed() if s["id"] != new["id"])
            self.assertEqual(gw.api("POST", snapshots + "/" + changed["id"] + "/import", {"id": "wrong"})[0], 422)
            self.assertEqual(gw.api("GET", "/api/v1/apps/wrong")[0], 404)
