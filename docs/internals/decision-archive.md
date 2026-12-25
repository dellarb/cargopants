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

### D41 — Notifications: sealed host settings, event mapping, bounded delivery

- **Channels and settings.** Three host-level channels — webhook (custom
  headers/body plus an `ntfy` preset), Telegram, SMTP — configured as one
  typed resource at `/api/v1/host/notifications` (D21: separate from host
  settings), host-scope only, with a per-channel test endpoint. The whole
  settings object (event selection and all channel fields) is stored as a
  single sealed row (`notification_settings`, schema v5) under the platform
  encryption key (D12) with AAD `host-notifications-v1`; the row counts in
  `secrets_exist`, so the key is never regenerated over it. Reads mask
  credentials as `null` (`webhook.headers`, `telegram.bot_token`,
  `smtp.password`). PATCH merges into the stored settings in one
  transaction: absent keys keep their value, a `null` channel deletes it,
  an absent/`null` credential keeps the stored one (a read body can be
  patched back unchanged), an empty credential string is rejected, and
  `webhook.headers` is replaced wholesale (`{}` clears). The merged result
  is validated as a unit (URLs, header names/values, Telegram token and
  chat shapes, SMTP addresses/ports) before commit.
- **Delivery connectivity is the gateway's own**, separate from app egress
  (spec §5): a dedicated HTTPS-capable client (no proxy from the
  environment, redirects never followed, 2xx only counts as delivered).
  `http://` webhook/Telegram targets are accepted only for loopback hosts
  (custom headers may carry auth; all other targets must be `https`);
  URL userinfo and fragments are rejected. No destination-IP filtering is
  applied (the caller is already a host admin who can configure any
  destination; this differs from the sandboxed-worker egress broker, D35).
  That deliberately includes the platform's own loopback listener: a webhook
  may address the management port. Accepted as operator-authorised behaviour
  (pen test, 2026-12-12, informational, no privilege crossed — nothing secret
  is served there, redirects are never followed, and no further destination
  filtering is added for it).
  SMTP `tls` is `starttls` (default; fails closed when not advertised),
  `tls` (implicit) or `none` (cleartext, trusted LAN relays without login
  only). `none` stays accepted with a username/password so existing relays
  keep working, but the dashboard and agent docs warn that authenticated
  plain SMTP exposes the credentials and every message; defaults unchanged. Telegram
  `api_base` defaults to `https://api.telegram.org` and may point at a
  local Bot API server or a test mock.
- **Event mapping** (extended by D56). Subscriptions are the five contract kinds; internal
  D34 events map as: `app.resource_limit_exceeded` and
  `app.storage_allowance_exceeded` → `resource_breach`;
  `app.activation_failed` → `activation_failed`, except
  `fields.outcome == "revert_failed"` → `recovery_failed`;
  `app.crashed` and `app.start_failed` → `crash`;
  `host.storage_floor_crossed` → `low_storage` (host event: no app, the
  per-app toggle does not apply); `app.backup_failed` → `backup_failed` (D91). Every other D34 event was logged only
  under D41; D56 subscribes several of them granularly. Delivery attaches at `Platform::log_event` (the one
  call all lifecycle events pass through) plus the host-floor edge in
  `check_host_floor`; events synthesised inside the log writer or the
  egress-broker callback bypass it and are unsubscribed by this mapping.
- **Per-app toggle.** `PLATFORM_NOTIFY` is `on` (default) or `off`, host
  keys only (D11); it is a platform-only change (no worker restart, never
  in the worker environment). `off` suppresses that app's notifications;
  host events still deliver. It exports/imports like other non-credential
  platform settings (D17/D18); the host notification settings and their
  credentials are never exported.
- **Bounds (I16).** Delivery never blocks lifecycle or API work: producers
  `try_send` into a 256-deep in-memory queue (full ⇒ drop and count), a
  single consumer filters by subscription and toggle, then delivers under
  a semaphore of 4 concurrent deliveries. D48 allows bounded retries with
  5 s connect, 10 s per attempt and **no persistent queue** (a restart
  drops queued items). Dedup/cooldown is 600 s per (channel, kind, app),
  recorded at attempt time even on failure. The test endpoint bypasses
  queue, cooldown and toggle (operator-triggered, one attempt, 15 s bound)
  and reports `{delivered, error}` with a sanitized error string.
- **Failure logging, never recursion.** Failures are logged to the gateway
  stderr with a sanitized reason (channel, event, kind and HTTP/reply code
  only — never URLs, bodies or provider error text, and never via
  `format!("{e:#}")` on transport errors, whose messages can embed the
  Telegram bot token in the request path), and, for app events, as a
  lifecycle entry with `fields.event = "notification.delivery_failed"`
  (not a D34 event, so it cannot re-enqueue). Successes are not logged.
