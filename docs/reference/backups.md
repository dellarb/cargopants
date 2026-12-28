# Backups

One-app backups: local ZIP archives or a remote Restic repository. To copy the
whole host, see [the production guide](production.md#back-up-the-host).

## Local backups (D59)

Backup policy is host-level (D83): the dashboard **Backups** page holds named
schedules and the deploy policy (API: `/api/v1/backup-schedules`,
`/api/v1/backup-deploy`). Deploy backups are on by default for every app, three
kept. The first deploy has no release to capture. You can exclude apps or disable
the policy. Replacing an active release always requires a full checkpoint if
either release uses a custom runtime (D135). Runtime upgrades independently
require a manual checkpoint (D84). No schedule exists until you add one. Schedules read their cron in the host
timezone: the `timezone` host setting (dashboard **Host** page), else the server's `TZ` (needs
tzdata), else UTC; the page shows which. Changing the setting restarts each schedule from now.
The dashboard shows all times in the set zone. PocketBase app cron jobs are not affected.
Local ZIP is the default on both new and upgraded hosts. It writes a
plain ZIP under `/data/backups` on the existing mount. Change the host-wide
destination on **Backups → Backup settings**. See
[Remote Restic](#remote-restic-d106) for setup and recovery.

- **Layout.** `/data/backups/<app>/<trigger>/<backup id>.zip`, with the trigger
  `scheduled`, `pre_activation` (the Deploy type) or `manual`. Directories are `0700`, archives
  `0600`, owned by the platform user (`10001`). App workers run as their own
  identity and cannot read them. A host key can download or delete an archive
  (dashboard **Backups** card), and the same archive imports as a new app.
- **What is in one (D80).** The active release and the app settings always;
  the app's variables (plaintext, secret ones included) and its `pb_data` are
  optional, chosen per manual archive and per schedule, both on by default
  (a deploy backup always holds both).
- **Storage cost is a full copy each time.** Archives are not deduplicated or
  compressed beyond ZIP's stored entries: a backup is roughly as large as that
  app's `pb_data` plus its active release tree. Count-based rotation is per app:
  each schedule keeps its own newest `keep` archives, the deploy policy keeps its
  own count, and manual archives are never pruned; older ones are deleted only
  after a new archive has been written and verified. Deleting or disabling a
  schedule keeps what it made. The storage total counts local ZIPs only.
- **How large (D133).** Free disk space and time set the limit. The backup needs
  as much free space as the app's data, on top of the host free-space floor
  (`storage_floor_bytes`), and a restore needs the same again. Writing the copy may take 10
  minutes: a 4.5 GiB app took 74 s on an ordinary disk. An app may have 200,000 files and
  folders; PocketBase makes three for each uploaded file.
- **It is measured before the app stops.** A backup that cannot fit is refused
  while the app keeps running. A deploy then answers `422 deploy_backup_impossible`
  and changes nothing.
- **Uploading an archive has lower limits.** Import takes 3 GiB in total, 20,000
  entries and 1 GiB per file. A larger backup restores from **Backups** on the
  host that made it, or through Remote Restic on another one.
- **Downtime.** The gateway reads the stopped app directly without a second
  data copy or provisioning runs. The app enters
  `maintenance` (new requests get `503`, deploys and restores get `409`),
  ordinary requests drain for at most 5 s, and the worker is stopped with its
  normal graceful signal. On-demand apps that were not running stay asleep;
  always-on apps and apps that were serving are restarted afterwards. A
  PocketBase cron job running at that moment is interrupted exactly as on any
  other stop (PocketBase does not catch up). Expect one pause per scheduled run
  while the copy is written, longest for the largest `pb_data`.
- **Encryption.** Local ZIPs and downloads are **not encrypted** and there is no passphrase:
  like the native `pb_data` they contain account records and password hashes,
  and with the variables part every secret in plaintext. Anyone who can read the
  data mount, a downloaded file or a copy of either can read them. Protect the
  mount and any copy with host permissions or your own encryption; Remote Restic encrypts repository contents before upload.
- **Restore.** Restoring is manual and confirmed: `POST
  /api/v1/apps/<id>/restores` with the exact 64-character backup ID and
  `confirm: true` (the dashboard shows the capture time, release and a
  newer-writes warning first, and lets you choose the archive's variables and
  data). It verifies the archive, a consistent PocketBase database and the
  release pair, keeps the original until the restored pair starts, and rolls
  release, data, configuration, identity and variables back on failure.
  Host settings, routes and management keys remain local.
- **Migration.** Take new backups after upgrading. Legacy ZIPs remain downloadable
  until rotation but cannot supply missing credentials. Import a trusted v2 or v3 ZIP
  with `options` set to `{}` for a full clone. Use `{"data":false,"variables":false}`
  for a clean template. Both retain access settings; backup policy is host state and never travels. Use
  `security` to override network and admin access before activation. A full clone
  keeps authentication state and can access the same external services. Copy
  external objects separately. For standalone PocketBase, extract the ZIP privately
  and pass the `identity.settings_key` from `identity.json` via an environment
  variable named by `--encryptionEnv` when present.
- **Interruptions.** An interrupted restore is rolled back at the next start
  (a `.restore-old` directory is restored over the staged data), stale staging
  directories and incomplete `.incoming-*` files and trees are removed, and archives
  whose history row is gone are deleted. An interrupted *backup* leaves
  nothing: the temporary file is removed and no history entry or rotation
  happens.

## Remote Restic (D106)

The gateway image includes the Restic CLI. Supply an existing REST service
with a dedicated repository path. Use HTTPS with a trusted certificate.
Plain HTTP exposes access credentials and traffic metadata in transit.

1. Save the repository URL, REST username and password (if required), and
   **repository password** in a separate recovery store. Losing that password
   can make all snapshots unreadable. Host encryption keys cannot replace it.
2. Choose **Backups → Backup settings → Remote Restic**. Enter an HTTP(S)
   URL such as `https://backups.example.com/apps/` without credentials, query
   or fragment. Supply the access pair together or leave both blank.
3. Save. The gateway opens the repository and initializes it only if Restic
   reports it missing during configuration. A failed check leaves the current
   destination unchanged. Check the path carefully before saving.
4. Create a full manual backup with variables and data. Verify the **Remote
   Restic** label, then rehearse recovery on an isolated host.

The URL and passwords are sealed as host settings. Local ZIP keeps the saved
connection unless you explicitly clear it. Clearing or replacing the connection
does not remove snapshots. Reconnect the original repository to download,
restore or delete its backups. Each row keeps its capture-time label. Notes
are local metadata. Download always produces a **plaintext ZIP**.

Manual and scheduled captures pause the worker only through staging. The
gateway resumes prior service while holding the app operation lock through
upload. Restic reads the private staged files directly, including the release,
manifest and selected data and variables. Reserve space for the full stage.
Restoring needs space for a temporary ZIP and the extracted tree. A required
deploy backup waits for successful upload before promotion. Failure triggers
the existing backup alert if subscribed, without a local fallback. An interrupted
or partial upload may leave an unrecorded snapshot. Inspect it before use.

Rotation counts local ZIPs and each repository separately. Automatic removal
uses only recorded snapshot IDs belonging to that app and schedule or deploy
policy. Manual backups stay until deleted. The remote size is logical before
deduplication. Deleting a snapshot uses `restic forget`. Schedule repository
maintenance (`restic check` and `restic prune`) separately to check integrity and
reclaim unreferenced storage. Deleting an app removes its local history and
ZIPs but leaves remote snapshots available for independent recovery.

### Application identity and repository history (D112)

Each installation assigns a unique, immutable UUID to every app. Under
**Backups → Recover from repository**, expand **Current applications** to
manage recorded backups or **Other applications** to recover an unlinked
snapshot. Expand a group to compare capture dates and originating hosts.
Matching uses only the UUID. Reusing an ID leaves old snapshots unlinked.
Automatic rotation touches only recorded backups for the current identity.

Restic records the management URL (`https://<management host>`) as hostname,
plus the archive's identity block as tags, field for field with its
`backup.json`: `app-backup-v3`, `app-uuid=`, `app=`, `trigger=`, `release=`,
`pocketbase=`, `captured_at=`, `variables=` and `data=` (D113). `restic
snapshots --tag app-backup-v3` therefore lists every managed snapshot, and
`restic snapshots --tag app-backup-v3 --tag release=<version>` or
`--tag trigger=<value>` narrows it. A tag that
disagrees with the archive's metadata when a snapshot is recovered or forgotten
is refused; snapshots from before the unified identity (bare trigger tag) remain
readable. It reuses a parent from the same UUID and caches repository data under
`<data>/backups/.restic-cache`. The cache is disposable. New identities
start without a parent and still benefit from repository deduplication.

### Recover an app on a fresh host

1. Start a clean installation with a supported runtime and set its base domain.
   Keep recovery isolated from production traffic and external integrations.
2. Enter the saved connection and repository password under **Backups →
   Backup settings**. Open **Recover from repository**, expand an app under **Other applications** and choose **Recover app** to read tagged snapshots
   directly from the repository. No old platform database, host key, history
   row or snapshot ID is needed.
3. Select the app and time. Import with data and variables selected for a full
   recovery. A backup can restore only what it captured. Resolve ID conflicts
   by choosing a new ID. Each import starts with a new UUID and empty history.
   The source snapshots remain available. Archived hostnames are never claimed automatically.
4. Review the imported app and activate its stored release. Check readiness,
   database records, uploads, sign-in and variables before changing DNS.
   Reconfigure routes, external storage and host policy separately.

**Independent CLI recovery.** In a private shell, inject `RESTIC_REPOSITORY`
(the saved URL prefixed with `rest:`), `RESTIC_PASSWORD`, and, if used,
`RESTIC_REST_USERNAME` and `RESTIC_REST_PASSWORD` from the recovery store.
Avoid putting credentials in command arguments or logs. With Restic and
Python 3 installed, choose a full snapshot ID from the listing.

```sh
set -eu
umask 077
restic snapshots --tag app-backup-v3
read -r snapshot
work=$(mktemp -d)
restic restore "$snapshot" --target "$work/app" --verify
test -f "$work/app/backup.json"
python3 - "$work" <<'PYTHON'
from pathlib import Path
import sys, zipfile
base = Path(sys.argv[1])
root = base / "app"
with zipfile.ZipFile(base / "recovered.zip", "x", zipfile.ZIP_STORED) as archive:
    for path in root.rglob("*"):
        if path.is_symlink() or not (path.is_file() or path.is_dir()):
            raise ValueError("unexpected snapshot entry")
        archive.write(path, path.relative_to(root))
PYTHON
printf '%s\n' "$work/recovered.zip"
```

Use **Apps → Import app** with that ZIP, then follow step 4. Protect and
remove the temporary plaintext directory and ZIP after verification.
