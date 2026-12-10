# Contract decisions (Phase 0)

Each decision resolves an edge the spec left open. Format: **choice**, then
*rationale*. IDs (`D1`…) are referenced from the spec, the OpenAPI contract
([`../contract/openapi.yaml`](../contract/openapi.yaml)), the
[state machine](state-machine.md) and the [permission matrix](permissions.md).
None of these materially changes approved behaviour; the items needing an
operator answer are collected in the Phase 0 handoff.

## Identity and routing

### D1 — App IDs, hostnames and the default hostname

- **App ID**: chosen by the creator, immutable, `^[a-z][a-z0-9-]{1,30}[a-z0-9]$`
  (3–32 chars, a valid DNS label, no `--` at positions 3–4 so it can never
  look like punycode). Reserved IDs: none (paths never put a verb where an ID
  goes, see D19).
- **Hostname input**: either a full FQDN or a template ending in the label
  `#`, e.g. `notes.#` or `#`-free `notes.example.com`. `#` stands for the host
  base domain. A bare `#` (the base domain itself) is rejected.
- **Normalisation**: ASCII only (IDNs must be supplied as `xn--` A-labels),
  lowercased, one trailing dot stripped. Each label 1–63 chars of
  `[a-z0-9-]`, not starting or ending with `-`; at least two labels; total ≤
  253; no port, no IP literal, no wildcard.
- **Uniqueness**: resolved hostnames are unique across apps and never equal
  the management hostname. Enforced by a unique index on the resolved name
  plus a check against the management host in the same transaction.
- **Default**: `{id}.#`. If the base domain is unset and no FQDN is given,
  creation fails with `422 base_domain_unset`.
- **Who may change**: hostnames are the reserved setting `PLATFORM_HOSTNAME`,
  writable by host callers only.

*Rationale:* a template keeps base-domain moves cheap and explicit; IDs that
are DNS labels make the default hostname always valid; caller-chosen IDs keep
agent workflows readable and idempotent.

### D2 — Base-domain changes

**`PATCH /host/settings {"base_domain": …}` re-resolves every `#` template in
one transaction.** Before commit it checks every resulting hostname for
validity, uniqueness and collision with the management host; any failure
rejects the whole change with `409 hostname_conflict` and lists the
offending app IDs. Explicit FQDN apps are untouched. After commit the
in-memory routing table is swapped atomically; in-flight requests finish on
their old route. Unsetting the base domain is rejected while any app uses a
`#` template.

*Rationale:* the spec requires validation against every route before commit;
an atomic swap avoids a half-moved host.

### D19 — Management host, ports and unknown hosts

- The management router answers **only** when `Host` equals the management
  hostname (port ignored, case-insensitive, one trailing dot ignored), on:
  - the main listener in shared mode, or
  - the management listener only, in separate mode (the main listener then
    treats the management hostname like any unknown host).
- The management listener in separate mode answers only the management host;
  anything else is `421 misdirected_request`.
- App hosts never reach management code: every path, including `/api/v1/*`,
  `/openapi.json` and `/SKILL.md`, is proxied to that app's PocketBase.
- Unknown hosts get `404 unknown_host` with no app inventory hints and never
  wake anything. Missing/duplicate/malformed `Host` → `400`.
- Both listeners reject absolute-form targets, CONNECT and protocol upgrades
  before host dispatch (`400 bad_request`).
- No verbs in place of IDs: collection-level actions use separate nouns
  (`/api/v1/imports`), so no app ID needs reserving.

## Keys, sessions and bootstrap

### D3 — Bootstrap and the lockout rule

- **Bootstrap**: at start, if the key table is empty (never had a row, tracked
  by a `bootstrap_done` flag in the platform DB) and `<ENV>_BOOTSTRAP_KEY` is
  set, its SHA-256 is registered as host key `bootstrap` with no expiry, and
  the flag is set in the same transaction. The value must be 32–256 printable
  ASCII chars without whitespace; anything else is a startup error.
- After that, the variable is ignored (a warning is logged if it is still
  set; the value is never logged). Revoking every key never re-enables
  bootstrap.
- If the table was never bootstrapped and no variable is set, the management
  API answers `503 not_bootstrapped` except for discovery.
- **Lockout rule**: the platform refuses to revoke the last active host key
  that has no expiry (`409 last_host_key`). Creating a host key with an
  expiry never satisfies this rule. The bootstrap key is non-expiring, so the
  rule holds from the first start.