- **Payloads are built, not templated by a shell/engine.** The custom
  webhook `body_template` substitutes only `{{event}}`, `{{category}}`,
  `{{app}}`, `{{message}}` and `{{time}}` with JSON-escaped values (authors
  quote placeholders); an empty template sends a structured JSON payload.
  The ntfy preset posts `{topic (last URL path segment), title, message,
  priority}` JSON to the URL origin. Telegram posts `sendMessage` JSON;
  SMTP sends a plain-text message with a generated subject. Message,
  fields and body sizes are truncated/bounded (Telegram text 4096 chars;
  webhook body 16 KiB; SMTP DATA 32 KiB) and CR/LF in header/address
  fields is rejected at validation.
- **Provider limits.** No delivery depends on a provider account beyond
  operator-supplied credentials in the sealed settings. Practical limits:
  Telegram message text is capped at 4096 characters and the Bot API
  rate-limits bots (our 4-way concurrency and 600 s cooldowns keep volume
  far below public limits); ntfy/server payload limits are the receiving
  server's; webhook receivers define their own limits (bodies over 16 KiB
  fail the attempt and are logged); SMTP servers define size/recipient
  limits (10 recipients, 32 KiB DATA here). All CI delivery tests use
  loopback mocks; no real message is sent without operator configuration
  and an explicit test or subscribed event.

### D48 — Notification delivery reliability: bounded retry, honest counters, standards-compliant mail

A reliability fix for D41 delivery that changes no destination and no TLS
setting. The SMTP connection and message encoding are D125's.

- **Retry classification.** Background delivery makes at most three attempts
  per channel (the first, then backoff delays of 1 s and 4 s), under the
  unchanged per-attempt timeout (10 s), the unchanged 4-way semaphore and the
  unchanged 256-deep queue. A permit is held for the whole chain, so a retry
  never adds concurrency and a producer still only `try_send`s, so retries
  can never block app or API work (I16). Retries cover refused or failed
  connections and transient responses including HTTP 429 or 5xx, Telegram
  `error_code` 429 or 5xx, and SMTP 4xx replies (`DeliveryError::retryable`).
  A webhook may already have processed a request before returning an error.
  Receivers should tolerate duplicate effects.
  **Never retried:** permanent rejections (other HTTP codes, SMTP 5xx, TLS
  trust failures, malformed configuration) and **uncertain acceptance** — a
  timeout, or anything but the server's own refusal once the SMTP message is
  being sent, which is classified `Ambiguous` and reported as "delivery
  outcome uncertain". Retrying those could deliver a message twice, so they
  are reported once and counted as failed. There is still no persistent queue
  and no silent fallback: a delivery that is not attempted is a counted drop.
  The operator test endpoint keeps D41's single-attempt semantics and its
  `{delivered, error}` shape.
- **Visible final-failure and drop counts.** `GET /api/v1/host/notifications`
  additionally returns `delivery`, a bounded summary of counters only —
  `queued`, `queue_capacity`, `concurrency`, `max_attempts_per_channel`,
  `delivered`, `dropped`, `failed`, `retried`, `retry_succeeded`. It never contains a
  message, an address, a URL, a header value or a credential, and it is
  ignored on PATCH. The counters are in memory and cumulative for the
  running gateway, so they reset with a restart (there is no persistent
  state); they supplement, and do not replace, the existing
  `notification.delivery_failed` lifecycle entry, which now records
  `fields.attempts`, and the sanitized stderr line, which now records
  `attempts=`. The dashboard's Notifications card shows the counters with an
  explicit distinction between zero-attempt drops and attempted deliveries
  with no confirmed success. A confirmed success counts once in `delivered`,
  including when it also counts in `retry_succeeded`.
- **Standards-compliant message shape.** The SMTP DATA payload is built by
  one function from the existing notification (no template engine, no shell):
  a generated `Subject`, `Date` (RFC 5322, always UTC), `Message-ID`,
  `MIME-Version: 1.0`, `Content-Type: text/plain; charset=utf-8` and a transfer
  encoding that keeps the message ASCII. The `Message-ID` is
  `<timestamp>.<event>.<delivery-id>@<sender-domain>`, where the delivery id
  is random per delivery and therefore identical on every attempt of the same
  delivery, so a receiving server can deduplicate a retried message; its
  domain comes from the configured sender address (never from a destination)
  and falls back to the reserved `.invalid` domain. A non-ASCII Subject is
  encoded as RFC 2047 `UTF-8` base64 encoded-words folded at character
  boundaries, so no multi-byte character is split and every encoded-word stays
  within 75 characters. CR/LF (and NUL) in any header or address field are
  refused before a socket is opened (`Rejected("header injection refused")`),
  the message is at most 32 KiB, and `starttls` fails closed when the server
  does not advertise it.
