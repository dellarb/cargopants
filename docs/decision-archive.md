# Decision archive

Original texts of decisions that were replaced or rewritten. **Nothing here is current.** The rules
that apply today are in [contract decisions](contract-decisions.md), under the same IDs. This
file explains why something once worked differently. It is not updated.

### D3 — Bootstrap and the lockout rule

- **Bootstrap** (superseded by D122: `BOOTSTRAP_KEY` is gone): at start, if the key table is empty (never had a row, tracked
  by a `bootstrap_done` flag in the platform DB) and `BOOTSTRAP_KEY` is
  set, its SHA-256 is registered as host key `bootstrap` with no expiry, and
  the flag is set in the same transaction. The value must be 32–256 printable
  ASCII chars without whitespace; anything else is a startup error.
- After that, the variable is ignored (a warning is logged if it is still
  set; the value is never logged). Revoking every key never re-enables
  bootstrap.
- If the table was never bootstrapped and no variable is set, the management
  API answers `503 not_bootstrapped` except for discovery.
- **Lockout rule**: the platform refuses to revoke the last active host key
  that has no expiry (`409 last_host_key`), or to edit that key into anything
  else — a demotion or an expiry — with the same code (D67). Creating a host
  key with an expiry never satisfies this rule. The bootstrap key is
  non-expiring, so the rule holds from the first start.
- **Lost keys** (all secrets lost, not revoked): not solved by an API. The
  operator-held credentials are the recovery path: the configured management
  key (D45) for authentication and the private encryption-key backup (D12).
  There is no offline recovery command or endpoint; the earlier proposal for
  one is parked and superseded by D45.

*Rationale:* one numeric invariant ("≥ 1 live non-expiring host key") needs
no second auth system and makes lockout through the API impossible.

### D9 — Manifest and compatibility normalisation

*Amended by D84:* "the bundled version" below now means the app's pinned runtime, one of
the image's catalogue; upload also accepts a newer supported version for an upgrade.

```json
{
  "version": "1.2.0",
  "pocketbase": "0.43.1",
  "required_variables": ["SMTP_PASSWORD"],
  "name": "Notes",
  "description": "Shared notes app",
  "icon": "pb_public/icon.png"
}
```

- Strict JSON, UTF-8, ≤ 64 KiB, unknown keys rejected (later additions can
  relax this compatibly).
- `version`: `^[A-Za-z0-9][A-Za-z0-9._+-]{0,63}$`, not containing `..`.
  Case-sensitive, compared byte-for-byte, no ordering.
- `pocketbase`: an exact version. Normalisation: trim whitespace, strip one
  leading `v`, then it must equal the bundled version string exactly
  (`0.43.1`). No ranges. Mismatch is `422 incompatible_runtime` with
  `details.required` and `details.available`.
  *Bundled-version note (0.43.1):* PocketBase 0.42.0 added a global middleware
  that answers `401 Missing or invalid authentication.` (PocketBase's own JSON
  shape) to any request, on any route, whose `Authorization` header it does not
  recognise. The gateway still forwards `Authorization` to app hosts untouched,
  so a management key or any foreign token sent to an app host now gets that
  401 from the app's PocketBase instead of its former 404/static answer. It is
  still never the gateway's answer and never reaches management; clients must
  not send a platform key to an app host.
- **One policy, every start path (2/4 runtime audit follow-up).** The check
  is a single function (`lifecycle::runtime_compatibility`) and it is applied
  at upload, at activation preflight, and inside `launch()` — the one
  choke point every worker start goes through: routed wake, explicit restart,
  activation revert, portable-export restart and import. Before this, upload
  and activation checked while wake and restart started whatever the DB
  recorded, so after an image that bundled a different version an app could
  run unvalidated code and its documented recovery (`PUT /active`) would
  refuse it — the two paths disagreed. Now a mismatched release never starts
  anywhere: the wake path records `health: start_failed` and the D30 cooldown
  applies, restart answers `422 restart_failed`, activation answers `422
  incompatible_runtime` before any state change. The stored manifest's
  declaration is read for this check even when the manifest would fail other
  upload rules, so the refusal names the runtime rather than the file.
