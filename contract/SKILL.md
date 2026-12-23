---
name: pocketbase-hosting
description: Deploy and manage stock PocketBase apps on a self-hosted platform through its management API, using only the API URL and a key.
status: Operations marked `implemented` in /openapi.json are live (discovery, host settings and status, keys, apps and live resources, variables, releases, activation, start/stop/restart, logs, app archives (backup, download, restore, import), notifications, native PocketBase account administration for delegated apps, and the dashboard session endpoints), and the management dashboard is served at the management URL root `/`. Dashboard sign-in exchanges a host key for a browser session (D10).
---

# Deploying PocketBase apps to the platform

You need the **management URL** (e.g. `https://manage.example.com`) and a
**key**. Send it as `Authorization: Bearer <key>` on every request. Never put
a key in a URL. The full contract is at `/openapi.json`; this guide is the
workflow.

## First five minutes: deploy with a scoped key

You have two things: a **management URL** and a **key** scoped to one app
(an app key) or to a set of apps (an app-set key). Send the key as
`Authorization: Bearer $KEY` on every request and never put it in a URL. Pick
the path your key allows:

- **Deploy to an existing app**: your key names the app and holds `deploy`
  (or `administer_app`). Follow this path.
- **Create an app, then deploy**: your key holds the Create apps duty
  (`scope.app_management.create_apps` on an app-set key, D64). Start with this
  path: `POST /api/v1/apps` makes your own app (it gets the Deploy bundle) and
  you then deploy to it like any other.

### Step 1 — Ask the platform who you are

```sh
API=https://manage.example.com            # your management URL, no trailing slash
curl -s -H "Authorization: Bearer $KEY" "$API/api/v1/info"
```

Read `caller`:

- `caller.scope.type` is `app` (one app: `caller.scope.app`) or `apps` (a set:
  each `{app, permissions}` in `caller.scope.apps`). Those app IDs are the only
  apps your key reaches; any other ID answers `404 app_not_found`. A host
  key (`caller.scope.type: host`) is the operator's and skips this path.
- The switches you hold per app: `caller.effective_permissions` for an
  app key, or `caller.effective_apps` for an app-set key (D61, D69). Read
  `deploy` (activate, replace or delete releases, start/stop/restart, hostnames),
  `upload_releases` (upload and list releases only) and the rest as needed.
- `caller.scope.app_management.create_apps` (app-set keys, D64): `true` means
  you may `POST /api/v1/apps` (up to `max_apps` if one is set). This is the
  "Create an app, then deploy" path.
- Also from `/info`: `pocketbase_version` is the runtime your app is pinned to
  (your `manifest.json` must match it) and `pocketbase_versions` lists them all.

### Step 2 — Package a minimal valid release

A release is a ZIP (or tar.gz) of a normal PocketBase project without
`pb_data`, plus a `manifest.json` at its root (section 2 has the rules).

For partial updates send a plain tar with the new manifest and changed files.
Set `X-Release-Base: <version> <content_hash> pb_public` to replace all public
files and retain other files except exact paths supplied. Omit the folder
name to update individual files only. Deploy the resulting release separately.

```text
manifest.json     {"version":"1.0.0","pocketbase":"<pocketbase_version from /info>"}
pb_hooks/         your *.pb.js hooks (may be empty)
pb_migrations/    your *.js migrations (may be empty)
pb_public/        static files or a built frontend (may be empty)
```

The smallest valid release is just `manifest.json` and one of the directories;
an existing app with hooks and migrations needs no platform-specific change.

```sh
tar -czf release.tgz -C my-app manifest.json pb_hooks pb_migrations pb_public
```

### Step 3 — Create the app (only if your key may create apps)

Skip this when your key already names the app.

```sh
curl -s -X POST -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \
  -d '{"id":"notes"}' "$API/api/v1/apps"
APP=notes
```

An app-set key with `create_apps` answers `201`; the new app is yours with the
Deploy bundle. A key without that duty answers `403 forbidden_scope`.

### Step 4 — Upload the release

```sh
curl -s -X POST -H "Authorization: Bearer $KEY" -H "Content-Type: application/gzip" \
  --data-binary @release.tgz "$API/api/v1/apps/$APP/releases"
```

A ZIP works the same way with `-H "Content-Type: application/zip" --data-binary
@release.zip` (section 3). Uploading never touches the running app. The next
step needs `deploy` (`administer_app` includes it); a key with only
`upload_releases` **stops here**: the release is stored as staged
(`staged: true` in `GET /api/v1/apps/$APP/releases`) and someone with Deploy
promotes it.

### Step 5 — Activate (only if your key has `deploy`)

```sh
curl -s -X PUT -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \
  -d '{"version":"1.0.0"}' "$API/api/v1/apps/$APP/active"
```

A key without `deploy` gets `403 forbidden_scope` and the app stays as it was
(an upload-only key must not retry). Section 4 reads the `outcome`
(`activated` is live); `422 missing_variables` means a `required_variables`
entry needs a value (section 5).

### Step 6 — Verify the live app

```sh
# The app's hostname and state; the active release and its health.
curl -s -H "Authorization: Bearer $KEY" "$API/api/v1/apps/$APP"
curl -s -H "Authorization: Bearer $KEY" "$API/api/v1/apps/$APP/active"
# The app answers on its hostname (the `hostname` field above): its stock health endpoint.
curl -s "https://<hostname from the response>/api/health"    # {"code":200,"message":"API is healthy."}
# What happened during the start, newest first:
curl -s -H "Authorization: Bearer $KEY" "$API/api/v1/apps/$APP/logs?limit=50"
```

The app's `hostname` (generated: `<id>.<app base>`, or your custom name) is
in the GET response. A deployed, healthy app answers `/api/health`; a `503`
with `Retry-After` means it is still starting or cooling down. The first
activation also sets `resources` from `null` to real readings once a worker is
running (section 0).

### Updating an app you already deployed

Change the files, bump `version` in `manifest.json` (a version is never
reused: same version with new content is `409 version_conflict`), then upload
and activate again exactly as in steps 4 and 5, and verify as in step 6. Each
activation starts a fresh worker against the same data; a failed start
reverts the code to the previous release (`outcome: reverted`), and migrations
that ran are never undone.

## Everything else

The rest of this guide is detail beyond the first five minutes: the three-call
deploy recap, then the full rules for each call.

```sh
# 1. Upload a release ZIP or tar.gz (section 2 says what goes in it).
curl -s -X POST -H "Authorization: Bearer $KEY" -H "Content-Type: application/zip" \
  --data-binary @release.zip "$API/api/v1/apps/$APP/releases"
# Tar instead: tar -czf release.tgz -C my-app .  then the same POST with
# -H "Content-Type: application/gzip" --data-binary @release.tgz
# 2. Activate that version.
curl -s -X PUT -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \
  -d '{"version":"1.0.0"}' "$API/api/v1/apps/$APP/active"
# 3. Read what happened (newest first; add &level=error&source=app for your own errors).
curl -s -H "Authorization: Bearer $KEY" "$API/api/v1/apps/$APP/logs?limit=50"
```

`curl` works against the management host when generic web-fetch tools do not:
management hostnames often resolve to private addresses, which such tools
refuse. The served name of this guide is `pocketbase-hosting`.

## 0. What the platform does

The platform provisions apps, manages keys, host settings and variables,
stores immutable release archives (ZIP or tar, same tree and hash), activates them (with one code-only revert on
failure) and deletes apps. A new app answers `503 app_undeployed` on its
hostname until its first successful activation, and no PocketBase worker
runs for it. Read what happened with `GET /api/v1/apps/$APP/logs`
(section 7), and watch `resources` on `GET /api/v1/apps/$APP`. `null` there
(`rss_bytes`, `uptime_seconds`, `last_activity_at`) means no worker is running,
which is normal for a sleeping `on-demand` app, not a failed deploy.