- **Scope.** No new endpoint, no new setting, no change to `NotificationSettings`
  PATCH semantics, no durable queue, no new network destination, and no
  change to app egress (D35) or to the sandbox. All evidence is produced with
  offline and loopback mocks; no real message is sent.

### D56 — Granular opt-in notifications reuse the D41 selector, transports and bounds

- **Choice**: extend the one global `events` selection with opt-in kinds
  (`worker_started`, `worker_stopped`, `worker_restarted`,
  `scheduled_wake`, `scheduled_wake_late`, `scheduled_wake_missed`,
  `scheduled_wake_failed`, `app_created`, `app_updated`, `app_deployed`,
  `app_deleted`, `key_created`, `key_revoked`). The five D41 kinds keep
  their names, relative order, mapping and meaning, so a stored sealed
  selection round-trips unchanged and every new kind defaults off by
  absence. (D57 later gives each connector its own selection; the
  transport, storage, merge/validation, toggle, bounds and payload rules
  below are unchanged and still hold.) The same sealed storage, merge/validation,
  per-app `PLATFORM_NOTIFY` toggle, bounded queue, cooldown, retries
  (D48) and no-recursion paths apply; no provider, durable queue, log
  forwarding, job instrumentation or lifecycle behaviour is added.
- **Stable type and allowlisted payloads.** Structured webhook payloads
  carry `event` (a D34 name or a D56 action type such as `app.created` /
  `key.revoked`), `type` and `category` (both the subscribed kind; a new
  `{{type}}` template placeholder is additive), `app`, `message`, `time`
  and `fields`. Granular `fields` are filtered to a per-kind allowlist
  at construction: version/generation/reason for worker transitions,
  due/ready/outcome data for scheduled wakes, changed variable or
  setting *names* and hostname actions for `app_updated`, and
  label/scope/identifier/expiry metadata (plus granular permission
  switches when present) for key events. Key tokens and hashes, auth
  headers, variable values (including secrets), DB records and raw logs
  never appear.
- **Worker and scheduled mapping (uses D55, adds no lifecycle logic).**
  `app.worker_started` → `worker_started`, except D55 reasons
  `cron_wake`/`cron_keep_awake` → `scheduled_wake` only: one log entry
  produces at most one notification, so selecting both never duplicates
  a routine scheduled start. A scheduled wake claims only that the
  platform started/kept the worker for scheduled jobs — never that a
  PocketBase job ran or finished (D36). `app.worker_stopped` →
  `worker_stopped` (with its `reason`), `app.restarted` →
  `worker_restarted`, `app.activated` → `app_deployed`, and
  `app.cron_wake_late`/`_missed`/`_failed` → the three independent
  scheduled-problem kinds. Failed starts still map to `crash`.
- **App and key producers fire only on committed success.** `app_created`
  after creation/import publication; `app_updated` after a variables
  patch commits (only names that really change; a same-value set against
  the effective value and deleting an absent name are no-ops — a secret
  set counts, since sealed values are not compared) and after a hostname
  add/remove/primary change that actually changes a row (idempotent
  re-adds and re-primarying the current name notify nothing);
  `app_deployed` only via a successful activation; `key_created` after
  the key row inserts and `key_revoked` only when revocation actually
  transitions the row (an idempotent re-revoke notifies nothing).
  No-op starts/stops already log nothing (D55) and so notify nothing.
- **No faked rotation.** A rotation (D65) is not a create and not a
  revoke: the key, its scope and its expiry are unchanged and no
  credential changes hands beyond the one response, so no `key_created`
  or `key_revoked` is emitted for it. The delegated PocketBase identity
  rotation is not a platform key either. There is no `key_rotated` kind;
  if rotation ever needs to notify, it gets its own kind then.
- **Deletion captures before removal.** `finish_deletion` captures the
  app's mode and `PLATFORM_NOTIFY` decision before any step removes the
  row, and enqueues `app_deleted` (with `keys_removed`/`worker_stopped`
  counts) only after every step succeeds; the consumer applies the
  captured toggle instead of looking up the deleted row. A toggle-off
  app's deletion delivers nothing, exactly as the toggle promises.
- **Cooldown does not collapse unrelated activity.** The existing
  600 s per-(channel, kind, app) cooldown is unchanged, except key
  events add the key id as a discriminator: creating or revoking a
  different key for the same app is not suppressed by an earlier key.
  Every other kind remains distinct by kind, as before.