- **No automatic upgrade, no range, no migration.** The narrowest policy the
  pinned runtime supports: one version, exact match. Upgrading the bundled
  PocketBase is an image change plus new releases built for it, never a
  platform-initiated conversion of existing apps or their data; going back is
  the old image plus the documented `./data` backup taken before the change
  (see the operator-held release checklist, Upgrade notes). Data is never migrated or
  rolled back automatically, and a code revert is never reported as a data
  rollback (D14).
- `required_variables`: ≤ 100 unique ordinary variable names (D11); reserved
  `PLATFORM_*` names are not allowed. Checked at activation, not upload.
- Optional `name` ≤ 64 chars, `description` ≤ 512 chars, `icon` a path to a
  PNG/JPEG/WebP file inside `pb_public/` ≤ 256 KiB (SVG is refused because the
  dashboard would render it).

### D17 — Export passphrase and format (superseded by D80)

> **Superseded by D80.** There is no export endpoint, passphrase, `export.json` or
> `variables.age` any more: one archive format serves backup, restore and import.
> The record below is kept for the history of the format limits.

- `POST /apps/{id}/export` with JSON `{"passphrase": "…"}` → `200
  application/zip` stream. The passphrase is 16–1024 UTF-8 bytes and never
  goes in a URL or a log.
- The archive holds `export.json` (format version, app ID, hostname template,
  platform settings, manifest, PocketBase version, file SHA-256 list),
  `release/` (active release tree), `pb_data/` (consistent copy), and
  `variables.age`: all app variables (ordinary and secret) as JSON encrypted
  with the passphrase using the **age** format (scrypt recipient). Anyone
  holding the passphrase can decrypt it with the stock `age` tool; the host
  key is never used. No API keys, sessions or host settings are exported.
- Consistency: the worker is stopped under maintenance only while `pb_data` is
  copied into `tmp/`; then the prior state is restored and the archive is
  streamed from the staged copy. Copy phase bound: 300 s, else the export
  aborts and the prior mode is restored. An app needs an active release
  (`409 app_undeployed`). The staged snapshot is independent of the running
  app before ZIP preparation and streaming. A scheduled job due during
  maintenance can miss its run (D36).
- Version 1 is a single-disk ZIP with standard offsets. The limits are
  4 GiB minus 2 bytes for the archive and extracted bytes, 1 GiB per file,
  20,000 entries, 16 MiB of metadata and 4 MiB for `variables.age`. D7's path,
  archive type and compression-ratio checks apply, including its stricter
  release-file bounds under `release/`. Apply D7 depth and byte limits to the release-relative path, excluding the transport prefix. Native data paths are preserved and
  must be UTF-8 NFC. Export writes stored entries and reserves space for
  the copy and then for the ZIP.
- The metadata fields are `format_version` (1), `app_id`,
  `hostname_template`, `platform_settings`, `manifest`, `pocketbase` and
  `files` (path to lowercase hexadecimal SHA-256 for each file except
  `export.json`). `variables.age` contains the JSON array of
  `{name, value, secret}` entries. The scrypt work factor is 17 on export
  and capped at 18 on import. The hashes detect damage, and age
  authenticates the encrypted variables.

### D59 — Local ZIP backups with a deliberate, staged same-app restore

- **Choice: one plain ZIP archive per backup, no second system.** A backup is a
  complete copy of one app's **active release pair** — PocketBase's `pb_data`
  (its SQLite databases in their consistent on-disk state, and local uploads)
  plus the active release tree — written with the platform's existing export
  ZIP writer and read with its existing hardened ZIP validator. There is no
  backup daemon, sidecar, package, second mount, remote backend, repository
  credential or bespoke engine: the archive is a file under `<data>/backups`,
  the single bind mount the deployment already has. Archives are **full
  copies without deduplication**; storage is bounded by count rotation, not by
  content addressing, and is disclosed as such in `docs/production.md`.