```sh
API=https://manage.example.com KEY=<management key>
# Optional: an app base. Without one, apps are <id>.<management hostname>.
curl -s -X PATCH -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \
  -d '{"base_domain":"apps.example.com"}' "$API/api/v1/host/settings"
# Provision an empty app with a private managed PocketBase superuser.
curl -s -X POST -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \
  -d '{"id":"notes"}' \
  "$API/api/v1/apps"
# Issue a key scoped to that app (the token is shown once).
curl -s -X POST -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \
  -d '{"name":"notes agent","scope":{"type":"app","app":"notes"},"expires_at":null}' \
  "$API/api/v1/keys"
```

To create a human PocketBase superuser at the same time, include
`"superuser":{"email":"admin@example.com","password":"..."}`. The platform
keeps the latest named credential provisioned here or through the host
superusers endpoint encrypted (D105); one-click admin uses the managed
superuser, not this account (D119). The
password is never logged or returned. Native
admin access is off by default. A host can also create one later with
`POST /api/v1/apps/{id}/superusers` and the same email/password object. This
stops a running worker, which wakes normally on the next request.
A backup of an app with no human superuser
has no superusers after the managed identity is removed. Import it through
the platform before serving it, so a fresh managed identity is provisioned.

Hostnames (D51): the app ID is the name. Every app routes
`<id>.<app base>` at once; the app base is `base_domain` in the host settings,
or the management hostname when none is set (management `platform.example.com`
and no app base: `notes.platform.example.com`). Add custom names with
`"hostnames":["notes.example.org"]` at creation or
`POST /api/v1/apps/{id}/hostnames {"hostname":"notes.example.org"}`; remove one
with `DELETE /api/v1/apps/{id}/hostnames/{hostname}` (not the primary or the
generated name), and move the primary label with
`PUT /api/v1/apps/{id}/primary-hostname {"hostname":"…"}` (no restart, no
redirect, PocketBase settings untouched). First saved wins: a name another app
already routes is `409 hostname_taken`, and `details.conflicts` names the
owner. Changing the app base adds the new generated name and keeps the old one
as `retained` until you remove it, or refuses with `409 hostname_conflict`
and changes nothing. At 16 distinct names, remove an unused alias before
adding another (`hostname_limit` on a base move). DNS and certificates for every name are yours to provide.
An app key with Deploy on an app (D92) may add, make primary or remove that
app's **external** custom names through the same three calls — the one that
created the app holds Deploy on it, so it manages its names afterwards. It
cannot touch a name in the host's own range: the effective app base and every
subdomain (`notes.<base>`, `<base>` itself) answer `403 forbidden_scope`, and
the generated name always routes. Removing the primary external name resets
the primary to the generated name; the generated name stays live throughout.
A host key keeps every right it had, including names in the base and removing
nothing that is primary (reset the primary first).
Download any backup you need first. Deleting an app permanently removes
its local archives and needs the exact ID: `DELETE /api/v1/apps/notes?confirm=notes`.

## 1. Find out who you are

```sh
curl -s -H "Authorization: Bearer $KEY" "$API/api/v1/info"
```

`caller.scope.type` is `host` (can do everything), `app` (one app:
`caller.scope.app`), or `apps` (an explicit set: `caller.scope.apps`, one
`{app, permissions}` entry each). App keys can upload releases, activate them,
set ordinary variables and secrets, and read/clear logs for the apps they
name; with Deploy on an app they may also start, stop or restart it and manage
that app's external custom hostnames (D92), never a name in the app base
domain. They cannot issue keys, change `PLATFORM_*` settings, or change backup policy; import needs the create duty, and backups need Administer on the app.
An app-set key issued with `scope.app_management` (D64) may also
`POST /api/v1/apps` (`{"id": "..."}`, optionally `mode` and `pocketbase`, up to its `max_apps`, answering
`409 app_limit_reached` when full) and `DELETE /api/v1/apps/{id}?confirm={id}`
for an app in its set; read `caller.scope.app_management` before relying on it.
The created app is yours with the Deploy bundle (Deploy and Upload Releases).

An app key reports what it can do in `caller.effective_permissions` (D61): six
booleans (`upload_releases`, `deploy`, `read_records`, `edit_records`, `manage_users`,
`administer_app`); an app-set key gets the same per app in `caller.effective_apps`.
In the dashboard `read_records` and `edit_records` are named DB Read and DB Edit.
`upload_releases` (D85) uploads release bundles and nothing else: it never runs one,
and only `deploy` activates (promotes), replaces or deletes a release. Either of the
two reads `GET /apps/{id}`, `/releases` and `/active`.
`administer_app` (D69) is the full grant on that one app: it holds the other five,
the settings and accounts routes, and the app's native superusers
(`/pocketbase/superusers`: list, create, read, update, delete; `email` and
write-only `password`; the managed identity is hidden). It never reaches the host,
keys, or creating and deleting apps. Superusers you create outlive the key. A key issued without `scope.permissions` holds the **legacy
Deploy bundle**, which is exactly `upload_releases: true` and `deploy: true` and
the rest `false`: it can upload, deploy, set variables and read logs, and it cannot use any `/pocketbase/*`
route (`403 forbidden_scope`). Read this before relying on a route; do not
probe by trying.

**If you do not hold a host key, your bundle must provide its own login.** Native
admin (`/_/`) and the superuser API are blocked (section 7), creating a
superuser is host-key-only, and a deploy-only app key cannot manage users or
records. So an app you ship that needs sign-in includes an auth collection
with an open `createRule` and data rules such as `@request.auth.id != ''`.

An app-set key (D60) is one token for several apps, each with its own subset
of the five app permissions. Issue one with a host key:

```sh
curl -s -X POST -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \
  -d '{"name":"release bot","scope":{"type":"apps","apps":[
        {"app":"notes","permissions":{"deploy":true}},
        {"app":"blog","permissions":{"read_records":true}}]},"expires_at":null}' \
  "$API/api/v1/keys"
```

Only the addressed app's entry counts. An app outside the set answers
`404 app_not_found` (like an app that does not exist); an app in the set
without the route's permission answers `403 forbidden_scope`; and permissions
never combine across apps. Nothing is implied for apps created later unless the
key created them. Revoke
it with the usual `DELETE /api/v1/keys/{key_id}`. Deleting an app removes it
from every set, and a later app that reuses the ID inherits nothing.

To change what a key may do without changing its credential, call
`PATCH /api/v1/keys/{key_id}` with a host key (D67): `name`, `expires_at`
(`null` clears it) and `scope`, each validated exactly as on create. A `scope`
you send is the key's **whole** new scope, not a merge, and it may move the key
between host, `app` and `apps` shapes, including its `app_management` duties and
cap. The token, id and `created_at` stay, so a client already holding the key
keeps working and sees the new permissions on its next request. An absent field
is left alone and an empty body is `422`. The configured management key is
`409 supplied_key`, a revoked or expired row is `409 key_not_revoked` (use
`rotate` or issue a new key), and the D64 cap still counts every app the key
reaches, so a set larger than `max_apps` is `422`. An app key gets
`403 forbidden_scope`.