- **Lost keys** (all secrets lost, not revoked): not solved by an API. See
  the handoff: operator decision on an offline recovery command.

*Rationale:* one numeric invariant ("≥ 1 live non-expiring host key") needs
no second auth system and makes lockout through the API impossible.

### D4 — Keys: format, storage, expiry and management authority

- Generated token: `<KEY_TOKEN_PREFIX>_` + 43 chars base64url (32 random
  bytes from the OS CSPRNG). Shown only in the create response.
- Stored: `sha256(token)` (unique index), name, scope, app ID, created, expires,
  revoked, last-used (coarse, ≤ 1 write/min). High-entropy tokens make a
  fast hash sufficient; lookup is by hash.
- Presented as `Authorization: Bearer <token>` only. Keys never go in URLs.
- **Expiry**: `expires_at` is RFC 3339, must be in the future and at most 10
  years out, or `null` for never. Checked on every request; no grace period.
- **Revocation** is immediate (`DELETE /keys/{key_id}`), keeps the row as an
  audit stub (`revoked_at`), invalidates its sessions, and is idempotent.
- **Errors**: `401 invalid_key` (unknown or malformed), `401 key_expired`,
  `401 key_revoked`. Revealing expiry to the holder of the token leaks
  nothing to anyone else.
- **Management authority: only host keys create, list and revoke keys**, of
  both kinds (confirms the spec's proposed default). App keys cannot mint
  keys for their own app.
- Deleting an app deletes its keys.

*Rationale:* an app key that can mint keys turns a leaked key into a
permanent one; the operator controls key lifetime.

### D5 — Scope enforcement

Two scopes: `host` and `app:<id>`. Every route declares its allowed scopes
(`x-scopes` in the contract); the router enforces it centrally before the
handler runs. An app key addressing another app's ID gets
`404 app_not_found` (no inventory disclosure); addressing a host-only route
gets `403 forbidden_scope`. App keys writing reserved `PLATFORM_*` variables
get `403 reserved_variable`. A variable write authenticated with an app key
revalidates the key's app binding, expiry and revocation in the same
transaction as the write. See [permissions.md](permissions.md).

### D10 — Dashboard sessions, CSRF and TLS

- `POST /api/v1/sessions {"key": "<host key>"}` exchanges a **host** key for a
  session; app keys get `403 forbidden_scope`. The key travels in the JSON
  body, never a URL.
- Session token: 32 random bytes; only its hash is stored. Cookie:
  `HttpOnly; SameSite=Strict; Path=/`, plus `Secure` and the `__Host-` name
  when `<ENV>_COOKIE_SECURE=true` (default). Absolute lifetime 8 h, idle
  timeout 30 min, no refresh beyond the absolute lifetime.
- The response carries a `csrf_token`. Every cookie-authenticated request
  other than `GET`/`HEAD` must send it in `X-CSRF-Token` and, if an `Origin`
  header is present, it must equal the management origin; otherwise
  `403 csrf_failed`. Bearer-authenticated requests are not cookie-based and
  need no CSRF token. If both are present, the bearer key wins and the
  cookie is ignored.
- A session dies when it expires, on `DELETE /api/v1/sessions/current`, or
  when its key is revoked or expires.
- TLS: the platform speaks plain HTTP behind a TLS-terminating proxy. Secure
  cookies are still set by default because browsers see HTTPS. Plain-HTTP
  local testing needs `<ENV>_COOKIE_SECURE=false`, which is logged as a
  warning at start.
- Session endpoints are part of the contract now; implementation is Phase 7
  unless Phase 1 needs them earlier.

## Superuser provisioning

### D6 — Initial superuser mechanism (no argv/log exposure)

**Mechanism: a platform-owned bootstrap hook, run by a one-shot sandboxed
`pocketbase migrate up`, reading credentials from a FIFO in the app's private
temp directory.**

1. `POST /apps` requires `superuser: {email, password}` (password 8–71
   characters, PocketBase's own minimum is 8; bcrypt limits the maximum).
2. The platform creates the app directories, then a FIFO (mode `0600`) at
   `apps/<id>/tmp/provision.fifo` with `mkfifo`.
3. It starts the launcher in its **provision mode**:
   `pocketbase migrate up --dir=<pb_data> --hooksDir=<image-owned provision
   hooks dir> --migrationsDir=<empty dir> --hooksWatch=false
   --automigrate=false`, under the same Landlock/seccomp policy as a worker,
   with no TCP bind permission at all. The hooks directory is read-only,
   ships in the image, and is never in `./data`. The release's hooks never
   run in this step.
4. The hook (in `onBootstrap`, after `e.next()`) reads one JSON line from the
   FIFO, **creates** the superuser (never updates an existing one), and
   writes a result file `provision.result` (mode `0600`) containing only the
   record ID and the superuser count. Any failure exits non-zero.
5. The platform writes the JSON into the FIFO with a non-blocking open and a
   deadline, waits for exit (≤ 15 s total), requires exit 0 **and** a valid
   result file, then removes the FIFO and result file. Only then does it
   commit the app row and answer `201` with `superuser: {email, created:
   true}`. On any failure it removes everything it created and answers
   `422 superuser_invalid` (PocketBase validation message passed through, it
   never contains the password) or `500 provisioning_failed`.

Properties: the password is never in argv, env, files, logs, responses or
process metadata; it passes through a kernel pipe buffer only. It is never
stored by the platform (PocketBase stores its own bcrypt hash). No setup
token is ever generated, because PocketBase prints an installer token only
when `serve` starts with zero superusers, and every created app has one
before any `serve`.

Evidence (Phase 0, unsandboxed, AMD64, pinned v0.40.6, digest-verified):
FIFO + `migrate up` + hook created a superuser that could then authenticate
via `auth-with-password`; a 7-char password failed with exit 1 and the
message `password: Must be at least 8 character(s).`; `serve` against data
with zero superusers printed a `/_/#/pbinstall/<JWT>` URL to stdout. Phase 1
must re-verify under the launcher on both architectures (the launcher needs a
provision mode with no `--http` and the FIFO path readable).

Defence in depth: worker stdout/stderr capture (Phase 3) redacts any
`pbinstall/` token, and activation refuses to `serve` an app whose
provisioning is not recorded as complete.

Imports (Phase 5): native superusers come from the imported `pb_data`. A
`superuser` in the import request is optional; it is **created only if the
email does not already exist** (otherwise `409 superuser_exists`), and the
import fails with `422 superuser_required` if the data would end up with zero
superusers.

*Rationale:* stock `superuser upsert` takes the password in argv. A hook run
by stock PocketBase under the sandbox needs no fork, no blanket bypass and no
network listener. Requiring credentials at creation means an uninitialised
superuser route never exists.

## Releases

### D7 — Archive layout, normalisation, path safety and limits

- Body is raw `application/zip` (not multipart). The **version comes from the
  manifest**, never from the URL or a form field.
- Allowed top-level entries: `manifest.json` (required) and the directories
  `pb_hooks/`, `pb_migrations/`, `pb_public/`. Anything else, including
  `pb_data`, is `422 archive_invalid` with `details.path`.
- Missing native directories are normalised to empty directories at staging.
  Directory entries are optional; only regular files carry content.
- Rejected entries: symlinks, hardlinks, devices, FIFOs (Unix mode bits in
  external attributes), encrypted entries, compression other than
  stored/deflate, multi-disk archives, absolute paths, `\`, drive letters,
  `.` or `..` segments, empty segments, NUL/control characters, invalid
  UTF-8, segments > 255 bytes, paths > 1024 bytes, depth > 32, any
  `node_modules` segment, and files starting with ELF/Mach-O/PE magic or named
  `*.so`, `*.node`, `*.dll`, `*.dylib`, `*.exe`.
- Duplicates: two entries whose paths are equal after Unicode NFC
  normalisation and full Unicode case folding are ambiguous and rejected,
  including explicit directory entries. Implicit parent directories also
  need consistent spelling. Central directory and local headers must
  agree, and local entry spans must not overlap.
- Limits (defaults; host settings in Phase 3): archive ≤ 64 MiB, ≤ 10,000
  entries, uncompressed total ≤ 512 MiB, single file ≤ 128 MiB, per-entry
  compression ratio ≤ 200:1. Declared sizes are checked before writing and
  actual decompressed bytes are counted while writing; exceeding either
  aborts.
- Free space: the upload is rejected with `507 insufficient_storage` if the
  host floor would be crossed by archive + declared uncompressed size.
- Staging: extract into `apps/<id>/tmp/staging-<random>/`, fsync, then
  `rename` to `apps/<id>/releases/<version>/` (same filesystem, atomic). Files
  are written `0444`, directories `0555`; archive modes are ignored.

### D8 — Deterministic content hash

`content_hash = "sha256:" + hex(SHA-256(L))`, where `L` is the concatenation,
in ascending byte order of path, of one line per **regular file** in the
normalised tree: `hex(SHA-256(file bytes)) + "  " + path + "\n"` (the
`sha256sum` format). Paths are relative, `/`-separated, NFC. Directory
entries, empty directories, timestamps, modes, compression and ZIP metadata
do not affect the hash. So the same content re-zipped by a different tool has
the same hash, and two different trees never share one (modulo SHA-256).
Phase 2 ships a golden-vector test.

### D9 — Manifest and compatibility normalisation

```json
{
  "version": "1.2.0",
  "pocketbase": "0.40.6",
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
  (`0.40.6`). No ranges. Mismatch is `422 incompatible_runtime` with
  `details.required` and `details.available`.
- `required_variables`: ≤ 100 unique ordinary variable names (D11); reserved
  `PLATFORM_*` names are not allowed. Checked at activation, not upload.
- Optional `name` ≤ 64 chars, `description` ≤ 512 chars, `icon` a path to a
  PNG/JPEG/WebP file inside `pb_public/` ≤ 256 KiB (SVG is refused because the
  dashboard would render it).

### D20 — Upload idempotence

Same version + same content hash → `200` with the existing release
(`created: false`). Same version + different hash → `409 version_conflict`
with both hashes. New → `201`. A release whose staging failed leaves no row
and no directory.

## Variables and settings

### D11 — Variables, reserved settings and update failure

- Names `^[A-Z_][A-Z0-9_]{0,127}$`. Values: UTF-8, no NUL, ≤ 32 KiB each, ≤
  256 KiB per app in total.
- Names the launcher controls are refused (`422 reserved_variable`): `HOME`,
  `TMPDIR`, `TZ`, `PATH`, `GOMAXPROCS`, `GOMEMLIMIT`, `GOGC`, `GODEBUG`,
  `GOTRACEBACK`, and any `LD_*`.
- `PLATFORM_*` names are typed platform settings, host-writable only. The
  allowed set is closed: `PLATFORM_HOSTNAME`, `PLATFORM_MODE`,
  `PLATFORM_IDLE_TIMEOUT`, `PLATFORM_EXEC_TIMEOUT`, `PLATFORM_EGRESS`,
  `PLATFORM_ADMIN_UI`, `PLATFORM_NOTIFY`, `PLATFORM_STORAGE_ALLOWANCE`,
  `PLATFORM_MEMORY_LIMIT`; each is validated by type. Settings owned by a
  later phase are rejected with `422 unsupported_setting` until that phase
  implements them. They never reach the worker environment.
- **Secrets**: `secret: true` makes a value write-only. Reads return
  `{"secret": true, "value": null}`. Turning a secret into a non-secret
  requires supplying a new value. Secret values never appear in errors or
  logs.
- **Update**: `PATCH /apps/{id}/variables` takes
  `{"variables": {"NAME": {"value": "…", "secret": false} | null}}` (`null`
  deletes). The whole patch is validated, then committed in one transaction.
  Deleting a variable the active release requires is `422 required_variable`.
- **Restart**: after commit, if the app has a running worker and an ordinary
  variable or a runtime-relevant setting changed, it restarts once through
  the activation path with the same version (drain, stop, start). Dormant
  apps stay dormant. Platform-only changes (`PLATFORM_NOTIFY`, timeouts) apply
  without restart.
- **Restart failure**: settings stay committed; nothing is rolled back and the
  code is not reverted (code did not change). The worker stays stopped with
  `health: start_failed`; mode is unchanged. Response `422 restart_failed`
  with `details.committed: true` and the persisted (redacted) variables in
  `state`. A later request or correction retries normally (Phase 3 cooldown
  applies to always-on).

### D12 — Encryption key

32-byte key: from `<ENV>_ENCRYPTION_KEY` (base64url) or else generated once
into `<data>/platform.key` (`0600`, written with `O_EXCL`). Generation requires
the setting to be absent. A supplied empty, non-UTF-8 or malformed value fails
startup. Values are sealed
with XChaCha20-Poly1305, random nonce, AAD = `app_id || 0x00 || name`. The
platform DB stores a key check value (an encrypted constant); a start with a
different key while encrypted values exist fails with a clear error and
never rewrites anything. The key is never regenerated or overwritten while any
encrypted value exists. A local key protects against leaking `platform.db`
alone, not against theft of the whole mount.

### D21 — Host settings, not free-form host variables

Host-level state is a closed set of typed settings stored in the host
variables table and exposed at `/api/v1/host/settings`: `base_domain`
(Phase 1), `max_active_workers` (Phase 1, default 10), and the Phase 3
settings `storage_floor_bytes`, `log_max_bytes`, `log_max_age_days`. There is no free-form host variable API because nothing consumes it:
host values never reach workers and there is no inheritance.
Notification channels (Phase 6) are a separate typed resource.

## Activation

### D13 — Activation budget, serialisation, idempotence and disconnects

**Per-app serialisation**: one per-app operation lock covers activation,
variable restart, explicit restart, export and deletion. A second operation
gets `409 operation_in_progress` immediately with the current state. There is
no queue.

**Budget**. The handler waits up to 58 s after validating the request body.
The operation uses these target step budgets.

| Step | Bound |
| --- | --- |
| Preflight: release exists, compatible, required variables, superuser provisioned, free space. No state change. | ≤ 1 s |
| Enter maintenance, persist intent | ≤ 0.5 s |
| Drain ordinary requests; ends early at zero in-flight | ≤ 5 s |
| Stop: close SSE streams, SIGTERM, 3 s grace, SIGKILL, reap | ≤ 4 s |
| Start target, wait for `/api/health` | ≤ 20 s |
| If failed: stop/reap the failed worker | ≤ 4 s |
| If failed and a previous release exists: start previous | ≤ 20 s |
| Persist outcome, leave maintenance, respond | ≤ 2 s |
| **Planned total** | **56.5 s** |

The drain ends as soon as no ordinary requests are in flight. SSE streams
still count for idle shutdown and close when activation stops the worker.

**Disconnects**: activation runs as a detached task that holds the per-app
lock; dropping the client connection does not cancel it. The persisted
intent record (`apps.activation_intent`: attempt ID, target, previous,
started) exists from maintenance entry until the outcome is persisted.
`GET /apps/{id}/active` returns `in_progress`, the intent and `last` (the
last finished attempt with its `attempt_id`, target, outcome, errors and
timestamps). A client that lost the response polls `GET /active` until
`in_progress` is false and reads `last`. Repeating the same `PUT` while it
runs gets `409 operation_in_progress`; after success it is a no-op.

**Response timeout**. A pending operation at the response deadline yields
`504 activation_timeout` with `details.attempt_id` and
`details.attempted_version`. The detached task retains the per-app lock
until it finishes. Match the ID in `GET /active` against `intent` or `last`.
If preflight expires before maintenance begins, the task makes no activation
changes and may leave no record for that ID.

**Idempotence**: `PUT` with the currently active version on a **healthy** app
(last start succeeded or the app is dormant after a successful activation;
`health: ok`, app not disabled by a failed revert) returns
`200` with `outcome: "unchanged"` and starts nothing. If the active version is
**not healthy** (`health: unknown`, `health: start_failed`, or disabled after a failed revert),
the same `PUT` performs a full activation of that version as an explicit
retry (no revert target: the "previous" is itself).

### D14 — Failure outcomes

See [state-machine.md](state-machine.md). Summary:

| Situation | `active_version` | Mode | Outcome | HTTP |
| --- | --- | --- | --- | --- |
| Target ready | target | unchanged | `activated` | 200 |
| Same healthy version | unchanged | unchanged | `unchanged` | 200 |
| Target failed, previous restarted | previous | unchanged | `reverted` | 422 `activation_failed` |
| Target failed, previous failed | previous | `disabled` | `revert_failed` | 422 `activation_failed` |
| Target failed, no previous | none (app stays `undeployed`) | unchanged | `failed` | 422 `activation_failed` |
| Preflight rejected | unchanged | unchanged | none recorded | 404/409/422 |
| Gateway crashed mid-activation | unchanged (previous) | unchanged | `interrupted` (recorded at next start) | — |

An `activation_failed` body carries `attempted_version`, `active_version`,
`recovery` and the full app `state`. `details.data_may_have_changed` is true
whenever the target started far enough to run migrations, because applied
migrations are never undone.

### D15 — First activation of a disabled or empty app

- **Empty (undeployed) app**: normal activation without a revert target.
- **Disabled app**: the release is started privately for validation (no
  route, no traffic), then stopped. On success the release becomes active and
  the mode stays `disabled`; the operator re-enables via `PLATFORM_MODE`.
  Failure is reported like any other; a disabled app has nothing to disable.
- Validation always starts a worker, even for dormant on-demand apps; the
  validated worker is then stopped for on-demand apps (it will wake on the
  next request) and kept for always-on apps.

## Deletion, export and import

### D16 — Deletion

`DELETE /api/v1/apps/{id}?confirm={id}`. `confirm` must equal the path ID
byte-for-byte, else `422 confirmation_mismatch`. Host keys only. Sequence:

1. Take the per-app lock; mark the row `deleting` (routes answer 404 from now
   on; the state survives a crash).
2. Stop and reap the worker.
3. Atomically rename `apps/<id>` to `apps/.deleted-<id>-<unix-ts>` and
   sync the parent directory so the cleanup survives a crash.
4. Delete keys, variables, release rows and the app row in one transaction.
5. Remove the renamed directory recursively.

A failure after step 1 returns `500 deletion_incomplete` listing what remains.
On start, the platform resumes any `deleting` row and removes leftover
`.deleted-*` directories, logging each. A disabled app is not a deleted app.

### D17 — Export passphrase and format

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
  aborts and the prior mode is restored.

### D18 — Import collisions

`POST /api/v1/imports`, `multipart/form-data` with parts `archive`
(`application/zip`) and `options` (`application/json`: optional `id`,
`hostname`, `passphrase`, `superuser`). Defaults: the exported ID and
hostname template. If the resulting ID exists → `409 app_exists`; if the
hostname is taken → `409 hostname_taken`. Never overwrite or merge.

The imported app arrives **`undeployed`** with its release stored but not
active, and its exported mode preserved. The caller then runs the normal
`PUT /apps/{id}/active`, so imported code is validated by the one activation
path. Safety settings (`PLATFORM_EGRESS`, `PLATFORM_ADMIN_UI`) are reset to
their defaults (off); host-specific settings are re-validated. New keys are
issued separately.

## Conventions

### D22 — Error shape and status codes

```json
{"error": {"code": "version_conflict", "message": "human text",
           "details": {"version": "1.2.0"}, "state": {"…": "AppState"}}}
```

`code` is a stable snake_case string (the catalogue is in the contract);
`message` may change; `details` is code-specific; `state` is present when
the operation may already have changed app state. Status mapping: 400
malformed, 401 auth, 403 scope/CSRF, 404 missing (or other app), 409
conflict/in-progress, 413 too large, 415 media type, 421 wrong host, 422
validation/activation failure, 500 internal, 503 not ready, 504 activation
response timeout, 507 storage.
The `activation_timeout` response points to `GET /active` for the persisted
state and outcome so it can return even while SQLite is committing.
Error bodies never contain secret values, key material or passwords.

### D23 — Timeouts

| Operation | Bound |
| --- | --- |
| Management JSON request body read | 10 s, ≤ 1 MiB |
| Release upload body read | 120 s, ≤ 64 MiB (default) |
| Release validation + extraction | 30 s |
| Activation | 58 s response wait after request validation (D13) |
| Variable restart / explicit restart | 60 s total |
| App creation incl. superuser provisioning | 20 s |
| Export copy phase | 300 s; streaming afterwards is bounded by size |
| Import upload | 600 s; staging validation 300 s |
| Deletion | 30 s, then `deletion_incomplete` |
| Logs query | 5 s |

Proxies in front of the management host need a ≥ 65 s timeout for
activation, and longer for import/export of large apps.

### D24 — Log clearing

App keys can read and clear their own app's logs, as the spec allows ("status
and logs"). Clearing records one lifecycle entry (`logs_cleared`, key ID,
time) that cannot itself be cleared by the same call.

## Phase 2 implementation decisions

These make D7, D11 and D13 concrete where Phase 2 had to choose. None changes
approved behaviour.

### D25 — Worker environment and private temp directory

- App variables reach the launcher on **stdin** as NUL-terminated
  `NAME=VALUE` entries, never in argv. The launcher reads them before the
  sandbox is applied, re-checks every name (`^[A-Z_][A-Z0-9_]{0,127}$`, no
  launcher-controlled name, no `LD_*`, no `PLATFORM_*`), exits 125 on any
  violation, sets them after clearing the environment, then sets its own
  `HOME`, `TMPDIR`, `TZ` and `GOMAXPROCS`, and points stdin at `/dev/null`.
  Only ordinary app variables are sent; secrets are decrypted in the gateway
  just before the start (I5, I8).
- A worker's writable temp directory is `apps/<id>/tmp/worker/`, not
  `apps/<id>/tmp/`. Release staging (`tmp/staging-*`) is therefore outside
  anything the app's own code can write to, so a running worker cannot race
  an extraction. The D6 provisioning FIFO stays in `tmp/`; no worker runs
  while an app is being provisioned.

*Rationale:* stdin keeps values out of argv and out of the dynamic loader's
view of the launcher's environment; the second name check means a gateway
bug cannot override the sandbox environment.

### D26 — Release storage, publication and recovery

- Extraction writes files `0600` under a fresh `tmp/staging-<random>/`
  (directories created by the platform, `O_NOFOLLOW`, `O_EXCL`), counts and
  hashes the decompressed bytes, fsyncs, then seals files `0444` and
  directories `0555`. The root is renamed to `releases/<version>/` (a
  directory can only change parent while writable), then sealed `0555` and
  the parent fsynced, and only then is the row inserted. Publication and
  release deletion are serialised per app with app deletion.
- Startup removes `tmp/staging-*` and any `releases/<version>` directory that
  has no row, logging each. A crash before the row commit therefore leaves
  nothing visible. A database error with an uncertain commit leaves the tree
  for the same sweep to resolve. Deletion removes the row first and the tree
  second, so a crash there is cleaned the same way.
- Archive size violations (archive bytes, entry count, per-file, total and
  compression ratio) answer `413 payload_too_large` with the limits in
  `details`; structural problems answer `422 archive_invalid`. The ratio rule
  applies to entries larger than 1 MiB; smaller entries are bounded by the
  total and per-file caps instead, because a few KiB of repeated bytes
  legitimately compress beyond 200:1.
- Until Phase 3 makes it a host setting, the free-space floor is 256 MiB.
  Upload needs archive + declared size above the floor; activation needs the
  floor itself.
- An upload checks the app instance it saw before reading the body, and
  revalidates any app key before an existing-version response or publication.
  The insert transaction repeats both checks. Release deletion revalidates
  any app key in its transaction (as D5 does for variables).

*Rationale:* rename-then-row with a startup sweep gives one unambiguous
recovery rule and never leaves a row without its tree.

### D27 — Activation details

- **Capacity:** validation always starts a worker. If the app has no running
  worker and every slot under `max_active_workers` is taken, the `PUT` is
  refused in preflight with `503 capacity` and nothing changes. A running
  worker's slot is handed from the stopped worker to the new one, so a busy
  host cannot take it mid-activation.
- **Unchanged:** an `unchanged` answer starts nothing and does not replace
  `last`.
- **Which worker stays:** on success the new worker keeps running for
  `always-on`, and for `on-demand` if a worker was running before; otherwise
  it is stopped after validation. The same applies to a successful revert. A
  `disabled` app is always stopped and never routed.
- **Retrying the active version** with `unknown` or `start_failed` health,
  or after a failed revert, has no revert target. A failure records `failed`
  with `recovery: no_previous`, keeps the selection and sets `health` to
  `start_failed`.
- **Diagnostics:** each `errors[]` entry carries the stage (`start` or
  `readiness`) and short excerpts of PocketBase's stdout and stderr (first
  KiB and last 768 bytes of each), with installer tokens and every secret
  value of the app replaced. `data_may_have_changed` is true whenever the
  target process ran.
- **Variable restart (D11):** uses the same intent record with
  `kind: "restart"`. A finished restart does not replace `last`; only an
  interrupted one appears there as `interrupted`. `422 restart_failed`
  carries the persisted, redacted variables in `details.variables` (the
  `state` field is the `AppState` schema). A client disconnect does not
  cancel the patch or restart.
- **Shutdown:** if the gateway is stopping during an activation, nothing is
  persisted; the intent stays, and the next start records `interrupted`.
