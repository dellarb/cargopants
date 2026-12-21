# Production deployment

Run [the production Compose file](../compose.production.yaml) with the
[quickstart script](../scripts/quickstart-production.sh). It builds the image
locally and starts one container. Compared with the [local setup](../compose.yaml),
the production configuration adds resource limits, a health check and a restart policy.

On first start, Docker can create the `./data` directory. The gateway initializes
empty storage as root and drops to the supervisor user before listening.
Each app runs under a separate user. See [data ownership](#data-directory-ownership-and-user-namespaces).

Operator environment variables have bare, unprefixed names (D116;
[the naming table](naming.md)): `MANAGEMENT_HOST`, `BOOTSTRAP_KEY` and so on.

## Prerequisites

- Linux with seccomp user notification, WAIT_KILLABLE_RECV and ADDFD
  SETFD support, proc access for the parent broker, and an ephemeral
  port range disjoint from 20000–29999. The launcher and gateway enforce
  these requirements at runtime. Test worker startup before taking traffic.
- Docker with Compose 2.24 or later, reachable daemon, and build-time access to Cargo's
  registry (or its cache) and, for any PocketBase runtime not already present
  under `build/<arch>/runtimes/` with the lock's SHA-256, to the upstream
  download host. `scripts/fetch-pocketbase.sh` can pre-fetch and verify every
  runtime first for an offline build. Nothing is downloaded at run time.
- AMD64 is the supported target; native ARM64 packaging is code-ready
  but ARM64 support is not claimed.
- A hostname without a scheme or port for `MANAGEMENT_HOST`
  (for example `manage.example.com`).

## Isolation and upgrades

Keep the Docker default seccomp profile and both Compose capability lists
as shipped. Select `ISOLATION` in the operator env file. Check
`GET /api/v1/host/status` under `capabilities.isolation` for the requested
mode, active mechanisms and Landlock probe result.

| Mode | UID/GID, permissions, seccomp, no-new-privileges and socket broker | Landlock ABI ≥ 6 | Missing or older Landlock |
| --- | --- | --- | --- |
| `auto` (default) | Required | Used when available | Serve with base controls and report unavailable |
| `standard` | Required | Disabled | Serve with base controls |
| `strict` | Required | Required | Refuse gateway startup |

Once selected, failure to install Landlock refuses the worker. On a host
without Landlock (the `landlock.reason` on the status reports why), choose
`auto` unless you want a definite answer either way: `auto` serves with the
base controls and reports Landlock `unavailable`, `standard` reports it
`disabled`, and `strict` refuses to start at all. Prefer `strict` whenever
the host does offer ABI ≥ 6 or newer. Without Landlock, workers can see
each other's process metadata. Both shipped Compose files restrict `/dev/shm`
to root. See [shared memory](#devshm-isolation) and the
[threat model](threat-model.md#deep-inspection-without-landlock) for details.
Only native AMD64 is supported. A successful host probe alone does not
establish compatibility with all container profiles.

1. Stop the old service. Back up the **entire** data tree offline with
   numeric owners and modes, including the platform DB, key, app data and
   releases. Save external credentials separately. Reserve host IDs
   30000–59999 (or their namespace mappings) for the app identities.
2. Upgrade image and Compose together. The current platform DB schema
   is 24. Migration 24 tracks staged deploy captures and ZIP fallbacks. Migration 23 records the repository for each remote snapshot.
   Existing backups remain local ZIPs and require no changes. Schema 7 assigns stable app IDs in creation order (D49); schema
   8 (D51) copies every app's existing hostname into the routing table as
   its primary, so no URL stops working, then adds each app's generated
   `<app-id>.<app base>` name (the management hostname is the base when no
   app base is set). Startup reports skipped names, including conflicts
   with another app and additions that would exceed 16 names; to make
   room, remove an unused alias and reapply the app base. Schemas 9–19
   and 22 (D59 backup history, D60 multi-app key scopes, D64
   app-management duties, D69 the full Administer-this-app grant, D76
   admin grants, D77 disabled keys, D80/D83 one archive format and
   host-level backup policy, D84 runtime pins, D85 Upload Releases, and
   D103 dropping the extension tables) need no operator action: migration
   22 removes the extension tables with everything they held and touches
   no app data. The gateway normalizes `/data`
   and `apps` to 0711 for traversal, makes control files private, gates
   each app directory and its releases and tmp by its group (0710), and
   transfers `pb_data` and `tmp/worker` to the app (0700). Logs stay
   private to the gateway. Allow time for the first ownership walk. An
   interrupted transfer resumes on startup. Verify status and wake each
   app. Check `GET /api/v1/apps`: `hostnames` lists every name,
   and retained or custom names you no longer want go with
   `DELETE /api/v1/apps/{id}/hostnames/{hostname}` (see
   [reverse-proxy.md](reverse-proxy.md)). New generated names need DNS and
   certificates of your own before clients can use them; the old names keep
   working in the meantime.
3. For rollback stop the new service and restore the complete pre-upgrade
   snapshot and matching credentials before starting the old image with
   its original Compose file. A binary older than the database refuses
   to start against it (the current schema is 24), so there is no
   downgrade in place: hostnames, backups, key scopes and every other
   post-upgrade change exist only in the new DB and are lost by the
   restore (apps then answer on the single hostname they had before D51).
   Changing ownership alone cannot roll back the DB. Restoring only the old DB
   also leaves app-owned data inaccessible to the old gateway. Verify
   the restored `apps/*/pb_data` and `apps/*/tmp` trees belong to 10001:10001
   inside the container. Preserve post-upgrade writes separately before
   restoring, as the snapshot predates them.

## Quickstart

```sh
MANAGEMENT_HOST=manage.example.com scripts/quickstart-production.sh
```

The script builds the runtime image, creates the data directory itself
when it is missing and permitted (mode `0700`, see below; otherwise it
leaves creation to the gateway's early bootstrap on first start), writes
an env file (default `.env`, mode `0600`) holding the management
hostname and a freshly generated bootstrap key, starts the stack
detached, waits until the management hostname answers on the loopback
port, and probes that the runtime user can write the data directory.
It never prints the bootstrap key: save the `BOOTSTRAP_KEY` value
from the env file in your credential store, then remove that line from
the env file and recreate
the container (`docker compose -f compose.production.yaml up -d
--force-recreate`). After first boot the gateway ignores the bootstrap
variable and logs a warning while it is still set.

If you would rather not do that one-time save-and-remove dance, use the
standalone management key instead: put `MANAGEMENT_KEY` in the env
file and keep it (no bootstrap variable at all). It is applied on every
start, and changing it later replaces only that one key. Both credentials —
the encryption key and the management key, including precedence, refusals and
private backup — are described in [credentials.md](credentials.md).

Useful overrides are environment variables, so the same commands work
unattended (CI, a disposable test host, a fresh VPS):

| Variable | Default | Meaning |
| --- | --- | --- |
| `MANAGEMENT_HOST` | *(required)* | Dedicated management hostname. |
| `PLATFORM_DATA_PATH` | `./data` | Host data directory bind-mounted at `/data`. |
| `PLATFORM_DATA_UID` / `PLATFORM_DATA_GID` | `10001` | Host owner the quickstart tries for a data directory it creates itself, and the owner it warns about (see user namespaces below). `docker compose up` on its own initializes a missing/empty directory to the in-container `10001:10001` regardless. |
| `PLATFORM_IMAGE` | `cargopants:runtime` | Image reference for the single platform service. The default is the locally built tag; for a registry install set it to the published reference (see Registry-image installs below). |
| `PLATFORM_ENV_FILE` | `.env` | Env file with the management hostname and (first boot only) the bootstrap key. |
| `PLATFORM_HTTP_PORT` | `8080` | Host loopback port the container publishes. |
| `PLATFORM_MEM_LIMIT`, `PLATFORM_CPUS`, `PLATFORM_PIDS_LIMIT` | see Resource limits | Passed through to Compose interpolation. |
| `COMPOSE_PROJECT_NAME` | Compose default | Project/container naming; set it to run a disposable stack beside another one. |

Re-running the quickstart is safe: an existing env file and data
directory are kept, the image rebuild is cached, and `up -d` is a no-op
when nothing changed.

## Data directory, ownership and user namespaces

- The data directory is the only persistent state (platform DB, app
  data, releases, logs). Point `PLATFORM_DATA_PATH` (default `./data`)
  at a real directory — not a symlink: Docker resolves the configured
  host path when mounting, and the bootstrap refuses a symlink at
  `/data` (it opens the directory `O_NOFOLLOW` and never chases links
  inside it).
- `docker compose up` alone handles first start — one service, no
  initializer service, no custom entrypoint, no manual `mkdir`/`chown`.
  The Compose files let the daemon create a missing host path
  (`create_host_path: true`, which creates it root-owned and empty).
  The image entry point starts as container root with `cap_drop: [ALL]`
  plus exactly `CHOWN`, `DAC_OVERRIDE`, `FOWNER`, `KILL`, `SETPCAP`, `SETGID`
  and `SETUID`, a read-only root filesystem and `no-new-privileges`,
  and the gateway applies exactly these rules — and nothing else —
  before binding any listener or launching any worker:

  | `/data` as mounted | Bootstrap behaviour |
  | --- | --- |
  | Missing (daemon-created, or a single missing path), or an existing **empty** directory | Set owner `10001:10001` (the runtime user) and mode `0711` on that one directory, verified through the opened fd. No recursion: there is nothing inside an empty directory to touch. |
  | **Non-empty** and owned by `10001:10001` | Validate ownership. Startup then applies the D49 layout above. |
  | **Non-empty** but owned by anything else | **Fail**, before changing anything, with the actual owner and host-side recovery guidance. Existing data is never silently `chown`ed/`chmod`ed (recursively or otherwise). |
  | A symlink or not a directory | **Fail** with guidance; nothing is modified. |
  | Ownership cannot be read or changed (unsupported mapping, read-only mount, …) | **Fail** with the mapping recovery guidance below. The platform does not start. |

  Before creating runtime threads the gateway switches to 10001:10001,
  retaining only CHOWN, DAC_OVERRIDE, KILL, SETGID and SETUID in effective,
  permitted and bounding sets. FOWNER and SETPCAP are bootstrap-only.
  The healthcheck drops all capabilities. Direct non-root gateway startup
  refuses because it cannot assign identities. If initialization fails, the
  container exits with the reason in `docker compose logs platform`;
  fix it on the host *outside* the container — on a plain Docker host,
  for example `sudo install -d -m 0700 -o 10001 -g 10001 ./data` for a
  new directory, or `sudo chown 10001:10001 ./data` (the directory
  only; you are fixing the top-level owner of your own restored
  backup) — then re-run `docker compose up -d`. Never make the
  directory world-writable to work around an ownership error.
- **User namespaces change which host UID that is — untested here.**
  With daemon user-namespace remapping or rootless Docker, container
  UID `10001` is mapped to a host UID from the subordinate range, so
  `10001:10001` on the host is *wrong* — the directory must be owned
  by the mapped host UID/GID. Automatic initialization is **not
  claimed** for rootless/user-namespace hosts: if the mapping does not
  cover `10001` and the app range, ownership changes can fail and startup fails closed
  as above. For such hosts, pre-create the host directory owned by
  the mapped pair (mode `0700`; from inside the container that appears
  as `10001:10001`, so the bootstrap then needs no chown), set
  `PLATFORM_DATA_UID`/`PLATFORM_DATA_GID` to the mapped pair for the
  quickstart's creation and ownership check, and rely on the
  quickstart's writability probe (it runs the runtime user against the
  actual mount) as the authoritative test. Rootless/user-owner
  behaviour of the automatic path is **not proven** by the AMD64 UAT.

### What workers can still see without Landlock (trust model)

Per-app identities, the seccomp filter and the socket broker keep apps from
reading, writing, signalling or connecting to each other, and the platform's own
files and API stay out of reach. They do not hide *that* another app exists.
Without Landlock a worker can read another worker's `/proc` command line, status
and `/proc/net/tcp` (data path, port, UID, flags; never a secret) and can `stat`
a path it names exactly, such as `platform.db` or a sibling's app directory
(existence, size, modification time). Landlock (ABI 6) closes the `/proc` views
and the shared directories but has no right to hide a `stat`, so the exact-name
lookups stay visible in every mode. Hiding `/proc` needs `hidepid` or a PID
namespace per worker, which need `CAP_SYS_ADMIN`; the platform will not ask for
it. If apps on one instance must not learn of each other, use `isolation:
strict` on a Landlock-capable kernel and separate instances per trust group
(D68, [threat model](threat-model.md#residual-exposure)).

<a id="devshm-isolation"></a>

### `/dev/shm` without Landlock

Docker mounts the container's `/dev/shm` as a root-owned tmpfs at mode `1777`.
Without Landlock it therefore stays one shared, writable directory for every
app identity: predictable names in it are a cross-app signalling channel, and
a root-owned file another app left there is world-readable. The platform does
not change it. Nothing you mount at `/dev/shm` blocks startup — the check
would have had to decide which mounts are the runtime's own, and every
ordinary one fails it (D52):

- Docker's `/dev/shm` is a **separate tmpfs mount** from `/dev` with a
  different device number, so "same filesystem as the container's `/dev`"
  rejects the normal case.
- Every check that does accept it — "it is tmpfs", "it is a mount", "the
  runtime made it" — also accepts a `volumes: /dev/shm:/dev/shm` bind, which
  may be a host directory shared with another container. A bind shares its
  source's device number, and a host tmpfs is a tmpfs.
- Accepting `1777` as an existing protection is not available either: that
  mode is the exposure.

So the platform documents the limit instead of shipping a rewrite that either
weakens a shared mount or refuses to start on every ordinary host. What that
means for you:

| Setup | What protects `/dev/shm` |
| --- | --- |
| `auto` on a host whose Landlock probe succeeds, or `strict` | Landlock, which denies workers `/dev/shm` entirely. |
| `auto`/`standard` on a host without Landlock, using the shipped Compose files | The Compose `tmpfs:` entry for `/dev/shm` (root-owned, mode `0700`, `noexec,nosuid,nodev`, 64 MiB): workers cannot list, read or create anything there (D68). It adds no capability and nothing in the platform uses `/dev/shm`. |
| The same, with your own Compose file that lacks that entry | Nothing beyond per-app UID/GID. Add the entry below, or keep secrets and inter-app signals out of `/dev/shm`. |
| A `/dev/shm` bind or `tmpfs:` mount of your own | Whatever you configured. The platform neither inspects nor changes it, and makes no promise about it. |

The shipped files carry exactly this, and it is safe to copy into your own:

```yaml
    read_only: true            # keeps /tmp and /var/tmp unwritable for workers
    tmpfs:
      - /dev/shm:rw,noexec,nosuid,nodev,size=64m,mode=0700
```

Keep `read_only: true`: the image's `/tmp` is mode `1777`, and the worker's own
`HOME` and `TMPDIR` are private (`tmp/worker`, `0700`), so nothing needs a shared
temporary directory. Do not add a `tmpfs:` entry for `/tmp`.

This is not a general IPC guarantee either way: POSIX and SysV IPC, `/proc`
metadata, world-readable image files and any host directory you share with
another container are outside even the Landlock layer. See
[residual exposure](threat-model.md#residual-exposure). Do not add
`CAP_SYS_ADMIN`, a mount namespace, `privileged: true` or a `--shm-size` mount
to work around it: none of them changes this, and all of them widen the
container for one mitigation (D49).

### Registry-image installs (no build)

The Compose files take the image reference from `PLATFORM_IMAGE`
(default `cargopants:runtime`, the locally built tag) for the single
platform service. To install from a published registry image instead
of building, copy the standalone production file to the deployment
directory, point `PLATFORM_IMAGE` at the published reference, and
remove the `build:` block from the platform service (with no build
context present, a leftover `build:` would be asked to build):

```sh
mkdir -p /srv/platform && cd /srv/platform
cp </path/to/checkout>/compose.production.yaml .
export PLATFORM_IMAGE=<registry>/<image>:<tag>
# In the copied file, delete these three lines under platform (leave
# its image: ${PLATFORM_IMAGE:-cargopants:runtime} line):
#     build:
#       context: .
#       target: runtime
docker compose -f compose.production.yaml pull
(umask 077; printf 'MANAGEMENT_HOST=%s\nBOOTSTRAP_KEY=%s\n' \
  "manage.example.com" "$(openssl rand -hex 32)" > .env)
docker compose -f compose.production.yaml up -d
```

Save the `BOOTSTRAP_KEY` value written to `.env` in your
credential store (see [credentials.md](credentials.md)), then remove
that line and recreate. If first start fails, the reason is in
`docker compose -f compose.production.yaml logs platform` (the
bootstrap refusal is logged before anything serves).

Pin `PLATFORM_IMAGE` to a digest in real deployments. **The image and
the Compose file must move together**: the native first-boot
initialization and privilege drop live in the gateway binary, so the
registry image must be built from this bootstrap change or later —
an older image paired with `user: "0:0"` would not drop privileges.
(There is no published image yet; nothing is tagged or deployed.)
The disposable-workspace UAT
(`scripts/evidence/compose-first-boot-uat.sh`) exercises exactly this
shape — a copied standalone file with `build:` removed and only a
prebuilt image tag present, no Dockerfile or source tree — for the
missing-default case, plus an image-only `docker run` cold boot.
- Back the directory up before upgrading and treat it as the asset to
  protect; the backup, upgrade and rollback procedure is in the operator-held
  release checklist. An image upgrade never changes an app's PocketBase
  version (D84): each app keeps its pin, and an image that no longer bundles a
  pinned version names the affected apps and stops before database migrations. Move an app to a newer PocketBase explicitly, per app, with
  Upgrade PocketBase on its page (`POST /api/v1/apps/{id}/runtime-upgrade`). The encryption key
  (`<data>/platform.key`, or the `ENCRYPTION_KEY` value you supplied) is
  deliberately not in `platform.db`, so keep the key itself in your credential
  store, separate from the data backups: restoring a data backup without the
  matching key does not start, and no key is ever regenerated over existing
  data. See [credentials.md](credentials.md). Nothing upgrades itself, and
  a rollback is always the previous image plus the matching data backup. Never print the resolved
  Compose configuration of a live deployment (`docker compose config`
  includes env-file values) in bug reports or logs.

## PocketBase compatibility

| Runtime | Deploy, sleep and wake | Archive import | Upgrade | Open PocketBase Admin |
| --- | --- | --- | --- | --- |
| 0.42.3 | Verified | Verified | To 0.43.1 | Normal login |
| 0.43.1 | Verified | Verified | Newest bundled version | One click for eligible apps, otherwise normal login |

The [runtime lock](../pocketbase.lock) identifies the bundled binaries.
One-click sign-in requires healthy managed PocketBase access and a tested dashboard
version; no named superuser is needed. PocketBase can still require normal login, including for MFA.

## Local backups (D59)

Backup policy is host-level (D83): the dashboard **Backups** page holds named
schedules and the deploy policy (API: `/api/v1/backup-schedules`,
`/api/v1/backup-deploy`). Deploy backups are on by default for every app, three
kept; no schedule exists until you add one. Schedules read their cron in the host
timezone, UTC unless the container sets `TZ` (and has tzdata); the page shows which.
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
- **Archive bound.** One archive is limited to 3 GiB total, 20 000 entries and
  1 GiB per file, and every write must leave the host free-space floor
  (host setting `storage_floor_bytes`) plus the measured data size free. Data above the
  bound fails the backup closed (recorded in the app's backup status and its
  lifecycle log) rather than producing an archive the platform cannot restore.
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
**Backups → Repository snapshots**, expand **Current applications** to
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
   Backup settings**. Expand an app under **Other applications** and choose **Recover app** to read tagged snapshots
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

## Managed mail (D108)

Optional and off by default. In **Host → Email** save one authenticated TLS upstream (implicit TLS
on 465, otherwise STARTTLS) and one From address the upstream permits, then **Send test email**.
An app's **Settings → Email** can then switch to host mail, which replaces its own SMTP settings;
switching off disables them. Apps never hold the upstream credential: they send to a relay on
`127.0.0.1:2525` inside the container with their own revocable credential, and the gateway
forwards each message synchronously from that From address. Nothing is queued: while the upstream
is down, apps' sends fail visibly. No port is published and no Compose change is needed. For an
upstream with a private CA, mount the bundle and set `SSL_CERT_FILE` to it for the gateway container.

## HTTPS reverse proxy (out of the box)

The gateway serves plain HTTP on the container port and publishes it on
host loopback only. Put a TLS-terminating reverse proxy on the host in
front of it; the proxy must forward the original `Host` header — that is
the only requirement at the normal port. Minimal stock Caddy example
(edit the names; Caddy runs on the host, not as a platform container):

```caddyfile
manage.example.com {
	reverse_proxy 127.0.0.1:8080
}

# One site per app hostname, or a wildcard with a DNS-01 certificate:
*.example.com {
	tls {
		dns <provider> <credentials>
	}
	reverse_proxy 127.0.0.1:8080
}
```

If your published loopback port is not `8080`, use
`127.0.0.1:${PLATFORM_HTTP_PORT}` in the proxy target instead. See
[reverse-proxy.md](reverse-proxy.md) for wildcard DNS/TLS notes and the
shared-Docker-network variant for a containerised proxy such as Nginx
Proxy Manager (untested there). **The edge must also refuse requests whose
target authority differs from the TLS server name, and `CONNECT`** (for Caddy:
`servers { strict_sni_host on }`): the gateway cannot see those forms once a
stock proxy has rewritten them, so run the check in
[reverse-proxy.md](reverse-proxy.md#the-edge-must-refuse-absolute-form-requests-and-connect)
after every proxy change. Do not expose the plain-HTTP listener
to other machines directly.

**Trusted proxies are optional and off by default.** Leave
`TRUSTED_PROXIES` unset: an ordinary HTTPS proxy that forwards
`Host` needs no platform setting for the API, the dashboard or app
traffic, and the defaults are served through the stock proxy unchanged.
`TRUSTED_PROXIES` matters only when clients must be told apart
behind the proxy: the per-app native-admin IP allow-list
(`PLATFORM_ADMIN_UI` set to a CIDR list, D28) and what an app's own
PocketBase sees as its client (D43). Set it to the proxy's own address
(a `/32`, never `/0` — the gateway rejects a `/0` entry) for that; with
it unset, an app's PocketBase sees the proxy for every client.

## Resource and PID limits

For example, eight active workers at 256 MiB each plus 512 MiB for the
gateway need about 2.5 GiB and a budget of 384 threads. The default 3 GiB
and 512 threads leave some headroom. Measure peak usage during uploads
and backups before increasing the worker count. Set **Max apps running**
in Host settings if you need a cap. The default is uncapped.

The Compose file sets conservative outer bounds for the single
container (gateway plus every worker it supervises). They are starting
points to size with your host settings, not a promise that any value
fits every workload:

| Setting | Compose field | Default | Sizing guidance |
| --- | --- | --- | --- |
| Memory | `mem_limit`, `memswap_limit` (equal: no swap beyond the bound) | `3g` (`PLATFORM_MEM_LIMIT`) | There is no default worker cap (D54): unless the operator configures `max_active_workers`, the platform imposes no worker-count limit and this container bound is what constrains workers. When a cap is configured, budget roughly 512 MiB of gateway overhead plus 256 MiB per active worker slot: `512 MiB + 256 MiB × max_active_workers`; size `PLATFORM_MEM_LIMIT` for the workers you actually expect (or set a cap the bound can hold) — an outer bound below the workers' combined demand lets the kernel OOM-kill the whole container, gateway included. Per-app `PLATFORM_MEMORY_LIMIT` (reactive, via the host/app settings in the API) is the finer-grained control inside this bound. |
| CPU | `cpus` | `2` (`PLATFORM_CPUS`) | A starting throttle covering gateway plus workers; raise it on larger hosts or with higher worker caps. |
| Processes/threads | `pids_limit` | `512` (`PLATFORM_PIDS_LIMIT`) | Each Go worker carries multiple OS threads, which count against the PID limit. Budget at least roughly `128 + 32 ×` the workers you expect (`max_active_workers` when a cap is configured); raise it on busy hosts, since with no cap configured the PID limit is one of the real bounds on worker count. |

Four concurrent release uploads can hold up to 256 MiB of archive bodies
plus parsing and extraction overhead. A fifth receives HTTP 503. Include
this traffic when sizing the gateway. Shutdown signals workers in parallel.

Setting or unsetting the worker cap happens through the management API
host settings (`PATCH /api/v1/host/settings` with `max_active_workers`
or `null`); Compose cannot see that value, which is why the formula above
ties the two together manually. With a cap set and saturated, a scheduled
wake can miss its run (no replay); with no cap, only container/host
resources (this table) limit how many workers run. Check the live effect with
`docker compose -f compose.production.yaml ps` and the container's
inspected limits rather than assuming an override landed.

## Restart, health and logs

- **Restart policy:** `restart: unless-stopped`. The container comes
  back after a host reboot or Docker daemon restart by itself, but an
  operator's manual `docker compose stop` is respected (it is not
  restarted until started again). `stop_grace_period: 30s` gives the
  gateway's signal handler time to stop workers before Docker escalates
  to SIGKILL.
- **Healthcheck:** every 30s the gateway binary already in the image
  (`gateway healthcheck`, no new packages and no shell HTTP client)
  requests its anonymous discovery document on the management hostname
  via loopback and succeeds only on a `200` answer — so `healthy` means
  "listening and routing the management host", not merely "process
  alive". A 30s start period covers first-boot database opening on a
  slow host; three failed checks mark the container `unhealthy`.
  Worker health is reported separately per app through the API.
- **Docker logs:** bounded to `10m × 5` files (`json-file`, 50 MiB
  retained per container). The platform's own per-app log retention
  (host settings) is separate and is what the API/dashboard serves.
- **Host log and syslog (D120).** The dashboard's top-bar **Logs** page shows host-level
  events (start and stop, sign-ins, key, app and settings changes, and every app's start, stop,
  crash and eviction with its reason), bounded by the same host log settings. Each entry is also
  a JSON line on the container's stdout, so `docker compose logs platform` shows it and a Docker
  logging driver forwards it. For syslog, replace the `json-file` driver in the Compose file
  with `driver: syslog` and `options: {syslog-address: "udp://127.0.0.1:514"}`; the platform
  itself sends no syslog protocol.
- **Two log sources.** The dashboard's Logs tab shows the platform log
  (worker output and lifecycle entries, bounded by the host settings) and, on
  its second sub-tab, PocketBase's own log read from the app's
  `pb_data/auxiliary.db` (`_logs`). The second is host-only, read-only and bounded in size, time and
  concurrency, and it runs under the app's own identity rather than the
  supervisor's (D82), so it leaves no file the app cannot open; it redacts only
  the app's current secret values (see D74 for what
  that cannot catch, such as a secret rotated since the line was written):
  PocketBase owns that table and prunes it with its own `logs.maxDays` (5 days
  by default in the bundled version), so its bound is not the platform's and
  clearing the platform log does not clear it. Those bytes live in `pb_data`
  and count as app data against the storage allowance (D74).

## Verifying

```sh
docker compose -f compose.production.yaml ps   # running and (healthy)
curl -fsS -H 'Host: manage.example.com' http://127.0.0.1:8080/api/v1/info
```

Then create an app and check that its own hostname serves through the
gateway (the agent flow in [`../examples/`](../examples/README.md), or
the dashboard at the management URL root). Stopping the container with
`docker compose stop` and starting it again, or rebooting the host,
must leave the same apps and data in place: persistence lives entirely
in the data directory.