To replace a key's token without recreating it (a leaked or shared
credential), call `POST /api/v1/keys/{key_id}/rotate` with a host key (D65).
The key keeps its id, name, scope, permissions and expiry; the response is the
create shape, with the new `token` shown once. The old token stops
authenticating immediately and its dashboard sessions end, so store the new
token before the next request. Only a host key or session can rotate (an app
key gets `403 forbidden_scope`, even on itself). The configured management
key is rotated by setting a new `MANAGEMENT_KEY` and restarting; the API
refuses it with `409 supplied_key`. To revoke and rotate in one step, send
`DELETE /api/v1/keys/{key_id}` with `{"rotate": true}`.

Once a key is revoked or past its `expires_at` it can no longer authenticate,
and its row (the audit stub) can be deleted for good with
`DELETE /api/v1/keys/{key_id}?purge=true`; that answers
`{"id":..., "deleted":true}`. A key that is neither revoked nor expired is
refused (`409 key_not_revoked`), so revocation is always a separate step and
the configured management key is never removable (`409 supplied_key`). The
dashboard shows those dead rows in a collapsed list at the bottom of the keys
page, with a Delete action per row.

## 2. Package a release

A release is a ZIP or tar/tar.gz of a normal PocketBase project **without `pb_data`** (the same tree and content hash either way). An ordinary compatible bundle needs no platform-specific app code or docs: use standard PocketBase configuration and layout, and archive the same tree you run locally (same PocketBase version; `manifest.json` below is the only addition):

```text
manifest.json
pb_hooks/        # *.pb.js
pb_migrations/   # *.js
pb_public/       # built static frontend
```

`manifest.json`:

```json
{"version": "1.0.0", "pocketbase": "0.43.1", "required_variables": ["SMTP_PASSWORD"]}
```

- `version` is any safe tag (`[A-Za-z0-9][A-Za-z0-9._+-]*`, ≤ 64, no `..`). It
  is not ordered; pick a new tag for every change.
- `pocketbase` must equal the app's pinned version exactly (`App.pocketbase`;
  new apps default to `/api/v1/info` → `pocketbase_version`, and
  `pocketbase_versions` lists every supported one; pass `"pocketbase"` to
  `POST /api/v1/apps` to choose). An app never changes version on its own
  (D84). Upload also accepts a release for a newer supported version
  (`runnable: false`) so a host can run `POST /api/v1/apps/$APP/runtime-upgrade`
  `{"pocketbase": "<newer>", "confirm": true}`. Without `"release"` the app keeps
  its active release's files, stored as `<version>-pb<newer>` (D123); name an
  uploaded release to change code in the same step. A
  verified checkpoint is taken first, and a failed start puts the previous
  version, release, data and variables back. There is no downgrade except
  restoring that checkpoint with its data. App keys cannot upgrade.
- Missing directories are fine. No symlinks, no `node_modules`, no native
  binaries, nothing outside those four entries. Paths that differ only by
  case or Unicode normalisation are refused as duplicates.
- Hooks run in a sandbox. Starting programs (`$os.cmd`, `$os.exec`), `chmod` and creating links
  fail; give a file's mode when you create it, and put temporary files under
  `$os.getenv("TMPDIR")`.
- `required_variables` lists ordinary variable names your code needs.
  Activation refuses with `422 missing_variables` (`details.missing`) until
  each is set; upload does not check them.
- Exclude OS junk when zipping: a top-level `.DS_Store` or `__MACOSX/` (from
  macOS `zip -r`) is refused as `422 archive_invalid`.
- **Get the same PocketBase locally.** The platform bundles an upstream stock
  PocketBase, not a fork. `GET /api/v1/info` gives `pocketbase_version` and
  `pocketbase_reference` (D62): `upstream` is the canonical
  `https://ganigeorgiev.com/pocketbase/pocketbase` (not the archived GitHub
  mirror, whose latest release can be older), `release` and `changelog` are
  specific to that version, and `docs` is the general official
  documentation (`docs_scope: general`: upstream has no per-version docs, so
  it can describe a newer release). Download that exact release from
  `upstream`. Run it with
  `./pocketbase serve --dir ./pb_data --hooksDir ./pb_hooks --migrationsDir ./pb_migrations --publicDir ./pb_public`.
  While it runs it writes `pb_data/types.d.ts`, the typed JSVM API for that
  exact version: point your editor at it to catch a wrong call before activation.

## 2a. What to expect from your bundle at runtime

Deploying an existing stock PocketBase app needs no platform-specific code.
The runtime is the pinned stock build, so these are the behaviours that cost
first-time deployers a cycle:

- `pb_migrations/*.js` run once, on the first activation that ships them, and
  are never undone.
- **Base collections get no `created`/`updated` fields; only auth collections
  do.** Declare your own (`{type: "autodate", name: "created_at", onCreate: true}`)
  and sort by it. `?sort=-created` on a base collection answers a generic
  `400 Something went wrong`; the cause is only in the app log.
- **Each hook handler runs in its
  own scope**: a top-level function in the same file is not visible inside it
  (a `ReferenceError`, answered as a generic `400`). Put shared code in a module
  and `require(\`${__hooks}/lib.js\`)` it inside the handler.
- A single-page app with deep links needs the hook in section 5 (stock layout).
- **Your app's errors are PocketBase's, not the platform's.** Routes in your
  bundle answer `{"data":{},"message":"…","status":400}`. A bare
  `400 Something went wrong` from your own route means an uncaught exception:
  read `GET /api/v1/apps/$APP/logs?source=app&level=error`. Only management API
  errors have the `{"error": {...}}` shape (section 6).
- **Reach your app without DNS or TLS.** The gateway routes by `Host`. If you
  can reach its listener (ask the operator for the address), run
  `curl -H "Host: <app hostname>" http://<gateway>/api/health` to confirm the
  app is up before blaming routing. The app's hostnames are in
  `GET /api/v1/apps/$APP`.

## 3. Upload, then activate

```sh
cd my-app && zip -r ../release.zip manifest.json pb_hooks pb_migrations pb_public
curl -s -X POST -H "Authorization: Bearer $KEY" -H "Content-Type: application/zip" \
  --data-binary @../release.zip "$API/api/v1/apps/$APP/releases"
# Or the tar form (a leading `./` on entry names is fine; a wrapper directory is not):
cd my-app && tar -czf ../release.tgz -C . manifest.json pb_hooks pb_migrations pb_public
curl -s -X POST -H "Authorization: Bearer $KEY" -H "Content-Type: application/gzip" \
  --data-binary @../release.tgz "$API/api/v1/apps/$APP/releases"
curl -s -X PUT -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \
  -d '{"version":"1.0.0"}' "$API/api/v1/apps/$APP/active"
```

- Retry `503 capacity` later (the host serves four concurrent archive uploads).
  Uploads reserve space alongside other archive writes. A storage measurement
  error with an allowance configured gives `500 internal`.
- Re-uploading identical content is safe (`200`, `created: false`). Same
  version with different content is `409 version_conflict`: bump the
  version. The `content_hash` covers file paths and bytes only, so
  re-zipping the same tree gives the same hash.
- Refusals: `422 archive_invalid` (`details.path` names the entry),
  `422 manifest_invalid`, `422 incompatible_runtime`
  (`details.required`/`available`), `413 payload_too_large` (limits in
  `details`), `507 insufficient_storage`, and `400 release_notes_invalid`
  for a note outside the rule above (decided before the ZIP is read).
- Optional `release_notes` (D58): send `-H "X-Release-Notes: <plain text>"`
  with the upload to attach a note of 1-1000 characters (no control
  characters; blank means no note) that is shown beside the version. It is
  plain text and is never rendered or executed. It cannot be changed later: a
  repeat upload of the same version keeps the note stored the first time. It
  is outside the content hash, so it never causes `409 version_conflict`.