- **Location and identity.** `<data>/backups/<app id>/<trigger>/<backup id>.zip`
  with the trigger `scheduled` or `pre_activation` and a 64-character
  lowercase-hex random ID. The path embeds the app's immutable ID and the
  trigger, so two apps and two triggers can never mix, and the directory is
  outside every app directory and outside every backup input. Count-based
  rotation is per app **and per trigger**: `keep_scheduled` (default 3) and
  `keep_pre_activation` (default 1), each bounded 1–100.
- **What is captured, together, from a stopped app.** The capture runs under
  the existing per-app operation lock and `maintenance` lifecycle: new
  ordinary requests are refused, the reconciler cannot wake or stop the app
  underneath the operation, another deploy or restore gets
  `409 operation_in_progress`, and the worker is stopped with its normal
  graceful signal (never force-killed for a backup; an in-flight PocketBase
  job is interrupted exactly as on any other stop). Ordinary HTTP requests
  drain for at most 5 s. A drain that does not finish is a **logged scheduled
  skip** with the app left serving, or an **abort of the activation** with the
  old release and data intact. No quiet-window polling exists: after the
  bounded drain the worker stops and the copy is taken.
- **Exclusions.** The platform DB, host key material, host credentials, platform logs, `tmp`,
  other apps, inactive release versions, the
  `backups` directory itself and any external storage an app's own
  PocketBase settings point at are never part of an archive. App variables
  were excluded here and are an optional part of an archive since D80.
- **Atomic publication, incomplete writes fail closed.** The archive is
  written to a private `.incoming-<id>.zip` (mode 0600, `O_EXCL`) in the same
  directory, fully flushed, then **reopened and verified** with the same rules
  restore applies (entry paths, declared sizes, per-file digests, app binding)
  before an `fs` rename publishes it and the directory is fsynced. Any error
  removes the incoming file, writes no history row and records the failure;
  the previous archive is untouched. Startup removes stray incoming files,
  archives whose history row is gone, and archives of apps that no longer
  exist. The last complete archive is therefore always retained until its
  replacement is complete.
- **Bounds, free space and rotation.** Before writing, the platform measures
  the pair, refuses above the documented archive bound (3 GiB total, 20 000
  entries, 1 GiB per file — below the ZIP64 threshold the reader refuses, so a
  written archive is always restorable), and enforces the existing host
  free-space floor plus the measured size on every write. Rotation runs only
  **after** a verified archive is published, off the request and deploy path;
  it deletes history rows first, then files, so a crash leaves a removable
  orphan file and never a history entry whose archive is already gone.
- **Triggers are per-app opt-in and off by default.** A scheduled trigger is
  an interval of 1–10080 minutes (default 1440) measured from the last
  attempt; a never-attempted enabled app runs at the next scheduler tick
  (20 s). The pre-activation trigger is separate. Both are settings, not
  app-mode or host-wide policy, and neither is ever enabled implicitly.
- **A required pre-activation backup precedes activation.** For an app that
  already has an active release, activation takes the backup of that existing
  pair inside the same operation, after maintenance, drain and stop, before
  the target release starts. A failure aborts the activation with the
  `activation_failed` shape (`stage: "snapshot"`), the previous release is
  restarted by the existing code-only revert path and its data is untouched.
  A first deploy has no prior pair and therefore never invents a checkpoint.
- **Restore is manual, host-scope and confirmed.** `POST
  /api/v1/apps/{id}/restores` requires the exact 64-hex backup ID of an
  archive **recorded for that app** and `confirm: true`; short IDs, `latest`,
  paths and another app's archive are refused (`404 backup_not_found`), so a
  cross-app restore is impossible. The operation takes the app's exclusive
  lock and maintenance, drains and stops the worker, extracts the archive into
  a private staging directory, and validates the pair before any rename:
  `backup.json` format version, app ID, the archive's recorded release, the
  bundled PocketBase version (a cross-version restore is refused rather than
  migrated), every file's digest, `pb_data/data.db` passing
  `PRAGMA integrity_check`, and the archived release tree hashing (D8) to the
  stored release row's `content_hash`. Only then is `pb_data` swapped: the
  original becomes `.restore-old` and the validated copy takes its place. The
  release tree is never rewritten in place because published releases are
  immutable and content-addressed; the restored **pair** is bound by setting
  the active release to the archive's recorded version in the same operation.
  D81 later added the one exception: a stored release that is missing or no
  longer hashes to its row is rebuilt from the archive and published by rename
  as part of the same restore.