### D57 — Each connector selects its own events; the old global list stays as a fallback

- **Choice**: every configured connector (webhook, Telegram, SMTP) carries
  its own `events` list and delivers only those kinds. Nothing else about
  D41/D48/D56 changes: the same three connector types and counts, the same
  sealed storage and merge/validation, the same per-app `PLATFORM_NOTIFY`
  opt-out, the same bounded best-effort delivery with timeouts, queue,
  cooldown and D48 retries, and the same allowlisted payload schemas. There
  is no per-destination routing rule, no new provider, no durable queue, no
  additional log system and no group object.
- **Empty is a decision, not inheritance.** A connector's own empty list
  (`events: []`) means it receives nothing. The only fallback is the legacy
  top-level `events`: a connector whose list is `null`/absent inherits that
  list. So a connector can never silently start receiving everything, and
  the two empty-looking states stay distinguishable on the wire.
- **Upgrade is lossless and needs no rewrite.** A stored D41/D56
  configuration has no per-connector lists, so every connector deserialises
  with `events: null` and keeps delivering exactly the stored global
  selection to every configured connector — the old behaviour, verbatim.
  No sealed blob is rewritten, no credential is touched, and clearing a
  connector's list (`null`) restores that fallback deliberately.
- **Existing API clients are handled explicitly.** The top-level `events`
  field remains readable and writable: an existing client that configures
  channels and PATCHes the global list keeps controlling every connector
  that has no list of its own, and changes take effect immediately. Reading
  the settings shows `events: null` per inheriting connector, so the
  fallback is visible rather than implied. Once a client (or the dashboard)
  writes a connector's own list, only that connector is pinned; the global
  list no longer reaches it. A global write never widens or empties a
  pinned connector.
- **Dashboard grouping is presentation only.** The selector shows the exact
  kinds in six labelled groups (Problems; Host & capacity; Worker
  lifecycle; Schedules; Apps & releases; Keys & access), each with an
  all/none toggle and an accessible mixed state for a partial choice. Only
  the resulting flat kind list is persisted; a group, a partial selection
  and a "select all" shortcut are never stored as a rule, and every kind
  appears exactly once.
- **Unchanged semantics that a per-connector filter must not disturb.**
  `app_deleted` still applies the toggle captured before its row vanished,
  the cooldown stays per (channel, kind, app) with the D56 key-id
  discriminator, the operator test endpoint still bypasses selections (one
  synthetic message on the saved channel), and credentials remain write-only
  and masked as `null` on read with no embedded secret in any response.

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
  content addressing, and is disclosed as such in `docs/reference/production.md`.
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
  documented in `docs/reference/production.md` and `docs/reference/credentials.md`.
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

### D73 — Telegram messages are formatted; the other channels keep the plain body

**Choice.** Telegram delivery renders an HTML message (`parse_mode: HTML`) instead
of the shared plain-text body: a bold emoji title with the plain-language kind
label and app, the producer's sentence, one detail line built from the same
allowlisted fields (byte counts humanised, `snake_case` values spaced, timestamps
shown as `YYYY-MM-DD HH:MM UTC`), and the machine event name in a monospace
footer. No JSON reaches the chat. Webhook and SMTP keep the existing plain-text
body unchanged, so custom templates, the ntfy preset and SMTP framing are
unaffected.

- **Escaping is load-bearing.** Every interpolated value (title, message, detail,
  footer) is HTML-escaped before interpolation, so producer text can never become
  Telegram markup. The rendered message never exceeds Telegram's 4096-character
  limit: only the message sentence shrinks.
- **Plain fallback.** If Telegram rejects the formatted message with error 400
  (nothing was delivered), delivery resends once with the plain body and no
  `parse_mode` — the same "not accepted yet, safe to retry" reasoning as D48.
  No other error is resent by this path; D48 retries are unchanged.
- **Test messages** carry their own identity (`Test notification`) instead of
  borrowing the `crash` kind and `app.worker_started` event they previously
  claimed; other channels are unchanged.
- **No contract surface changes.** The API, settings shape, event kinds and
  bounds are untouched; this is presentation of the Telegram payload only.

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
See [production](../reference/production.md) for the host-loss window and recovery.

### D115 — Product rename and the dev-host cutover (extends D4, D74, D75)

The working title changes (the current name and every value below are in
`docs/reference/naming.md`). Only product-derived surfaces change; every name fixed by
the spec stays (`PLATFORM_*`, `platform.db`, `platform.key`, the app and
backup layout, app hostnames, `/api/v1`).

- **Renamed constants** (`docs/reference/naming.md`, `src/naming.rs`): `PRODUCT_NAME`,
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