- `GET /api/v1/apps/$APP/releases` lists them, newest first, with `active` and
  `staged` (D85: never activated; the dashboard offers Promote, which is this same
  `PUT /active`, with the same backup, health check and rollback). A key with only
  `upload_releases` can upload and list, and a staged upload never touches the running app.
  Each entry carries `release_notes` (string, or `null` for no note and for
  every release uploaded before notes existed).
  `DELETE /api/v1/apps/$APP/releases/<version>` removes an inactive one
  (`409 release_active` for the active one).
- Activation drains ordinary requests for up to 5 s (new requests get
  `503` with `Retry-After: 5` meanwhile), stops the worker and closes its SSE
  streams, then starts the new version against the existing data and waits up
  to 20 s for it to become healthy.
- Activating the version that is already active and healthy is a no-op
  (`outcome: unchanged`). A selected release with `health: unknown` after
  an interruption is revalidated on an explicit PUT.
- `409 operation_in_progress`: another activation or variable restart is
  running on this app. `503 capacity`: no worker slot is free on the host to
  validate the release; retry later.
- After 58 s the API can return `504 activation_timeout`. Poll
  `GET /api/v1/apps/$APP/active` and match `details.attempt_id` against
  `intent.attempt_id` or `last.attempt_id`. Read the matching `last.outcome`
  when it appears. After a lost response, compare the intent and last
  outcome to the version and attempt you submitted before retrying.

## 4. Read activation results

| `outcome` | Meaning | What to do |
| --- | --- | --- |
| `activated` | New version live | done |
| `unchanged` | Already active and healthy | nothing |
| `reverted` | New version failed; previous code restarted | read `errors`, fix, upload a new version |
| `revert_failed` | Both failed; app **disabled** | fix and activate; a host admin must re-enable the mode |
| `failed` | First deploy failed (app still undeployed), or a retry of the active version failed | fix and retry |
| `interrupted` | The platform restarted during the attempt; nothing was retried | re-read state, retry if needed |