- **Readiness decides; the whole pair is rolled back if it fails.** The
  restored pair must start and pass the normal readiness check. On success the
  original `.restore-old` is deleted and the prior run/sleep/disabled
  behaviour is put back (always-on keeps the worker, on-demand keeps it only
  if it was running, disabled is validated and stopped). On any failure or
  interruption the original data is renamed back and the previous release is
  the active one again — data is never rolled back independently of its code,
  and an activation failure never triggers a data rollback. Interruption is
  recovered at startup: a pending restore intent plus `.restore-old` means
  roll back before the generic intent sweep clears the record, so the app
  comes back on a coherent pair. Restore never changes host state, app
  secrets, platform variables, routing or the platform DB.
- **Archive confidentiality and permissions.** Archives are plain,
  **unencrypted** ZIPs (like export archives, which are also not fully
  encrypted), so they carry the same sensitivity as `pb_data`: account
  records and password hashes. They are created mode 0600 inside 0700
  directories owned by the platform user, workers run as their own identity
  and cannot read them, and there is no download endpoint — the archives are
  reachable only through the platform's own restore path on the host. The
  operator must protect the data mount and any copy taken of it; this is
  documented in `docs/production.md` and `docs/credentials.md`.
- **Scope of the API.** Three host-scope operations: read settings, history
  and status; patch settings (CSRF required); restore (CSRF required, explicit
  confirmation). App keys cannot read, configure or restore backups. There is
  deliberately no scheduling of host-wide backups and no off-host integration
  (D80 added a manual "back up now", a download and a delete). Backup outcomes are ordinary
  lifecycle log entries (`operation: "backup"`), not new D34/D56 notification
  kinds, so the notification vocabulary is unchanged.
- **Unchanged elsewhere.** D80 later merged export/import into this archive
  format; the statements above about a backup not being portable are replaced
  by it.

### D89 — App traffic: realtime streams free their request slots; request bodies stream (amends D23, D30)

- **Request slots.** An app request holds one of the app's 16 and one of the gateway's 128
  request slots while it waits for its response. A response that turns out to be a stream
  (`text/event-stream`, PocketBase realtime) gives both back as soon as its headers arrive;
  it still counts as in flight for idle shutdown and eviction (D30). Before, every open
  realtime tab held its slots for its whole life, so 16 open tabs answered every other
  request to the app with `503 capacity`, and 128 did so for the whole host.
- **Request bodies.** The bound was 8 MiB here; D90 made it the host setting `request_body_max_bytes` (default 128 MiB). A declared `Content-Length` above it is
  `413 payload_too_large` before a worker is woken. GET and HEAD bodies are still read
  first, within 30 s, because only a bodyless GET/HEAD is ever retried. Every other body is
  forwarded as it arrives instead of being held in gateway memory: past that bound of actual
  bytes the forward is aborted and answered `413 payload_too_large`, and 30 s without any
  body data answers `408 request_timeout`. A slow upload is therefore no longer limited to
  30 s in total.
- **Response deadline.** `PLATFORM_EXEC_TIMEOUT` starts once the body has been sent, so a
  long upload does not eat into the app's time to answer.

### D90 — The largest app request body is a host setting (amends D89, D23)

- **Setting.** `request_body_max_bytes` in host settings (`GET/PATCH /api/v1/host/settings`,
  and the dashboard Host page as MiB). Default 128 MiB (134217728 bytes); accepted range
  1 MiB to 1 GiB, `422 validation_failed` outside it. Stored as a `host_settings` row; an
  absent row means the default, so an existing install needs no migration. It applies live:
  `reload_routes` mirrors it into the gateway, as with the storage floor (D32).
- **Scope.** Every app request body except GET and HEAD. A declared `Content-Length` over the
  limit is `413 payload_too_large` before a worker is woken; a streamed body that passes it is
  cut off and answered `413`. A body that stalls for 30 s is `408` (D89).
