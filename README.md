# PocketBase hosting platform (working title)

Self-hosted hosting for **stock PocketBase** apps: one container, one
`./data` bind mount, a Rust gateway that routes by hostname and supervises one
sandboxed native PocketBase worker per active app. The management API and a
responsive management dashboard (browser-session sign-in) provision apps,
manage host keys and app keys, app variables and host settings, accept
immutable release ZIP and tar archives, activate them with a single code-only
revert on failure, serve bounded logs and lifecycle controls, and take,
download, restore and import app archives. Host notifications (webhook/ntfy,
Telegram, SMTP; D41) are delivered in the background from sealed host settings.

Native AMD64 is the supported target; ARM64 packaging is code-ready but
**ARM64 support is not claimed**. There are no bundled extensions: the
platform runs upstream stock PocketBase and nothing else. The product name is
a working title derived from `src/naming.rs` (`gateway names`); docs use
neutral terms, see [`docs/naming.md`](docs/naming.md).

| What | Where |
| --- | --- |
| Quick start (install to rollback) | this file, [Quick start](#quick-start) |
| Production deployment (hardened Compose, upgrades, isolation modes) | [`docs/production.md`](docs/production.md) |
| Reverse proxy (Caddy, NPM, wildcard DNS) | [`docs/reverse-proxy.md`](docs/reverse-proxy.md) |
| Credentials (encryption key, management key, scoped keys) | [`docs/credentials.md`](docs/credentials.md) |
| Runnable examples (curl workflow, sample app, GitHub Actions) | [`examples/README.md`](examples/README.md) |
| Doc index | [`docs/README.md`](docs/README.md) |
| Functional spec | [`docs/v1-spec.md`](docs/v1-spec.md) |
| API contract (source) | [`contract/openapi.yaml`](contract/openapi.yaml) |
| Agent guide (`/SKILL.md` on the management host) | [`contract/SKILL.md`](contract/SKILL.md) |
| Release notes, upgrade notes | [`CHANGELOG.md`](CHANGELOG.md) |
| Contributing, security reports, third-party software | [`CONTRIBUTING.md`](CONTRIBUTING.md), [`SECURITY.md`](SECURITY.md), [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md) |

## Terminology

The dashboard, CLI output and API use these words for the same things:

| Term | Meaning |
| --- | --- |
| **host key** | A key that reaches the whole platform: host settings, keys, apps, backups. Issued on the **Keys** page under **Host Admin Keys** (`POST /api/v1/keys` with a host scope), or supplied through the operator env file (`<ENV>_MANAGEMENT_KEY`, `<ENV>_BOOTSTRAP_KEY`). |
| **app key** | A key scoped to one app, or to an explicit set of apps with per-app permissions. Issued on the **Keys** page under **App keys**. |
| **app** | One PocketBase application, identified by its ID (for example `notes`). Hosted at `<id>.<app base>` and any custom hostnames. |
| **hostnames** | The app's names: the generated `<id>.<app base>` name plus external custom names. Under **Hostnames** on the app page's **Settings** tab; the primary name is the public URL. |
| **release** | An immutable uploaded archive (ZIP, tar.gz or tar) with a `manifest.json` at its root and `pb_hooks/`, `pb_migrations/`, `pb_public/` entries. |
| **activate** | `PUT /api/v1/apps/{id}/active` with a version: the running release is replaced and the app health-checked, reverting on failure. A release row offers **Activate** (or **Deploy** for a staged upload) and a formerly active release offers **Roll back**. |
| **backup** | A plaintext ZIP archive of an app (release, settings, optionally variables and `pb_data`). Manual, scheduled and deploy backups appear in one **Backup history** per app and on the host **Backups** page. |
| **restore** | `POST /api/v1/apps/{id}/restores` with a backup ID: puts that archive back on the same app. The dashboard action is **Restore**. |
| **mode** (`PLATFORM_MODE`) | `on-demand` (default), `always-on` or `disabled`, set in the **Platform settings** card under **Ordinary variables** on the **Variables** tab. |
| **PocketBase Admin** | The app's stock PocketBase admin (`/_/`). Blocked on an app hostname until a host key sets `PLATFORM_ADMIN_UI`; a signed-in dashboard session can always open it with **Open PocketBase Admin**; for an app with a stored named superuser the same click also signs in as that superuser, falling back to the normal login (D105). |

The CLI is the gateway binary inside the image:

```sh
docker compose exec platform /usr/local/bin/gateway --version   # product name and version
docker compose exec platform /usr/local/bin/gateway names       # naming constants (KEY=value)
docker compose exec platform /usr/local/bin/gateway healthcheck # probe the management listener
```

`gateway names` prints the operator env prefix (`ENV_PREFIX`), so scripts
derive `<ENV>` from it rather than spelling it out.

## Quick start

Run these from a fresh checkout of this repository on a Linux AMD64 host
with Docker, Docker Compose v2, OpenSSL, curl and Python 3. The management hostname is
selected by the HTTP `Host` header; this walkthrough uses
`manage.example.test` and the local Compose file, which publishes the
listener on loopback only. For a long-running host use the hardened
[`compose.production.yaml`](compose.production.yaml) and its quickstart
script instead: [`docs/production.md`](docs/production.md).

### 1. Install

```sh
docker compose build
prefix=$(docker compose run --rm --no-deps --entrypoint /usr/local/bin/gateway platform names \
  | sed -n 's/^ENV_PREFIX=//p')
(umask 077
  printf '%s_MANAGEMENT_HOST=manage.example.test\n%s_BOOTSTRAP_KEY=%s\n' \
    "$prefix" "$prefix" "$(openssl rand -hex 32)" > .env)
docker compose up -d
```

The image build supplies every runtime pinned in
[`pocketbase.lock`](pocketbase.lock) — a copy already under
`build/<arch>/runtimes/` (put there by `scripts/fetch-pocketbase.sh`, which
you may run beforehand for an offline build) is reused when its SHA-256
matches the lock, and a missing or mismatched one is downloaded and verified
during the build. The image ships them and refuses to start if one is missing
or writable. The data
directory needs no manual setup: on first start the gateway container runs
an early bootstrap that initializes a missing or empty `./data` to the
container UID/GID (`10001:10001`, mode `0711`), then drops to that user
before serving. Compose keeps `cap_drop: [ALL]` plus the bootstrap
capabilities for this; do not remove them.

Save the bootstrap key into your credential store. After first boot the
gateway ignores `<ENV>_BOOTSTRAP_KEY`; remove that line from `.env` and run
`docker compose up -d --force-recreate`. For a key that stays in force on
every start, keep `<ENV>_MANAGEMENT_KEY` in `.env` instead
([`docs/credentials.md`](docs/credentials.md)).

Check the host answers:

```sh
curl -fsS -H 'Host: manage.example.test' http://127.0.0.1:8080/api/v1/info
```

For a local browser on **loopback HTTP only**, run the following in the same
shell so the browser can use the session cookie. Skip this step for HTTPS
and API-only use. Remove the setting before switching to HTTPS.

```sh
printf '%s_COOKIE_SECURE=false\n' "$prefix" >> .env
docker compose up -d --force-recreate
```

Resolve the management hostname to `127.0.0.1` (a hosts entry is enough)
and open `http://manage.example.test:8080/` once the gateway is ready. Do not expose
the plain-HTTP listener to other machines: put a TLS-terminating reverse
proxy in front of it that forwards the original `Host` header
([`docs/reverse-proxy.md`](docs/reverse-proxy.md)).

### 2. Create the app and issue a scoped deploy key

Create the app before issuing a key for it. With a host key, use **Apps →
New app** and then **Keys** in the dashboard, or use the API below.
The app starts empty and no worker runs yet.

```sh
export API=http://127.0.0.1:8080
export HOST_KEY=...   # the bootstrap or management key
api() { curl -fsS -H "Authorization: Bearer $HOST_KEY" -H "Host: manage.example.test" "$@"; }

api -X POST -H 'Content-Type: application/json' -d '{"id":"notes"}' "$API/api/v1/apps"

# One app, Upload Releases and Deploy, the other four permissions off.
api -X POST -H 'Content-Type: application/json' \
  -d '{"name":"notes deploy","scope":{"type":"app","app":"notes",
        "permissions":{"upload_releases":true,"deploy":true}},"expires_at":null}' \
  "$API/api/v1/keys"
```

The response contains `token` exactly once (`<prefix>_<43 chars>`, the
prefix from `gateway names` `KEY_TOKEN_PREFIX`); store it. An app key of this
shape can upload and activate releases, roll back, delete inactive releases,
set ordinary variables, read logs, control the app lifecycle and manage
external hostnames. It cannot access host settings, other apps, dashboard
sessions or backups. See the [permission matrix](docs/permissions.md). Add `administer_app` for the full
grant on that app, or use the app-set scope for several apps with per-app
permissions; [`contract/SKILL.md`](contract/SKILL.md) §1 lists them all. The
same key is created in the dashboard with **New key** under **App keys**.

### 3. First deploy

Upload the example release and activate it with the app key. The example
in [`examples/example-app/`](examples/example-app/) is a stock PocketBase app:
a manifest, a hook that reads `EXAMPLE_GREETING` and one static page.

```sh
examples/package-release.sh   # writes examples/release.zip from examples/example-app
export KEY=...                # the app key token from step 2
export APP=notes

curl -fsS -X PATCH -H "Authorization: Bearer $KEY" -H "Host: manage.example.test" \
  -H 'Content-Type: application/json' \
  -d '{"variables":{"EXAMPLE_GREETING":{"value":"hello"}}}' "$API/api/v1/apps/$APP/variables"

curl -fsS -X POST -H "Authorization: Bearer $KEY" -H "Host: manage.example.test" \
  -H 'Content-Type: application/zip' --data-binary @examples/release.zip \
  "$API/api/v1/apps/$APP/releases"
curl -fsS -X PUT -H "Authorization: Bearer $KEY" -H "Host: manage.example.test" \
  -H 'Content-Type: application/json' -d '{"version":"1.0.0"}' \
  "$API/api/v1/apps/$APP/active"
```

The app is served at `notes.manage.example.test` (with no app base set, the
management hostname is the base; set `base_domain` in **Host settings** for
a different one). Activation can take up to a minute; until then `GET
/api/v1/apps/$APP/active` reports the outcome:

```sh
curl -fsS -H 'Host: notes.manage.example.test' http://127.0.0.1:8080/api/hello
```

The example's `manifest.json` targets the newest PocketBase version in
`pocketbase.lock`; check `GET /api/v1/info` → `pocketbase_version` against it
if you upgrade the checkout. [`examples/curl-workflow.sh`](examples/curl-workflow.sh)
shows a separate host-key workflow. In the dashboard, stay signed in with
the host key and use **Upload release** and **Activate** on the app's
**Releases** tab. App keys are for API clients only.

### 4. Update

A new release is a new version. Bump `version` in `manifest.json`, package
the archive and upload it; the active release keeps serving until you
activate it:

```sh
zip -r release-1.1.0.zip manifest.json pb_hooks pb_migrations pb_public   # in your app directory
curl -fsS -X POST -H "Authorization: Bearer $KEY" -H 'Host: manage.example.test' \
  -H 'Content-Type: application/zip' --data-binary @release-1.1.0.zip \
  "$API/api/v1/apps/$APP/releases"
curl -fsS -X PUT -H "Authorization: Bearer $KEY" -H 'Host: manage.example.test' \
  -H 'Content-Type: application/json' -d '{"version":"1.1.0"}' \
  "$API/api/v1/apps/$APP/active"
```

On failure the previous release is restarted and the answer is
`422 activation_failed` with `details.errors`; `GET /api/v1/apps/$APP/active`
shows the outcome (`activated`, `reverted`, `failed`, …). PocketBase
migrations run once and are never undone, so code rolls back but data does
not: keep the deploy backup policy on (**Backups** page, **Deploy backups**,
on by default) before shipping a release that changes the schema. The dashboard
equivalent is **Upload release** then **Activate** on the **Releases** tab.

### 5. Backup and restore

Backups are plaintext ZIPs owned by the platform under
`<data>/backups/<app>/<trigger>/<id>.zip` and are never uploaded anywhere;
protect the data mount and every copy.

```sh
# Take one now (holds the release, settings, variables and pb_data unless told otherwise).
curl -fsS -X POST -H "Authorization: Bearer $HOST_KEY" -H 'Host: manage.example.test' \
  -H 'Content-Type: application/json' -d '{}' \
  "$API/api/v1/apps/$APP/backups"
# The response is the backup entry; its 64-hex `id` is what restore accepts.
# Download an archive (the ZIP is not encrypted: it holds password hashes and secrets).
curl -fsS -H "Authorization: Bearer $HOST_KEY" -H 'Host: manage.example.test' \
  "$API/api/v1/apps/$APP/backups/<id>/download" -o "$APP-backup.zip"
```

Restore one recorded backup of the same app with its exact ID and
`"confirm": true` (optionally `"data"` and `"variables"` to choose parts):

```sh
curl -fsS -X POST -H "Authorization: Bearer $HOST_KEY" -H 'Host: manage.example.test' \
  -H 'Content-Type: application/json' -d '{"id":"<64-hex id>","confirm":true}' \
  "$API/api/v1/apps/$APP/restores"
```

The archive is validated, `pb_data` swapped and the previous pair restored on
any failure. In the dashboard: **Create backup** on the app's **Backups**
tab, then **Download** or **Restore** in its **Backup history**; the host
**Backups** page schedules automatic backups per app and sets the deploy
policy. Deleting an app deletes all its local backups. Download a copy
before deletion if you need to recover it later.
Host-level backup details are in [`contract/SKILL.md`](contract/SKILL.md)
("Backups and same-app restore").

### 6. Rollback

- **Code rollback:** activate the earlier version again
  (`PUT /api/v1/apps/$APP/active` with `{"version":"1.0.0"}`; in the
  dashboard, **Roll back** on that release's row). Data written by the newer
  release stays and migrations are not undone.
- **Code and data rollback:** restore the deploy backup taken before the
  failed activation from **Backup history** (**Restore**), or the restore call
  above with that backup's ID. That returns the release, `pb_data` and (if
  archived) the variables together.
- **Host rollback:** to undo a platform upgrade, stop the container and
  restore the whole `./data` tree you backed up before upgrading, with its
  numeric owners and modes, then run the previous image and Compose file
  together ([`docs/production.md`](docs/production.md), "Isolation and
  upgrades").

## Management dashboard

Open the management URL root (`/`) in a browser — the management hostname,
never an app hostname — and sign in with a **host key**. App keys are refused
by the dashboard (they can still use the API directly for their app).

- **Sign-in:** the host key is exchanged once for a browser session (D10):
  an `HttpOnly; SameSite=Strict` cookie, `Secure` and `__Host-` named by
  default, valid at most 8 hours and ended after 30 idle minutes, on
  confirmed sign-out, or when its key is revoked or expires. A page reload
  resumes a live session. The management dashboard keeps the host key out
  of browser storage, URLs and logs. PocketBase Admin stores its own token
  on the app origin. That token can outlive platform sign-out (D105). Changes made with the
  cookie carry a CSRF token; scripts keep using bearer keys unchanged.
- **Apps:** live status and resources; **New app** provisions an empty app
  with its initial superuser, and **Import app** creates one from a backup
  archive; an app page has tabs for **Releases** (upload
  release ZIPs or tar archives, activate, roll back, delete inactive
  releases, and **Open PocketBase Admin** when the policy allows it),
  **Settings** (**Hostnames** — the generated name, custom names, Make
  primary — with the public URL beside them, the app's settings and the
  danger zone), **Variables** (**Ordinary variables** and secrets in one
  staged table saved atomically, secrets masked and write-only, and the
  `PLATFORM_*` **Platform settings**, where blank restores the default),
  **Backups** (Create backup,
  **Import** an archive of this app into its history, and **Backup history**
  with Download, Restore, Notes and Delete), **Scheduled jobs**,
  **Superusers** and **Logs** (**Platform logs**, **PocketBase logs**).
- **Host:** host settings (app base, worker cap, storage floor and log
  bounds), live status with each limit's true enforcement kind, and
  notifications (event subscriptions plus webhook/ntfy, Telegram and SMTP
  settings, credentials masked and write-only, stored sealed, with per-channel
  test buttons).
- **Backups:** the host **Backups** page for scheduled backups (a calendar
  editor, apps selector, contents and a count per app), the deploy backup
  policy and one history of every app's archives.
- **Keys:** **App keys** and **Host Admin Keys** — create (token shown once),
  edit, rotate, revoke and delete dead rows.

For local Compose testing the management hostname must resolve to the
listener (for example a `127.0.0.1 manage.example.test` hosts entry); in
real deployments your proxy/DNS already does this. Do not expose the
plain-HTTP listener directly: put it behind TLS termination as for the API.
An ordinary HTTPS reverse proxy that forwards the original `Host` works
with the defaults — no cookie, proxy or forwarding setting is needed (the
`Secure` cookie is on by default; `<ENV>_TRUSTED_PROXIES` is only needed
when clients must be told apart behind the proxy, for the optional per-app
admin-UI IP allow-list and for what an app's PocketBase sees as its client).
`<ENV>_COOKIE_SECURE=false` is for plain-HTTP local testing only and is
logged as a warning when set.

## Optional private management listener

By default, hosted apps and the management API/dashboard share port 8080,
with routing by hostname. For public-facing deployments, you can separate
management traffic at the listener level. Add to the container's env file:

```dotenv
<ENV>_MANAGEMENT_LISTEN=0.0.0.0:8081
```

Keep the existing application listener and publish the management port only
to host loopback (uncomment the optional mapping in the Compose file).
Route the management hostname to port 8081 through a private HTTPS reverse
proxy accessible only over your LAN or VPN; route hosted app hostnames to
port 8080. In this mode the application listener never serves the management
API or dashboard, and the management listener refuses app hostnames.
The production healthcheck automatically follows the management listener.
See [separate management listener](docs/reverse-proxy.md#optional-separate-management-listener)
for the network configuration and verification steps.

## Checks and development

Run the required suite through the layered runner, which writes all
detail to a per-run folder and prints only a short summary. Run only
the suites the change touches: the full `scripts/test.sh` is for a release
or a blast-radius change (startup, isolation, naming, config, DB
migrations, Dockerfile, compose, shared harnesses), not routine edits.

```sh
scripts/test.sh                       # fast gate: fmt, clippy, rust tests, contract, e2e (release / blast-radius only)
scripts/test.sh --suite slow          # minute-boundary tier: the scheduled-job and scheduled-backup e2e tests (see below)
scripts/test.sh --suite rust <filter> # one suite; filter passed verbatim
scripts/test.sh --suite rust --exact <name>
scripts/test.sh --suite e2e <group>   # groups: launcher gateway platform releases phase3 phase4 phase5 dashboard notifications phase10 clientaddress stockcompat hostnames backups (a full run fans phase4, gateway, notifications, phase3, releases and backups out as their shards; see tests/e2e/run.py)
scripts/test.sh --last                # reprint newest summary (no run)
scripts/test.sh --full <test-id>      # one test's detail log (or <suite>:<test-id>)
scripts/test-ui.sh                    # dashboard client unit tests (mock; needs node)
scripts/test.sh --prune --keep N      # keep only the newest N runs
tests/runner/harness.sh               # offline check of the runner/parser (no suite runs)
```

The **slow tier** (`--suite slow`) holds the e2e tests that wait out a real
UTC minute: the phase4 scheduled-job tests (a `* * * * *` job's 30 s wake
lead) and the backups tests that schedule a `* * * * *` archive and wait for
its rotation. They are the only e2e tests driven by the host clock, so they
alone used to set the suite's wall at ~120–180 s while everything else
finished in under a minute. The default `scripts/test.sh` and `--suite e2e`
run every other test exactly once; the slow tier is selected explicitly
(`scripts/test.sh --suite slow`, or by shard name via `--suite e2e`).

Run `--suite slow` when the change touches the cron/scheduler seam:
`src/cron.rs`, `src/backup.rs`, the reconciler/wake logic in
`src/lifecycle.rs`, the `scheduled_jobs`/`next_wake_at` status in
`src/resources.rs`, the e2e harness/runner (`tests/e2e/harness.py`,
`tests/e2e/run.py`, `scripts/test.sh`, `scripts/e2e.sh`), the backup
scheduler or activation/restore flows, or the job-running fixtures in
`tests/fixtures/apps/`. UI/dashboard-only and deploy-routing changes do not
need it. `tests/runner/harness.sh` asserts the tier is exactly the
minute-aligned tests, so a new wall-clock test cannot land in the default
run by accident, and the manual release checks run it before a release.

Each run lands in `build/test-logs/run-<id>/` (gitignored, newest linked as
`build/test-logs/latest`): `summary.txt` (the stdout summary),
`failures.txt` (every failure with `file:line`), `detail/<suite>/<test>.log`
per test, `raw.log` (complete engine output), `tests.txt`, `meta.txt` and
an append-only `history.tsv`. Never re-run to see more — read
`failures.txt` first, then `--full <test-id>` for one test's log or `--last`
for the newest summary. A full run overlaps three lanes: the e2e lane
builds the test image once and then runs each group in its own container,
the contract lane runs alongside, and the cargo lane (fmt, clippy, rust,
serial inside the lane because they share the target dir) starts once the
image build finishes so a cold compile never competes with container CPU.
The cargo lane is capped to the cores the e2e fan-out leaves over; e2e
concurrency is detected from the host or set with `TEST_E2E_JOBS`, and
`TEST_CARGO_JOBS` caps the lane. The Rust suite itself runs one test
binary per core group: cargo builds every test binary once
(`cargo test --no-run`) and the built binaries are executed concurrently
up to `TEST_RUST_BIN_JOBS` (default detected cores / 2, at most 4) with
`TEST_RUST_TEST_THREADS` per binary (default detected cores / 4) — cargo
itself runs integration binaries one after another, so the serial run was
the sum of one slow test per binary. Set `TEST_RUST_BIN_JOBS=1` for the
previous single-cargo-invocation behaviour, or `TEST_PARALLEL=0` for the
previous fully-sequential behaviour. Each suite is bounded by `TEST_TIMEOUT`
seconds (default 1800); e2e also inherits `e2e.sh`'s container limits.
The e2e image build uses persistent BuildKit cache mounts for the crate
registry and Cargo target directory (keyed by `TARGETARCH`): a fresh
builder pays one full cold compile, later source-only changes reuse the
cache — clear a suspected stale cache with `docker builder prune`.
Per-test e2e wall times are recorded in each test's JSON report and filed
in `tests.txt`'s fourth column; rust and contract entries show `-`
because stable libtest and plain unittest report no per-test times.

The parser is checked offline, without running any suite, by
`tests/runner/harness.sh`: it copies the runner, swaps only its execution
step for a fixture in `tests/runner/fixtures/` (clean run, mid-run
failure, runner death, count drift, a killed suite) and asserts the files
above. Run it after changing `scripts/test.sh` or `scripts/test_report.py`;
a parser defect there is a false pass in the real suite. The individual
wrappers remain the entry points CI calls:

```sh
scripts/check.sh
scripts/cargo.sh fmt --check
scripts/cargo.sh clippy --locked --all-targets -- -D warnings
scripts/cargo.sh test --locked
scripts/e2e.sh
python3 scripts/contract_checks.py render   # after editing openapi.yaml
scripts/browser-test.sh               # real-Chromium dashboard run (plain-HTTP, stock HTTPS-proxy and trusted-proxy client-IP lanes) vs local gateway containers (needs node + Docker; screenshots to build/browser-evidence/)
scripts/evidence/phase10-compose-uat.sh   # disposable release Compose UAT (direct plain HTTP, no proxy); saves build/evidence/compose-uat-<sha>.txt
scripts/evidence/compose-first-boot-uat.sh # disposable first-boot UAT: image-only and Compose cold boot with absent ./data, restart/data preservation, runtime uid/capability state, fail-closed cases
scripts/evidence/phase10-static-scan.sh   # exit 0 clean, 1 findings, 2 inputs missing (not a pass)
```

The GitHub Actions workflow **Manual AMD64 release checks** runs the full
layered suite with Caddy, dashboard unit tests, static scan, Compose and
synthetic runtime rollback checks on demand. Push and PR checks stay unchanged.

The browser lane is local evidence, not part of `scripts/test.sh`: it
refuses to fake a pass when Chromium or playwright-core is unavailable.
Its three lanes (`BROWSER_LANES`, default `http https clientip`) run the same
spec: plain HTTP with the insecure-cookie switch; Caddy's stock
`reverse-proxy` command with internal test certificates in front of a
gateway left at its defaults; and a trusted-proxy lane where the allow-list
is set in the dashboard form and two synthetic client addresses make ordinary
requests through the proxy. Nginx Proxy Manager is not tested; see
[`docs/reverse-proxy.md`](docs/reverse-proxy.md).

Native AMD64 is the supported V1 target (optional Landlock ABI 6+, see
[`docs/production.md`](docs/production.md)). Native Linux ARM64 packaging
is code-ready but ARM64 support is **not claimed** until the native
contract, Rust, launcher, gateway and Compose UAT suites pass on a real
ARM64 host under normal restrictions.

## Contributing, security and licensing

Contributions welcome; see [`CONTRIBUTING.md`](CONTRIBUTING.md). Report
vulnerabilities privately as described in [`SECURITY.md`](SECURITY.md).
Built on stock PocketBase and other open-source software; their licences
and notices are listed in [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).
The project's own licence has not been chosen yet; see that file.