On failure the answer is `422 activation_failed`; `details.errors[]` gives
each failed start (`version`, `stage`, `message` with an excerpt of
PocketBase's output, secrets removed). A disabled app is validated privately
when you activate it and stays disabled; only a host key can change
`PLATFORM_MODE`.

**Code is reverted, data is not.** Migrations that ran are never undone
(`data_may_have_changed: true`). Write migrations that the previous version
can tolerate, or that are safe to re-run. `data_may_have_changed: true` means
the data can only be rolled back by hand or not at all. Only a host key can
take a snapshot first: the host's deploy policy (backups, below) does it automatically
when enabled, so ask the host to keep it on before shipping a second release that changes schema
on anything you care about.

## 4b. Enabling and disabling an app (D79)

```sh
curl -s -X POST -H "Authorization: Bearer $KEY" "$API/api/v1/apps/$APP/disable"
curl -s -X POST -H "Authorization: Bearer $KEY" "$API/api/v1/apps/$APP/enable"
```

A host key, or an app key with Deploy on that app. Disable stops the worker
and gives no access at all: the hostname answers `503 app_disabled` (an HTML
page for browsers) and the app never wakes. Data and releases are kept. Enable
sets `PLATFORM_MODE` back to `on-demand`. Both are idempotent.

## 4a. Starting and stopping an app for a moment (D53)

```sh
curl -s -X POST -H "Authorization: Bearer $KEY" "$API/api/v1/apps/$APP/start"
curl -s -X POST -H "Authorization: Bearer $KEY" "$API/api/v1/apps/$APP/stop"
```

Host keys only. These act on the **running worker only** and change no
policy: `PLATFORM_MODE`, the active release and every other setting stay as
they are. Start runs the same path as a first request (capacity, cooldown,
readiness), so an `on-demand` app still sleeps after its idle timeout and an
`always-on` app keeps running. Stop drains briefly and stops the worker; the
next request wakes it normally. Starting an app that is already running does
not restart it.

- `409 app_not_startable`: the app has no active release, or its mode is
  `disabled` — a disabled app never starts. Change `PLATFORM_MODE` first.
- Stop suspends automatic recovery for an `always-on` app until a successful
  launch (including Start or a request), mode change or platform restart.
  Scheduled jobs can be missed while stopped.
- `503 capacity`: no worker slot is free; retry later. `503 app_unavailable`
  with `Retry-After`: the app is cooling down after failed starts.

Use this to run a job now or to quiesce an app; use the mode for anything that
should persist.

## 5. Variables and secrets

```sh
curl -s -X PATCH -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \
  -d '{"variables":{"SMTP_HOST":{"value":"smtp.example.test"},"SMTP_PASSWORD":{"value":"…","secret":true},"OLD":null}}' \
  "$API/api/v1/apps/$APP/variables"
```

- The whole patch applies or nothing does. `null` deletes.
- An app key must still be valid for the app when the write is applied.
- Secrets are write-only: reads return `value: null`.
- Your hooks read them with `$os.getenv("NAME")`.
- A running app restarts once when an ordinary variable changes
  (`restart.outcome: restarted`); a stopped app stays stopped (`dormant`) and
  picks the values up on its next start. After a lost response, read the
  variables and `GET /active` before retrying. If the restart fails you get
  `422 restart_failed` with `details.committed: true` and `details.errors`:
  the settings **are** saved and the app stays stopped; fix them and patch
  again.
- You cannot delete a variable the active release requires
  (`422 required_variable`); set a new value instead.
- Only your app's ordinary variables are in the worker environment. Your
  code sees `HOME`/`TMPDIR` (a private temp directory), `TZ=UTC`, the
  launcher-set directory variables below, `PUBLIC_URL_PRIMARY`, and nothing
  else from the host.
- Optional compatibility aid for custom hooks (D44): in serve mode the
  launcher sets these read-only variables to the exact paths it passes to
  PocketBase. Ordinary bundles do not need them — prefer standard
  PocketBase configuration (`--dir`, `--hooksDir`, `--publicDir` handling)
  and never hard-code an image or release path such as `/pb_public`. Reach
  for them only when a hook must locate a directory itself:

  | Name | What it is |
  | --- | --- |
  | `PLATFORM_APP_PUBLIC_DIR` | the `--publicDir` (your release's `pb_public`) |
  | `PLATFORM_APP_RELEASE_DIR` | the active release's root (read-only) |
  | `PLATFORM_APP_DATA_DIR` | the `--dir` (your `pb_data`) |
  | `PLATFORM_APP_HOOKS_DIR` | the `--hooksDir` in use, same as `__hooks` |

  You cannot set them (`PLATFORM_` names are refused as reserved).
- Your public URL (D72): every start sets `PUBLIC_URL_PRIMARY` to
  `https://<the app's primary hostname>` (lowercase, no port, no trailing slash;
  custom or generated, whichever is primary). Use it to build absolute links
  (invites, password resets, OAuth callbacks, `settings.meta.appURL`) instead of a
  hand-kept variable, and fall back to your own variable when it is unset. It is
  platform-set only: you cannot set it (`422 reserved_variable`), and a release
  may not list it in `required_variables`. It is read at start: changing the
  primary hostname restarts nothing, and the next start of the app (wake,
  restart, activation) publishes the new name. It is always `https`, the address
  visitors use through your TLS front, not the internal HTTP hop. Unset only if
  the platform cannot find a valid primary; handle that case.
- Stock layout (D47): hooks run from the host's copy of `pb_hooks`, but
  its siblings are your release's `pb_public` and `pb_migrations` and
  your `pb_data`, as under stock PocketBase, so the stock pattern works
  unchanged, e.g. a single-page app with deep links:

  ```js
  routerAdd("GET", "/admin/{path...}", (e) =>
      e.fileFS($os.dirFS(`${__hooks}/../pb_public`), "admin/index.html"));
  ```

  Exceptions: `__hooks` also holds the host's `_platform_cron*.js` files
  (do not use those names); the current directory is your temp directory,
  not the app root; image-absolute paths such as `/pb_public` do not exist;
  release files are read-only.
- Activation fails with `422 missing_variables` until every
  `required_variables` entry is set.

## 5b. Modes, restarts and what the host does for you

The host settings page and `GET/PATCH /api/v1/host/settings` expose
`application_defaults` (D109). Factory values for newly created apps are:
public internet egress on, LAN egress off, PocketBase admin UI off,
`on-demand`, idle timeout 300 s, execution timeout 30 s, and unlimited storage
and memory. These values are copied into a new app's own platform settings;
changing host defaults does not alter existing apps. Host admins can still
override every setting per app. Imports and restores retain their existing
archive/security behavior.

`application_defaults.managed_access` (D110, default on) decides whether a new
app gets the platform-managed PocketBase account; `POST /api/v1/apps` accepts
`managed_access` to choose per app (host callers only), and `GET /api/v1/apps/{id}`
reports it. `PUT /api/v1/apps/{id}/managed-access` with `{"enabled": bool}`
(host only) creates or removes that account. Off means stock PocketBase with no
managed account; user, data, settings, superuser, host-mail and one-click admin
features answer `409 managed_access_disabled`, while hosting and the public admin
policy are unchanged. Removal never touches human superusers, app data or
settings encryption. The change is persisted and resumable (D111): the app's
`managed_access_pending` is `null` or `{enabled, state, attempts, error}`; the platform
finishes an interrupted change itself (also after a restart), and `state:
needs_attention` means automatic retries stopped, so fix the cause and repeat the PUT.

- `PLATFORM_MODE` (host key only): `on-demand` (factory default; host application defaults may change it; woken by requests,
  stopped after `PLATFORM_IDLE_TIMEOUT` seconds without an in-flight request
  or SSE stream), `always-on`, or `disabled`. Switching to `disabled` drains
  ordinary requests for up to 5 s, then stops the worker
  (`restart.outcome: stopped`). `PLATFORM_EXEC_TIMEOUT` (1–600 s, default 30)
  is how long the app may take to start answering, and then how long it may
  pause while sending; a long download is fine while data keeps moving (D121).
- `POST /api/v1/apps/$APP/restart` (host key, or an app key with Deploy on
  this app, D64) restarts the active release; it answers `409
  app_undeployed` without one and `422 restart_failed` if it does not
  start. `POST .../start` and `POST .../stop` are the transient runtime
  actions behind the same permission (D53).
- When a worker cap is configured and full, a wake evicts the least recently
  used *genuinely idle* on-demand worker. If nothing is idle you get `503
  capacity`; nothing is queued, retry later. With no cap configured
  (`max_active_workers` is `null`, the default until a host key sets one),
  there is no platform limit on worker count — container and host resources
  still constrain workers, and a saturated configured cap can make a
  scheduled wake miss its run (no replay).
- After repeated failed starts the app **cools down** (5 s doubling to 5 min):
  its hostname answers `503 app_unavailable` with `Retry-After` and nothing
  is started. A restart, activation or variable change by you clears it.
- **Scheduled jobs** (`cronAdd` in your hooks) are run by PocketBase. For an
  `on-demand` app the host learns them from the worker on each start of a
  release (activation always starts one). Sleep is a host setting, not
  something an app controls: with `scheduled_jobs_may_sleep` off (the
  default) an app with known registered jobs is kept awake instead of
  sleeping between runs, so PocketBase can run them, while an app with no
  discovered jobs sleeps normally; `resources.scheduled_jobs` shows the
  status and the kept-awake reason, and `resources.next_wake_at` is null.
  With it on, such an app may sleep and a wake is planned 30 s before the
  due minute and held through it. A worker started by that wake is stopped
  when its job has finished, at the end of the due window (due + 20 s) at
  the earliest, so a nightly job does not hold the app for a full idle
  timeout; if a request reached the app in the meantime, the ordinary idle
  timeout applies to it instead.
  Jobs registered or changed later (from a request or another job) switch
  the app to `always-on-fallback`: it is kept awake, as before, with
  `PLATFORM_MODE` unchanged either way. Schedules the host cannot reliably
  detect (unknown discovery, a hook-name collision, a changed cron timezone
  or interval, which it cannot see) are not pinned: use `always-on` for
  those and for critical jobs. A job due while the app cannot start
  (disabled, cooling down, host full) does not run, and PocketBase does not
  catch up missed runs; there is no replay. A report-only monitor shows, per
  due minute, when the worker became ready relative to it
  (`resources.scheduled_jobs.last_wake`: `ready_before_due`, `late`,
  `missed`, with `lead_seconds`, and separately whether a run was observed),
  and logs `app.cron_wake_late` / `app.cron_wake_missed`; it changes nothing
  and never reports a job as completed. Use `always-on` for jobs that must
  never be missed.

## 6. Errors

Every **management API** error is `{"error": {"code", "message", "details", "state"}}`.
(Your own app's routes use PocketBase's shape: see section 2a.) Branch
on `code`, not `message`. `state` shows the app's current state when the
operation may have changed it. `409 operation_in_progress` means another
operation on the same app is running: wait and re-read state.

## 7. Limits to know

- Upload ≤ 64 MiB ZIP, ≤ 512 MiB unpacked, ≤ 10,000 entries, ≤ 128 MiB per
  file (defaults). Validation and extraction must finish within 30 s.
- Outbound network from app code is enabled for newly created apps by the
  factory application default; the host can change that default or override
  individual apps. Existing apps retain their stored setting. The host key can set
  `PLATFORM_EGRESS=on`: app code may then open TCP connections to **public**
  IPv4/IPv6 addresses (HTTP(S), SMTP, OAuth, redirects included) and use DNS
  through the container's resolvers. Loopback (the management API, other
  apps' workers), CGNAT, link-local and cloud-metadata
  addresses are refused (`connect: permission denied`, logged as
  `app.egress_blocked`).
- **LAN egress is a separate, per-app opt-in** (`PLATFORM_LAN_EGRESS=on`,
  host key only, default off, D66). It never enables networking on its own:
  it only adds RFC 1918 and IPv6 unique-local destinations **while
  `PLATFORM_EGRESS` is also on**. Loopback, link-local, cloud metadata
  (including the unique-local `fd00:ec2::/64`), CGNAT, reserved ranges and
  the platform's own container addresses stay refused, and the decision is
  made at connect time on the address your code resolved. Turning the
  permission off restarts the worker once, which drops its open connections
  and applies the new policy to every later connect. There is no destination
  allowlist, port filter or custom DNS: ask the host operator for the
  specific permission you need.
- With egress on, a start also requires the broker to
  signal ready within the 20 s deadline. If the broker exits afterwards the
  app shows `health: degraded`, outbound fails closed and the worker is not
  restarted automatically — restart the app to restore outbound. Other apps on this host remain reachable through
  their public hostnames like any internet site.
- **Native admin (`/_/`) and the superuser API** are blocked on your app's
  hostname (`403 forbidden`) when the app's policy is off. Newly created apps
  default to native admin access off (D109), and a host key can set
  `PLATFORM_ADMIN_UI` to `on` or to an IP/CIDR allow-list. With `on`, any
  client that can reach the hostname can reach the admin interface, and
  PocketBase enforces its own superuser authentication. A host signed in to the
  dashboard can always open the admin from **Open PocketBase Admin** (a short,
  session-bound grant, D76; `POST /api/v1/apps/{id}/admin-access`, dashboard session
  only, so not available to an API key). Apps with healthy managed access also sign in as
  the managed superuser through PocketBase's own sign-in (D119). The PocketBase token can outlive the grant.
  Behind a TLS proxy
  the platform sees the proxy's address unless the operator lists the proxy
  in `TRUSTED_PROXIES`; an IP allow-list without that cannot tell
  clients apart. Your app's own PocketBase (`e.realIP()`, rate limits,
  `superuserIPs`, its request log) is given the address the platform
  resolved in every case, so behind a trusted proxy it sees each client
  rather than the proxy. Native batches using superuser or unclassifiable
  credentials require the same dashboard access. Anonymous and ordinary
  native batches remain subject to PocketBase's settings and collection
  rules. A previously issued superuser token still works on ordinary direct
  record routes.
- **Logs** (`GET /api/v1/apps/$APP/logs`, key of that app or host key):
  worker stdout/stderr and lifecycle events, newest first, filtered by
  `since`, `until`, `level` (at least), `source`, sized with `limit` (1-1000,
  default 200) and paged with `cursor`;
  `DELETE` returns 204 after a confirmed clear. A 500 can mean a partial
  clear. Retention is bounded (default 20 MiB / 14 days);
  installer tokens, key tokens and your secret values are redacted when
  written (a secret you add later is not removed from earlier lines). A
  very chatty app has lines dropped (`app.output_dropped`).
- **Host log** (`GET /api/v1/host/logs`, **host key/session only**, D120): host-level events
  (`host.started`, sign-ins, key/app/settings changes) and a mirror of every app's start, stop,
  crash and eviction with `fields.reason`. Same filters and paging as the app log;
  `DELETE` clears it. Each entry is also a JSON line on the container's stdout.
- **PocketBase's own log** (`GET /api/v1/apps/$APP/pocketbase-logs`, **host
  key/session only**, D74): PocketBase's native `_logs` table — request logs,
  hook and cron errors, `$app.logger()` output. Same filters (`since`, `until`,
  `level`, `limit`, `cursor`) minus `source`, plus a read-only `retention` hint
  (`max_days` from PocketBase's own setting, `oldest`). It is **read-only**:
  PocketBase owns and prunes the table, `DELETE /logs` does not clear it, and
  there is no clear here. Reading never starts or wakes the app, so a dormant or
  crashed app's retained log is readable; it runs as the app's own identity
  (D82). Message and `data` values are redacted of your secrets and cut at
  8 KiB. These bytes count as app data, not as the platform's log storage.
- **Isolation** (D49, host only) is reported by `GET /api/v1/host/status` in `capabilities.isolation`. Check `mechanisms` and `landlock.state` for active protections. The operator selects auto, standard or strict at gateway startup.
- **Storage and limits** (`resources` on the app, `GET /api/v1/host/status`):
  `PLATFORM_STORAGE_ALLOWANCE` makes uploads fail with `507
  storage_allowance_exceeded`; writes by your app are measured every minute
  and a running worker over the allowance is terminated, then may wake again
  after the cooldown (`storage_over_allowance`). `PLATFORM_MEMORY_LIMIT`
  (host key) terminates a worker whose sampled RSS exceeds it, with a kernel
  backstop on allocations; a terminated worker cools down and is never
  disabled. CPU is observed, not limited. Nothing here is a quota unless the
  host status limits table says `hard`. A single file is capped at 64 GiB (D121).


## Move an app to another host (host key, D80)

An archive is the one portable form of an app: the same ZIP a backup writes.

1. On the source, `POST /api/v1/apps/$APP/backups` with `{"variables":true,"data":true}`
   (both default true) takes an archive; it returns the entry with its `id`. Then
   `GET /api/v1/apps/$APP/backups/$ID/download` saves the ZIP. The source needs an
   active release and pauses briefly while the copy is written. The ZIP is **not
   encrypted**: it holds password hashes and, with `variables`, every secret in plaintext.
2. On the destination, send `POST /api/v1/imports` with the `application/zip` archive part
   and an `application/json` options part. Set `id` when the archived one collides, and
   `hostnames` for any custom names. The archived hostnames are never claimed; a name
   another app routes is a `409 hostname_taken` that lists every conflict.
3. The response is an undeployed app with its active source release stored as an inactive
   release. Use the ordinary activation endpoint. Native users and data are preserved when
   the archive held them (an archive without data imports an empty database), egress and
   native admin access default off, and scheduled jobs are rediscovered on activation.
   Issue fresh app keys on the destination.

## Backups and same-app restore (D59, D80, D83)

Backup policy belongs to the host. A host key adds named schedules and sets one deploy
policy; there are no per-app backup settings.

```bash
# A schedule: cron in the host timezone (GET /api/v1/backup-schedules shows it), apps
# "all" (new apps join), "include" or "exclude" a list, contents, and a count kept per app.
curl -s -X POST -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \
  -d '{"name":"Nightly","cron":"0 3 * * *","selection":"all","variables":true,"data":true,"keep":3}' \
  "$API/api/v1/backup-schedules"
# PATCH/DELETE /api/v1/backup-schedules/$ID, POST .../$ID/run (Run Now),
# GET /api/v1/backups?app=&type= (every app's history and total bytes),
# GET|PATCH /api/v1/backup-destination (host only, D106). GET returns storage and configured.
# PATCH storage=local_zip retains credentials unless clear=true. remote_restic reuses saved
# settings or validates and initializes a missing repository with repository_url,
# repository_password and optional username + password. Never print these values.
# GET /api/v1/backup-snapshots lists snapshots with app_uuid, originating hostname, trigger and UUID-matched local_app_id (null for other apps).
# POST /api/v1/backup-snapshots/{backup}/import with JSON import options creates an undeployed app with a fresh UUID and empty history (D112).
# Each history entry has its own storage. For fresh-host recovery see docs/production.md.
# GET|PATCH /api/v1/backup-deploy  (enabled, selection, apps, keep; default on, all apps, 3)
```

- **What is captured.** One ZIP of the app's active release tree and settings, plus
  two optional parts (D80): `variables` (every variable, secret ones in
  **plaintext**) and `data` (`pb_data`: PocketBase databases and local uploads), together,
  while the worker is stopped under maintenance. The platform DB, keys, logs, other apps
  and external storage are not included. Archives are full copies (no deduplication), so
  expect each one to be about the size of `pb_data`. Take one on demand with
  `POST /api/v1/apps/$APP/backups`. Data in an archive is made portable on a private copy
  (the managed account removed, settings readable without this host's key, the PocketBase
  SMTP password dropped), so a data restore puts the app's own managed account back and
  the SMTP password must be entered again.
- **Where.** `<data>/backups/<app>/<trigger>/<id>.zip`, mode 0600 in 0700
  directories owned by the platform user. They are plain, **unencrypted**
  ZIPs (they contain PocketBase account data and password hashes, and secrets when
  they hold variables), have no passphrase, and are never uploaded anywhere.
  `GET …/backups/$ID/download` streams one; `DELETE …/backups/$ID` removes one.
  Protect the data mount and every copy. `POST …/backups/import` (multipart `archive`) attaches an uploaded archive of the same app to its history without restoring it (D93); an archive of another app is refused.
- **Types.** `manual` (`POST /api/v1/apps/$APP/backups`, optional `notes`), `scheduled`
  (made by a schedule, which stores its ID and starts with its name as the notes) and
  `deploy` (before an activation replaces an existing release; notes start as
  `v1 → v2`). A schedule's clock is persisted: a restart neither forgets nor repeats a
  run, and a run missed while down happens once. Schedules run one after another; a busy
  app is a logged skip, a failure is recorded in the schedule's `last_result` /
  `last_detail`, and the remaining apps still run. A deploy backup always holds core,
  variables and data. Failure before promotion aborts activation (422 `activation_failed` with
  `stage: "snapshot"`) with the previous release and data intact. Required backups must publish at the selected destination. A first deploy takes no backup.
- **Retention.** Count-based per app: `scheduled` per schedule, `deploy` per the deploy
  policy, `manual` never (delete explicitly). Older archives are deleted only after a new
  one is written and verified; a failed attempt keeps everything. Deleting or disabling a
  schedule keeps its backups. Backups obey the host free-space floor
  (`storage_floor_bytes`) and a 3 GiB / 20 000 entry / 1 GiB per-file bound; above it the
  backup fails closed.
- **History and notes.** `GET /api/v1/apps/$APP/backups` returns the app's history (id,
  type, schedule_id, notes, release, contents, size) plus the policies that apply to it,
  read-only. `PATCH /api/v1/apps/$APP/backups/$ID` with `{"notes": "…"}` edits the notes in
  the database only; the archive is never rewritten.