- **GET and HEAD.** Their bodies are held in memory, and up to 128 requests can be in flight,
  so they keep a fixed 8 MiB bound whatever the setting says. Real GET requests have no body.

### D94 — Trusted add-ons and the private PDF Reader channel (superseded by D103)

> **Superseded by D103.** The bundled extension runtime this record introduced — the catalogue,
> grants, private channel, workers and their API — has been removed. The
> `PLATFORM_ADDON_PDF_READER` grant setting, the `/v1/addons` private API and the `addon_*`
> codes are gone. The record below is kept for history only.

- Only the image supplies add-ons. The compiled catalogue selects the worker,
  operations and limits. PDF Reader is the first entry. There is no installation,
  executable upload, shell command or arbitrary file path in the API.
- The host grants all operations for one app through the reserved variable
  `PLATFORM_ADDON_PDF_READER` (D11). Only `on` enables it. Default, deletion
  and `off` deny it. Grants stay with the destination, outside archives (D80).
- The D49 broker handles serving workers' connects even with egress off. One
  fixed address selects an internal socketpair. It creates no network listener.
  The broker supplies the app identity. Every other destination retains D35/D66.
  Discovery and calls belong to the private API only.
- Each accepted invocation gets a separate identity and process with hard
  limits. Isolation failure denies the call. No new platform database schema,
  worker restart or public management route.
- **Audit.** Every call that reaches the channel, granted or refused (including
  a refusal for a missing grant), writes one lifecycle entry (D31) to the calling
  app's log: `Add-on call` (info, 200) or `Add-on call refused` (warn for 4xx,
  error for 5xx). Fields: `addon`, `operation` (catalogue names, else `unknown`),
  `status`, `code` (refusals), `output_bytes` (success) and `duration_ms`. Never
  logged: document bytes, file names, option names or values, results, worker
  stderr. The entries follow D31's size and age bounds and are cleared with the
  log. No separate store, event kind or notification.

### D103 — Remove the bundled extension runtime (supersedes the extension decisions)

- **Removed.** The bundled trusted extension runtime is gone: the catalogue, host enablement,
  per-app grants and declines, the private channel and its socket-broker destination, the
  release manifest's `extensions` declarations, promotion approval (`content_hash`,
  `extension_approvals`), the workspace invocation, the worker crates and Python worker, their
  libraries and licences in the image, and the extension pages of the dashboard. The
  management routes `GET /api/v1/extensions`, `PATCH /api/v1/extensions/{extension}`,
  `GET /api/v1/apps/{id}/extensions` and `PUT|DELETE /api/v1/apps/{id}/extensions/{extension}`
  (and `/decline`) no longer exist and answer `404 not_found`. The app object loses
  `unsatisfied_extensions` and `pending_extensions`; a release loses `extensions`; promotion
  takes only `version` again. The `PLATFORM_EXTENSION_URL` and `PLATFORM_APP_WORKSPACE_DIR`
  worker variables and `EXTENSION_TIMEOUT_SECONDS` are gone.
- **Upgrade (migration 22).** Schema 22 adds one step that drops `extension_grants`,
  `extension_settings`, `extension_declines` and `legacy_release_extensions` with everything
  they held, and deletes the pre-extension `PLATFORM_ADDON_PDF_READER` setting. Steps 20 and
  21 keep their numbers and SQL (a fresh database or one below 20 replays them), so the
  tables exist only inside the upgrade transaction. Every other table — apps, releases,
  variables, keys, backups, sessions — is untouched, and the existing app data (`pb_data`)
  is not touched at all. A manifest that still carries `extensions` is refused like any
  other unknown field (`manifest_invalid`). An archived `PLATFORM_ADDON_PDF_READER` setting
  is refused like any other unknown `PLATFORM_` setting (`reserved_variable`). Migration 22
  is what makes the old schema numbers safe: a schema-21 database had those tables and
  step 21 alone would never run again on it.
- **Nothing else changes.** Stock PocketBase, provisioning, hostnames, egress (including LAN
  egress, D66), scheduled jobs, backups, portability (export/import/restore), notifications,
  keys and delegated administration are unchanged. No extension code remains outside the
  database migrations: the socket broker has no special destination for an extension channel,
  the launcher has no worker mode, and the image ships no worker executables, `libpdfium`,
  Python engines or extension licences.