- **Who.** Only host keys read or change schedules and the deploy policy. An app key with
  Administer on an app (D69) manages that app's backups completely (create, download,
  restore, edit notes, delete any type, read the applicable policies) and, with the create
  duty (D64), imports as a new app. No other app key touches backups.
- **Restore.** `POST /api/v1/apps/$APP/restores` with the exact 64-hex `id`
  from the history and `"confirm": true`, optionally `"data"` and `"variables"` to
  choose which of the archive's parts are restored (default: all it holds). The archive
  is staged and validated
  (digests, app and release binding, a supported PocketBase version, database
  integrity, release tree hash), then `pb_data` is swapped; the original is
  kept until the restored pair starts. The archive is self-contained (D81):
  if this app's release row or tree is missing or damaged, the release is
  rebuilt from the archive, published and recorded, and the result reports
  `release_recovered: true`. Any failure or interruption puts the previous
  release, data and variables back. Restoring never changes host settings,
  keys, routing or the platform DB, and only this app's archive can be restored.

## Notifications (host settings, D41)

Host-level event notifications go to three channels you configure once;
the gateway delivers in the background (timeouts, bounded concurrency, a
per-channel/kind/app cooldown, a bounded retry for clearly transient
failures, no persistent queue), so a dead destination never blocks deploys
or API calls. Failures are logged in the affected app's lifecycle log as
`notification.delivery_failed`. The settings read also reports `delivery`
counters (delivered, dropped, failed, retried, recovered) — no payloads, addresses or
URLs — so an undelivered notification is visible without reading logs.

```sh
curl -s -X PATCH -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \
  -d '{"webhook":{"url":"https://ntfy.sh/my-topic","preset":"ntfy","events":["crash","activation_failed","low_storage"]},
       "telegram":{"bot_token":"…","chat_id":"-1001234567890","events":["crash","resource_breach"]},
       "smtp":{"host":"mail.example.test","port":587,"username":"…","password":"…","from":"platform@example.test","to":["ops@example.test"],"tls":"starttls","events":[]}}' \
  "$API/api/v1/host/notifications"
# One synthetic test message on one saved channel:
curl -s -X POST -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \
  -d '{"channel":"telegram"}' "$API/api/v1/host/notifications/test"
```

- **Channels:** `webhook` (custom `url`, `headers`, `body_template` with
  `{{event}}`, `{{type}}`, `{{category}}`, `{{app}}`, `{{message}}`, `{{time}}`
  placeholders, or `preset: "ntfy"` which ends the URL at the topic),
  `telegram` (`bot_token`, `chat_id`, optional `api_base`), and `smtp`
  (`host`, `port`, optional `username`/`password`, `from`, `to`, `tls`:
  `starttls` default, `tls`, or `none`: cleartext, for a trusted LAN relay
  that needs no login. Do not send an SMTP `username`/`password` with
  `tls:"none"`: they cross the network unencrypted. It is accepted
  (existing relays keep working) and the dashboard warns, but the platform
  does not block it).
  `http://` targets are accepted only for loopback hosts; everything else
  must be `https`.
- **Credentials are write-only and sealed.** Reads mask them as `null`.
  PATCH merges: absent keys keep their values, a `null` channel deletes
  it, and an absent or `null` credential keeps the stored one (so you can
  patch a read body back unchanged); `""` credentials are rejected.
  Invalid merged settings are `422 validation_failed` with `details.field`.
- **Event kinds** map from the platform's internal events: `crash` =
  worker crash or failed start, `activation_failed` = an activation that
  failed, `recovery_failed` = the revert also failed (app now disabled),
  `resource_breach` = memory/storage limit enforcement, `low_storage` =
  host free space crossed the floor (host-wide; no app). Each connector
  carries its own `events` list (D57) and delivers exactly those kinds:
  `[]` means it receives nothing, and `null`/absent means it inherits the
  legacy top-level `events` list as a compatibility fallback (the old
  one-selection-for-all-channels setup keeps working unchanged, and
  writing the top-level list still controls every connector that has no
  list of its own). Granular kinds
  (D56, default off):
  `worker_started`/`worker_stopped` (with the D55 `reason`),
  `worker_restarted`, `scheduled_wake` (a routine scheduled start —
  reported instead of `worker_started` for that transition, and never
  proof a PocketBase job ran), `scheduled_wake_late`/`_missed`/`_failed`,
  `app_created`/`app_updated`/`app_deployed`/`app_deleted`, and
  `key_created`/`key_revoked`, and `backup_failed` (a backup that failed or a scheduled
  one that was skipped, D91). Only successful mutations and actual
  transitions notify; payloads are allowlisted per kind (changed names,
  never values; key label/scope/id metadata, never key material). There
  is no `key_rotated` kind: no first-class platform-key rotation exists.
- **Per-app opt-out:** `PLATFORM_NOTIFY` is `on` (default) or `off` per app
  (host keys only, via the variables PATCH); `off` suppresses that app's
  notifications. It never reaches the worker and causes no restart.
- **Test endpoint** sends one synthetic message on the saved channel
  (bypassing subscriptions, cooldowns and toggles): `200` with
  `{delivered: true|false, error}` for provider outcomes, `422` when the
  channel is not configured. Errors are sanitized (no URLs or secrets).
- **Retries (D48) are bounded and conservative.** Background delivery
  makes at most three attempts per channel (1 s and 4 s backoff) and only
  for refused connections and transient responses (HTTP
  429/5xx, Telegram error 429/5xx, SMTP 4xx replies). Permanent rejections
  (other HTTP codes, SMTP 5xx, TLS trust failures, bad configuration) and
  uncertain outcomes (a timeout, or a connection lost around the SMTP end
  of data) are never retried. Webhooks may act before returning an error,
  so retries can duplicate effects. The test endpoint stays single-attempt.
- SMTP messages carry a standards-compliant `Date`, a `Message-ID` that is
  stable across retries of the same delivery (its domain is the sender's,
  never a destination), and a UTF-8 body with an RFC 2047-encoded Subject
  when it is not plain ASCII. CR/LF in header or address fields is still
  refused before anything is sent; TLS modes and trust behavior are
  unchanged.