### D105 — One-click stock admin as the named superuser, the default for eligible apps (extends D76, D72, D29)

**Choice.** For an **eligible app**, **Open PocketBase Admin** lands on the stock dashboard
already signed in as the app's **named superuser**, through PocketBase's own sign-in. There is
no flag, setting or toggle. An app is eligible when it has a stored named-superuser credential
(below) and runs a PocketBase version the handoff was tested against; any other app gets D76
exactly as before. The shipped dashboard is stock and untouched; its normal login stays
available. Managing or injecting superusers beyond what is below is deliberately deferred.

- **Who can start it.** Exactly who can open the admin under D76: a host dashboard session
  mints a code (CSRF + `Origin`), the code redeems once within 60 seconds for that app, and the
  grant cookie (30 minutes, never past the session) gates every `/_` path. Nothing widens it.
- **The handoff.** Redeeming the code for an eligible app also issues a **ticket** held in
  gateway memory: bound to the app and to that grant cookie's hash, valid 30 seconds, consumed
  by its first use. It sends the browser to `/_/handoff/start`, which sits inside the reserved
  `/_` (the D29 gate and the D76 grant apply). The gateway then consumes the ticket, checks the
  app's PocketBase version is one the handoff was tested against (`TESTED_VERSIONS`; 0.43.1),
  opens the stored credential and posts it to the worker's own
  `/api/collections/_superusers/auth-with-password` over the worker loopback. The answer is
  PocketBase's ordinary one: its password and **MFA** policy decide, and it issues its ordinary
  **refreshable** `auth` token and record. The gateway returns a small page (`no-store`,
  `no-referrer`, `nosniff`, a nonce-only CSP) that writes that session into the stock bundle's
  own auth-store entry and goes to `/_/`. From there the bundle's native `auth-refresh`
  renews it. Writing that entry is the one integration point and is bundle-version-specific,
  which is why the version is gated. No MFA step, password policy or token rule is bypassed or
  imitated.
- **Fallback.** Anything else — an ineligible app, no stored credential, an untested PocketBase
  version, MFA required, the sign-in refused, a spent, expired, wrong-app or missing ticket, the
  worker not answering — is `303` to the stock `/_/` sign-in. Nothing is revealed about why.
- **The credential.** Kept for the named superuser the host
  provisioned through the API (`create app` with `superuser`, or `POST
  /api/v1/apps/{id}/superusers`): one per app, the most recent winning. It is sealed with the
  platform key (XChaCha20-Poly1305, bound to the app id) in the platform database's `meta` table and
  is read only inside `/_/handoff/start`, held in memory for that one request and zeroized.
  It is never returned by any API, never an app variable or part of a worker's environment,
  never in a log, a URL, an export, a backup (host state is never captured, D80/D83) or a
  response to the browser; the only thing the browser receives is the token PocketBase issued.
  The managed identity is not used (D72).
- **Superseded in part by D119.** The sign-in credential is now the managed superuser; the
  stored named credential below is kept as before but no longer read by the handoff.
- **Retention and reset.** It is deleted when: the app is deleted; a native superuser of the
  app is edited or deleted through the platform API (`PATCH`/`DELETE
  …/pocketbase/superusers/{record}`, D69), whichever account it was; PocketBase refuses it
  (`400`: password changed, data restored or imported, account removed). Apps created before
  this decision have none and use the normal login. To restore one-click for an app after any
  of these, provision a named
  superuser again with `POST /api/v1/apps/{id}/superusers` (a new email: an existing email is
  `409`). There is no endpoint that reads it or sets it directly.
- **Logout and session lifetime, stated honestly.** The session in the browser is a
  PocketBase token with PocketBase's own lifetime (its default is one day) and it renews
  natively. Signing out of the platform dashboard, revoking or demoting the key, expiry, disabling or
  deleting the app end the D76 grant at once, so `/_` is blocked again for that browser — but a
  token PocketBase already issued is not revoked by that; PocketBase has no per-token
  revocation, and it stays valid for direct API calls it can answer until it expires or the
  account's token key rotates (a password change, or deleting the account). The stock UI's own
  logout only clears the browser's copy. A host who needs the end of a session immediately
  rotates that superuser's password or deletes it.
- **Trusted-operator model.** This does not widen who may administer an app: a host already
  can open the native admin (D76) and read, create and change superusers (D69). It does mean
  that the platform holds one app superuser password per app that it would otherwise never see,
  sealed under the platform key like the other secrets it stores (D12). That is the price of
  one click, and the retention rules above keep it to the minimum.
- **Also fixed here.** The gateway used to forward a request with no body (the stock dashboard's
  `auth-refresh`) as an empty chunked stream, which PocketBase answers `400`. It is now forwarded
  as a known-empty body; nonempty and streamed bodies, GET/HEAD handling and the rule that a
  write is never replayed are unchanged (D89).

### D107 — Fast deploy with ZIP fallback (superseded by D112)

Host operators may set `fast_deploy` for Remote Restic. It defaults to false.
The preference is dormant on Local ZIP. A required deploy still blocks on
local capture. With the option enabled, the gateway syncs the stage and
records a pending job before promotion, then uploads after activation.
Manual and scheduled captures and blocking deploys retain D106 behavior.

Backup history exposes `deploy_state`. A pending or failed job has a provisional
ID and intended storage, with no archive actions. Success replaces the ID
with the remote snapshot ID and clears the state. Failed or interrupted
uploads emit a backup failure alert and use the same capture for a verified
local ZIP (`fallback`). If publication fails, retain the stage and alert.
Restart recovers unfinished jobs locally. Only published backups rotate.
See [production](production.md) for the host-loss window and recovery.

### D115 — Product rename and the dev-host cutover (extends D4, D74, D75)

The working title changes (the current name and every value below are in
`docs/naming.md`). Only product-derived surfaces change; every name fixed by
the spec stays (`PLATFORM_*`, `platform.db`, `platform.key`, the app and
backup layout, app hostnames, `/api/v1`).

- **Renamed constants** (`docs/naming.md`, `src/naming.rs`): `PRODUCT_NAME`,
  `ENV_PREFIX`, `IMAGE_NAME`, `KEY_TOKEN_PREFIX`, the four session and
  admin-grant cookie names, and the launcher (`<PROCESS_TITLE>-launcher`).
  `BINARY_NAME` stays the neutral gateway executable (and Compose healthcheck
  target); the new `PROCESS_TITLE` carries the branded process title
  (`PR_SET_NAME`), the `--version` product line and the D75 managed-identity
  email prefix.
- **Image reference:** `IMAGE_NAME` is the local image name; both Compose
  files default `PLATFORM_IMAGE` to `<IMAGE_NAME>:runtime`. `IMAGE_NAME`
  alone does not control Compose; the `image:` line in `compose.yaml` is edited with it.
- **Old keys stay valid.** New tokens use `<KEY_TOKEN_PREFIX>_`; tokens issued
  under an earlier prefix (`LEGACY_KEY_TOKEN_PREFIXES`) continue to
  authenticate because lookup is by SHA-256 and the prefix is only a shape
  hint (D4). Log redaction masks both the current and every legacy prefix
  (D31). The D75 managed-identity email format is unchanged in shape; existing
  stored emails stay as stored.
- **No env alias.** D116 supersedes the prefix itself: operator variables are
  bare, unprefixed names (`DATA_DIR`, `MANAGEMENT_HOST`, …), so no rename ever
  touches the operator env file again. Retired prefixed names (working-title
  and `CARGOPANTS_` forms) are ignored because unknown process variables are
  never read. The app-facing
  `PUBLIC_URL_PRIMARY` is bare too (D72). New cookie names require one
  dashboard sign-in and reopen any in-flight admin handoff (D10, D76, D105).
- **Rehearsal before rollout:** restart an existing-data copy on a disposable
  dev host with the renamed env file and unchanged values; verify old and new
  keys authenticate, dashboard login works, existing apps and data are intact,
  and no archive or path changes. Repo rename, image publication and live-host
  cutover remain under explicit operator approval.