- Delivery drops queued items on gateway restart: queued work does not
  survive a restart, and the `delivery` counters reset with it. A drop means zero attempts.
  A failure means no confirmed success after at least one attempt.
  The lifecycle log includes both outcomes with the attempt count.
  Provider limits: Telegram text is capped at 4096 chars, webhook bodies
  at 16 KiB, SMTP DATA at 32 KiB (D41).

## Host mail for apps (host key, D108)

Optional. `PATCH /api/v1/host/mail` saves one TLS upstream (`host`, `port`, `username`,
`password`, `from`); `POST /api/v1/host/mail/test` `{"to":"…"}` sends through it.
`PUT /api/v1/apps/{id}/mail` `{"use_host_mail":true,"sender_name":"…"}` points the app's stock
PocketBase SMTP settings at the private relay (host key only; `false` revokes it and disables the app's SMTP).

## Dashboard (browser UI)

Open the management URL root `/` in a browser and sign in with a **host
key**. That is the whole login: the dashboard exchanges the key once at
`POST /api/v1/sessions` (body `{"key": "..."}`; app keys get
`403 forbidden_scope`) for an `HttpOnly; SameSite=Strict; Path=/` session
cookie (`Secure` and `__Host-` named unless `COOKIE_SECURE=false`)
and forgets the key. Nothing is written to browser storage and no key ever
appears in a URL or a log. A session ends after **8 hours** at most or
**30 minutes** without a request, on `DELETE /api/v1/sessions/current`
(sign out), or when its key is revoked or expires; the API then answers
`401 session_expired` and clears the cookie. Reloading the page resumes a
live session. The UI grants nothing by itself; every button is an API call
your host key could make, and the platform enforces scope, expiry and
revocation on each one.

For scripts and agents nothing changes: send `Authorization: Bearer <key>`
(no cookie, no CSRF). If both a bearer key and a cookie are sent, the
bearer key wins. A cookie-authenticated change (anything but `GET`/`HEAD`)
must carry the session's token in `X-CSRF-Token` — returned by
`POST /api/v1/sessions` and, for a resumed page, in `caller.csrf_token` of
`GET /api/v1/info` — and, when the browser sends an `Origin`, that origin
must be the management host; otherwise `403 csrf_failed`.

Everything in this guide is in the UI: apps (provision, status/resources,
restart), releases (upload ZIP, activate with timeout polling, delete
inactive), variables and `PLATFORM_*` settings (secrets masked and
write-only), logs (filter, page, clear), import, backups (history, create, download, notes, delete, restore), the host Backups page (schedules, deploy policy), host settings and
status (with each limit's true enforcement kind), and keys (token shown
once at creation, with Edit, Revoke and Rotate controls per row). Permanent app deletion lives in a danger zone that
requires typing the exact app ID and confirming again. Notification
settings and per-channel test buttons are on the Host page.

An ordinary TLS reverse proxy that forwards the original `Host` needs no
extra configuration for the dashboard, exactly as for the API (D28): the
`Secure` cookie is the default because browsers see HTTPS, and no
forwarding header or trusted-proxy setting is read for sessions. Never
expose the plain-HTTP listener directly.

## Delegated PocketBase administration (D42)

A host enrolls an enabled deployed app with
`PUT /api/v1/apps/{id}/pocketbase/policy` and a JSON
`{"collections":{"pbc_123":["title"]}}` body. Copy the exact native
PocketBase base collection ID from its schema; the ID is not the collection
name. Choose visible scalar fields. An empty collection map still permits the
separate users and settings interfaces. Host-only
`POST /api/v1/apps/{id}/pocketbase/identity/rotate` rotates the private
identity. Neither route returns credentials.

When issuing an app key, supply `scope.permissions` with the minimum
required switches. The explicit object defaults every switch off.
Omitting it preserves the legacy Deploy bundle. Use the `/pocketbase`
management paths for records, ordinary users and app settings. Record list
requests accept `page` only and record writes return 204.

Example: configure one collection and issue a key with the two permissions
needed for create, read and update. Set `COLLECTION_ID` to the exact native
ID returned by PocketBase's collection schema API.

```sh
curl -sS -X PUT "$MGMT/api/v1/apps/$APP/pocketbase/policy" \
  -H "Authorization: Bearer $HOST_KEY" -H 'Content-Type: application/json' \
  -d '{"collections":{"'"$COLLECTION_ID"'":["title"]}}'
RECORD_KEY=$(curl -sS -X POST "$MGMT/api/v1/keys" \
  -H "Authorization: Bearer $HOST_KEY" -H 'Content-Type: application/json' \
  -d '{"name":"record-smoke","scope":{"type":"app","app":"'"$APP"'","permissions":{"read_records":true,"edit_records":true}}}' | jq -r .token)
RECORDS="$MGMT/api/v1/apps/$APP/pocketbase/records/$COLLECTION_ID"
curl -sS -X POST "$RECORDS" -H "Authorization: Bearer $RECORD_KEY" \
  -H 'Content-Type: application/json' -d '{"title":"delegated smoke"}' # 204
RECORD_ID=$(curl -sS "$RECORDS" -H "Authorization: Bearer $RECORD_KEY" \
  | jq -r '.items[] | select(.title == "delegated smoke") | .id' | head -1)
curl -sS -X PATCH "$RECORDS/$RECORD_ID" -H "Authorization: Bearer $RECORD_KEY" \
  -H 'Content-Type: application/json' -d '{"title":"delegated smoke updated"}' # 204
```

The read permission locates the record after create returns 204. Reads can be retried.
If a write response is uncertain, read the record before retrying; writes are
never retried by the gateway. Record reads and writes check the key and exact collection policy
before waking an idle on-demand app through the normal request path. The
request lease keeps it active for the operation, then the normal idle timeout
applies. Explicit Stop, disabled, undeployed and maintenance behavior is
preserved. An overlapping call returns `409 operation_in_progress`; wait and
read app state before making another call. Native calls are bounded to 4 s per
step. A `503 pocketbase_unavailable` includes a stable `details.reason` such
as `app_explicitly_stopped`, `worker_unavailable`,
`managed_identity_unavailable`, `pocketbase_connection_failed`,
`rate_limited` (PocketBase's own rate limit; nothing applied; honour `Retry-After`) or
`write_outcome_unknown`. The native dashboard keeps its configured access
policy.

## Operator appendix: first start

First start (operator, once): run the container with
`MANAGEMENT_HOST` (the management hostname) and
`MANAGEMENT_KEY` (32-256 printable characters; applied on every start,
so changing it later replaces only that one key). The platform refuses to
revoke the last non-expiring host key (`409 last_host_key`) and refuses to edit
it into an app key or give it an expiry (`409 last_host_key`), so create a
second one before retiring the first; an ordinary host key can also be rotated
in place with `POST /api/v1/keys/{key_id}/rotate` instead (D65). A revoked or expired row can be deleted outright
with `?purge=true` on that same URL; a live key cannot.
Leave `ENCRYPTION_KEY` unset or empty to use the key file in the data
directory. If you supply it, it must encode a 32-byte key in base64url. An
invalid value prevents startup, as does a key that does not match the
existing encrypted data.

## Regular accounts (D104)

Host or Administer this app can GET `/api/v1/apps/{id}/pocketbase/accounts`
for non-system auth collection IDs and editable fields. Append `/{collection}`
to list or POST (email, password and required fields), then `/{record}`
to GET, PATCH changed fields or DELETE permanently. A PATCH carrying
`password` resets the user's sign-in and ends their sessions (PocketBase
rotates the token key). PATCH only `{"@revokeTokens":true}` to revoke
sessions without changing the password. These routes wake the app
independently of the record policy. Files and relations use native admin.
