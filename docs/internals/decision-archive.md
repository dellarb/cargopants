# Decision archive

Original texts of decisions that were replaced or rewritten. **Nothing here is current.** The rules
that apply today are in [contract decisions](contract-decisions.md), under the same IDs. This
file preserves earlier wording. Append superseded records here and leave historical entries intact.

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

### D45 — A configured management key, applied on every start

- `MANAGEMENT_KEY` (32–256 printable ASCII characters without
  whitespace; an explicitly empty, short, long or whitespace value is a
  startup error) is a standalone host key. Every start, after the encryption
  key is resolved, the platform makes exactly one non-expiring `host` key row
  named `management` (visible in `GET /keys` like any other name) carry that
  value's SHA-256. The value is never stored, logged or returned.
- The row is owned by the variable, not seeded once: a changed value replaces
  only that row's `token_hash` (same row id, same name), clears any revocation
  or expiry state on it, and deletes the sessions minted from the old value
  (D10). Independently issued host keys, app keys, their sessions, app
  permissions, encryption state and stored data are not touched, and the
  configured key grants nothing but the ordinary `host` scope. Setting a
  different management key is not an encryption-key rotation.
- The same value is idempotent: nothing is written. The row is **not revocable
  through the API**: `DELETE /keys/{key_id}` on it is refused with `409
  supplied_key`, because the variable would re-apply it on the next start and
  a revoke would only appear to work until then. `GET /keys` marks the row with
  `supplied: true` (the only row that is) and the dashboard renders that as a
  read-only "Docker supplied" pill instead of a Revoke button, so the key
  cannot be revoked by accident. To stop using it, change or remove the
  variable and restart. Removing the variable releases the row: it stays as an
  ordinary host key (`supplied: false`, revocable, still counting toward D3's
  rule), so an operator is never locked out silently.
- A value that is already the token of another key is a startup error naming
  that key id and display name (never the value); nothing is changed, so a
  token can never silently become two keys, and an API-issued key is never
  repurposed as the configured one.
- Applying the management key ends `503 not_bootstrapped`, because a live host key exists.
- No new endpoint and no new CLI command; `409 supplied_key` is the only new
  error code. There is no rotation machinery, no live key access and no
  recovery endpoint: the operator-held credentials are the recovery path (see
  [credentials.md](../reference/credentials.md)).

*Rationale:* Compose already manages the environment on every start, so a
credential that is re-applied from it is the smallest mechanism that makes
the operator's own env file authoritative without a one-time secret or offline
tool. Touching only the row the variable owns keeps independently issued keys
(and everything else) out of scope, and refusing collisions and unsafe values
keeps a typo from silently widening or breaking access.

### D60 — One credential for an explicit set of apps, each with its own permissions

- **Choice: a third key scope, `apps`, that names apps explicitly.** `POST
  /api/v1/keys` with `{"scope":{"type":"apps","apps":[{"app":"a",
  "permissions":{"deploy":true}},{"app":"b","permissions":{"read_records":true}}]}}`
  issues **one** token for several apps, where each app carries its own
  subset of the app permissions (D42, D85: `upload_releases`, `deploy`,
  `read_records`, `edit_records`, `manage_users`, `administer_app`). Nothing
  new is invented: there is no role engine, no permission outside that set,
  no wildcard, no group and no rule that includes apps created later. An app
  that is not listed has no authority at all, and an entry with an empty
  permissions object is a deliberate "none on this app" (addressed, denied).
- **Identity, not names.** The set stores the app IDs that the contract and
  every route already use. Hostnames, domains and display names are never
  consulted, so a renamed route cannot change what a key reaches.
- **Authority is per addressed app, never a union.** On a route with an app
  ID, the key is checked against **that app's own entry only**: an app outside
  the set answers `404 app_not_found` exactly as a single-app key addressing
  another app does (no inventory disclosure), and an app in the set without
  the route's permission answers `403 forbidden_scope`. Permission bits from
  different entries are never OR-ed or maximised. Routes that need an app
  duty but address no app are refused for this scope.
- **Scopes, not a broader host key.** The new key reaches the same app routes
  a single-app key reaches (releases, activation, ordinary variables, status,
  logs, and the delegated PocketBase record/user/settings routes with the
  matching permission) and nothing more. `GET /api/v1/apps` lists only the
  apps in the set; `/api/v1/info` reports the same set. Host-only routes —
  app creation and deletion, hostnames, export/import,
  backups and restores, host settings and notifications, and key issuance or
  revocation — stay `403 forbidden_scope`. (Restart, start and stop are not host-only:
  an app key with Deploy on the app may use them, D64.) A session cannot be minted from it.
- **Issuance and revocation stay host-only, existing keys unchanged.** Only a
  host key creates, lists or revokes keys (D4), and the existing `DELETE
  /api/v1/keys/{key_id}` is the one revocation path. Host keys, the
  bootstrap/management keys (D3, D45), and single-app keys keep their exact
  stored form and behaviour; their tokens, hashes, expiry and revalidation
  boundaries are untouched. The contract change is additive (`scope.type:
  apps`), so a pre-D60 client sees nothing different.
- **Fail closed on absence, expiry, revocation and deletion.** Deleting an app
  removes its entry from every set in the same transaction (the row references
  the app with `ON DELETE CASCADE`), so a later app that reuses the same ID is
  a new identity and inherits nothing: the credential answers `404` for it.
  A key whose apps are all gone keeps no authority. The existing revalidation
  boundaries (variables patch, release upload/delete, activation, delegated
  calls) now ask for *this app's* entry inside the transaction, so a key
  revoked or narrowed meanwhile cannot finish an operation it started.
- **Upgrade is lossless.** Migration 10 rebuilds the `keys` table only to
  widen its scope `CHECK` (SQLite has no `ALTER` for that) under the
  documented foreign-key-off rebuild procedure, verifies every remaining
  foreign key before re-enabling them, and copies every row unchanged; the
  explicit sets live in their own `key_app_scopes` table. A database from any
  earlier build therefore keeps all host and single-app keys, and needs no
  data fix-up.
- **Dashboard.** The existing keys page gains a third scope option: choose
  each app with a checkbox and choose that app's permissions beside it; the
  list shows the set and its per-app bits, and revocation stays the existing
  control.

### D61 — Discovery reports a single-app key's effective permissions

- **Choice: `GET /api/v1/info` adds `caller.effective_permissions` for a
  single-app key.** It is the switches the key really holds (D42, D69, D85). A key
  issued without `permissions` (the Deploy bundle) reports `deploy: true`,
  `upload_releases: true` and `read_records`, `edit_records`,
  `manage_users` and `administer_app` all `false`; a key issued with an
  explicit object reports that object. Before this, such a key's `scope` omitted
  `permissions`, so the only way to learn whether `/pocketbase/*` would work
  was to try it and read a `403 forbidden_scope`.
- **`scope` is unchanged.** It still echoes the issuance request exactly, and
  `GET /api/v1/keys` and the create response keep their shape (an omitted
  `permissions` stays omitted), so existing clients and the "omitted keeps the
  legacy bundle" rule are untouched. The new field is additive and read-only.
- **No new power, no new leak.** It is derived from the caller's own stored
  bits and is returned only to that caller. Host keys hold every duty and
  app-set keys (D60) already list each app's switches in `scope.apps`, so
  neither carries the field.
- **The Deploy bundle is defined in one place:** `deploy` and `upload_releases` on,
  everything else off (D85). The agent guide and the `AppKeyPermissions` schema say so.

### D85 — Upload Releases is its own app permission (amends D60, D61, D64, D69)

- **Separation.** `upload_releases` (bit 64) uploads an immutable release bundle and nothing
  else. `deploy` alone activates (promotes), replaces or deletes a release and keeps its
  lifecycle, variable and log duties. Upload inspects and extracts an archive; nothing in it
  runs until a Deploy holder activates it, so an Upload-only key cannot execute code, hooks or
  migrations, and a staged upload leaves the running app untouched. Re-uploading an existing
  version stays idempotent (D20); it never rewrites a release.
- **Reads.** `GET /apps/{id}`, `/releases` and `/active` open to either `deploy` or
  `upload_releases` (`x-app-permission-also`); no other route does. Variables, logs, backups
  and records need their own switches.
- **Administer** (D69) expands to all six. **Delegated creation** (D64) and a key issued with
  no `permissions` hold the Deploy bundle: `deploy` and `upload_releases`.
- **Staged.** `releases.activated_at` records the first successful activation (written with
  the activation outcome, so a failed attempt that reverted does not stamp it). `Release.staged`
  is `!active && activated_at IS NULL`. Promote is the same `PUT /active` as Activate, with the
  same pre-activation backup, health check and rollback; the label differs only in the
  dashboard.
- **Migration 19.** Both permission columns are rebuilt to allow bit 64 and every key or scope
  entry that held `deploy` gains `upload_releases`, so no existing key changes behaviour. Every
  existing release counts as activated.
- **Names.** The dashboard and human-readable docs say DB Read, DB Edit and Administer App;
  the API identifiers `read_records`, `edit_records` and `administer_app` are unchanged.
- **In-flight rechecks.** The route check is not the last word: the publication transaction of
  an upload rechecks the key holds Upload Releases, and activation and release deletion recheck
  Deploy under the operation lock, each from the addressed app's own entry with Administer
  expanded (`db::check_key_app_permission`). A key downgraded after the request was accepted
  gets `403 forbidden_scope`; a key that lost the app's scope or was revoked keeps its existing
  answers. No API or permission-model change.

### D69 — Administer this app is the full app grant, with native superuser management

**Choice.** `administer_app`, the fifth per-app switch (D42), now means *everything
on this one app*: Deploy, Read, Edit and Users, the app settings and custom accounts
(D42, D46), and management of the app's native PocketBase superusers. It stays an
explicit, per-app, host-issued switch; nothing implies it, and it grants nothing on
any other app. It does **not** grant host access, key management, app creation or
deletion (D64 duties remain separate), hostnames, import or export.

- **Same name, new meaning, no carry-over.** There is no second field. Because the
  old bit was narrower, the migration (schema 12) clears it from every stored key and
  scope entry and leaves every other switch untouched. A key that held it keeps its
  other grants and loses app-settings and account access until a host edits or
  re-issues it (D67); nothing is upgraded silently. A client that still *sends*
  `administer_app: true` now asks for the full grant, which only a host key can issue.
- **Enforced on the effective set.** Stored bits stay as issued; the server expands
  `administer_app` to the five ordinary switches when it decides, per addressed app,
  never across apps. `GET /api/v1/info` reports it: `caller.effective_permissions`
  for a single-app key (D61, now expanded) and `caller.effective_apps` for an app-set
  key. `scope` and the key list keep the stored switches. The four ordinary switches
  held together never imply Administer.
- **Superusers.** Five operations under `/api/v1/apps/{id}/pocketbase/superusers`
  (list, create, read, update, delete) manage the app's *human* native superusers
  through the managed identity (D42): `{email, password}` on create, `email` and/or
  `password` on update, or `{"revoke_tokens":true}` alone to rotate the native token
  key without changing the password. Responses contain `id`, `email`, `created`,
  `updated` and `managed`, 25 per page. No credential,
  hash or token is ever returned or logged; the password is write-only. Creating
  answers `201`, updating and deleting `204`.
- **The managed identity is protected.** It appears in lists and reads but answers
  `404 not_found` on update and delete, and no human account may be created or
  renamed to its email (`422`). Host recovery is unchanged: `POST
  /api/v1/apps/{id}/superusers` (host key) and the app's native CLI still work, and
  deleting every human superuser is allowed because the managed identity remains.
- **Audit.** Each call writes the D42 delegation event with
  `operation: superusers.read|create|update|delete`, the status and, under
  `superuser`, the target record ID, its email and the *names* of the fields sent.
  Never a value, password, hash or token.
- **Native accounts persist independently of the key.** A superuser created here is
  an ordinary native account of the app: revoking, expiring or editing the key does
  not remove it, and a holder can create one that outlives its key. That is the
  accepted cost of the grant; revoke accounts through the same routes or the host.
- **Out of scope.** One-click dashboard sign-in as a native superuser.
- **Dashboard.** The key wizard shows one row per app (Deploy, Read, Edit, Users,
  Full Admin) with the superuser access spelled out in Full Admin's label. There is no
  separate include checkbox: a row is in the key's set exactly when at least one of its
  five switches is on, so a stored grant set always grants something. Checking Full Admin
  checks the four ordinary boxes; clearing an ordinary box clears Full Admin; checking all
  four by hand never checks Full Admin. Checking Edit checks Read and clearing Read clears
  Edit (interface-only; the API stores exactly what it is sent). An edit that does not
  touch a row keeps its stored grants. Each heading carries a tooltip (its accessible name
  too) stating what that switch reaches, so the grid needs no explanatory paragraph. The
  rename to Full Admin is the wizard's own label; the contract keeps `administer_app`.

*Supersedes D46's statement that no switch implies another, for Administer only.*

### D42 — Delegated PocketBase administration

Optional per-app opt-in on the management hostname. A host configures the
policy with PUT and rotates the managed identity with POST. The policy maps
PocketBase base collection IDs to explicitly approved scalar field names.
The gateway checks exact collection ID, type, system status and field
metadata on the pinned worker. Only visible text, number, bool, date, email,
URL and scalar select fields qualify. Record IDs are read-only. Files,
relations, JSON, views, auth collections and system collections are outside
the record interface. Lists take only a numbered page of 25. Writes return
204 so Edit does not imply Read. The built-in ordinary users collection
has a separate allowlist for email, name, verified and write-only password.
No expand, filter, arbitrary payload modifiers, multipart, collection schema
mutation, backups, batch, realtime or arbitrary native API forwarding.

An explicitly supplied app-key permissions object starts with all switches
off. Omitting it preserves the legacy deploy-only issuance request.
Previously issued app keys retain Deploy only. Discovery remains available
with an empty switch set. Host and app callers use the same constrained
backend interface. Only hosts can configure a policy, rotate the identity,
issue/revoke keys and perform existing host operations. Revocation and
expiry are checked at authentication and before delegated backend calls.

The platform owns one random distinct managed superuser per enrolled app,
created through the image-owned private provisioning path using the stock
PocketBase record API. A collision fails closed. Passwords are sealed in
the platform database. Rotation is resumable and changes only the matching
managed account. Backend auth tokens stay request-local. D80 carries the
managed identity and app policy with Data, without running a provisioning hook.

App settings expose only display name and approved SMTP fields. SMTP
passwords are write-only. Changing the SMTP destination or login parameters
requires a replacement password or explicit empty password in that request.
PocketBase encrypts its settings at rest for enrolled workers. D80 carries
the settings and their key, including SMTP credentials. The delegated
API exposes no email test or send route. Normal app mail follows existing
app egress policy.

Record reads and writes check caller scope and the exact configured collection
ID before acquiring a request lease. An authorized call wakes an idle on-demand
worker through the normal request path, holds the lease through the operation,
and uses the normal idle timeout. Explicit Stop, disabled and undeployed apps
stay asleep; maintenance and overlapping operations return 409. Other worker
start failures return 503 with an actionable reason. The operation lock
serializes calls for one app and excludes activation, restart, mode changes,
deletion and the reconciler. The worker lock is held only to bind the request
to the active generation. Every native step re-checks that generation and the
caller's key, so a stalled native call never queues ordinary app traffic.
Reads are safe to retry. If a write response is uncertain, read the record
before retrying; the gateway never retries writes. A 503 keeps the
`pocketbase_unavailable` code and includes a stable `details.reason` for
explicit Stop, worker startup, managed identity, PocketBase connection,
PocketBase rate limiting (D114) or uncertain write outcome. Host policy and rotation may stop a live worker for
provisioning. Native errors never include PocketBase response bodies. The
trusted-release boundary still applies to code running inside PocketBase.
Vanilla reverse proxy and native dashboard policy are unchanged.

### D70 — Every app has its own managed identity by default

**Choice.** The private managed PocketBase superuser (D42) is default state, not
delegation. Every new app, with or without a supplied human superuser and including
scoped creation (D64), and every import without Data gets its own freshly generated
identity, sealed in the platform database exactly like an enrolled one. Existence is
separate from policy. D69 uses this identity with explicit host or Administer App
authority even without collection enrollment. Other delegated routes still answer
`403` until a host enrolls the app (D42).

- **Atomic.** A new identity is provisioned before publication and its row commits in
  the same transaction as the app row. A failure at any step discards the staged
  directory and stores no credential.
- **Imports.** D80 keeps the managed identity and policy with Data.
- **Existing apps.** No backfill and no restart on upgrade. An app without an
  identity gets one, once, on the first authorized operation that already stops its
  worker for it: host superuser recovery, enrollment, or rotation. An existing
  identity is never replaced. A failed native step keeps the sealed row, so a retry
  reuses the same credentials and re-runs the native `ensure`, which is idempotent
  (it creates the managed superuser only when it is missing and otherwise just
  verifies the stored credential). A pending rotation is the exception: while a
  rotation has stored its candidate password, the lazy ensure leaves the native
  password alone so the rotation itself finishes the swap.

### D46 — Account administration with a schema-defined user model

Orca UAT showed that an app whose users collection requires a custom field
(for example a required `role`) could not get its first administrator through
Manage users, whose D42 allowlist is only email, name, verified and a
write-only password.

**What is added.** Four operations under
`/api/v1/apps/{id}/pocketbase/accounts/{collection}` (list, create, read,
update; no delete) for a non-system PocketBase *auth* collection of the app,
by collection ID. They need the existing **Administer this app**
(`administer_app`) switch, which is off by default, app-bound and issued only
by a host (D4). Manage users keeps its D42 allowlist and does not imply
Administer; Administer implies every other switch (D69).

**Fields.** The gateway reads the collection schema from the pinned worker
and admits `email`, `verified`, `emailVisibility`, a write-only `password`,
and the collection's own visible, non-system scalar fields (text, number,
bool, date, email, URL, single select). Hidden, system, file, relation, JSON,
multi-select and credential-named fields are neither writable nor returned.
The values of custom fields are not interpreted by the platform: stock
PocketBase validates required fields, select values and constraints, and its
refusal is returned as `422` without copying response text. The platform
contains no field names of any particular application.

**Unchanged limits.** The same managed per-app identity, request-local
tokens, 25-per-page lists, 204 writes, no expand/filter/multipart/batch, app
operation lock, key revalidation before each native call, enabled-and-running
requirement and audit event (operations `accounts.read` / `accounts.write`;
never bodies, passwords or tokens) as D42. `_superusers` and every other
system collection are refused (`403 forbidden_scope`), so there is no route to
service or superuser identities. This is not a generic proxy: the paths,
methods and field set are fixed.

*Rationale:* the existing switch for administering the app is the narrowest
existing authority that already implies control of how the app's own accounts
work; widening Manage users would have given every user-manager key
schema-defined writes it was never granted.

### D62 — Discovery names the bundled PocketBase and where to read about it

- **Choice: `GET /api/v1/info` adds `pocketbase_reference`, next to the existing
  `pocketbase_version`.** It carries `upstream` (the canonical
  `https://ganigeorgiev.com/pocketbase/pocketbase`, not the archived GitHub
  mirror), `release` (the exact tag page for the bundled version),
  `changelog`, and `docs` with `docs_scope: "general"`. It is anonymous, like
  the rest of discovery, and holds no operator data.
- **Derived, not maintained.** Every value is built from the one runtime pin
  (`POCKETBASE_VERSION`), so a version bump changes the links with it and
  nothing can go stale. There is no docs mirror and no template system.
- **Honest about what upstream offers.** Upstream publishes one set of
  documentation (`https://pocketbase.io/docs/`) and no per-version docs, so
  the docs link is labelled general: it can describe a newer release than the
  one bundled. The version-specific references are `release` and `changelog`.
  Upstream's site is a single-page app that answers any path with `200`, so
  the tag URL follows upstream's own `releases` and download URL layout and is
  not something a server-side check can prove.

### D84 — Per-app PocketBase runtimes (amends D9, D59, D80)

Upgrading the platform image no longer upgrades every app's PocketBase. The image bundles a
curated catalogue and each app is pinned to one exact version of it. (D137 replaces bundling:
the catalogue's binaries are downloaded when needed.)

- **Catalogue.** `pocketbase.lock` lists every supported stock release (each line validated
  before it is added; today 0.39.11, 0.40.6, 0.41.1, 0.42.3, 0.43.1 and 0.43.3 — D146 explains
  the older lines and their archived download location, D147 the 0.41.1 entry) with the upstream
  SHA-256 per architecture. The image build installs them root-owned and read-only at
  `<libexec>/pocketbase/<version>/pocketbase`, shared by every app on that version: it
  reuses a verified copy already under the build context's `build/<arch>/runtimes/` (which
  `scripts/fetch-pocketbase.sh` can pre-fetch for an offline build) and downloads,
  against the same lock, only a missing or mismatched one. The gateway compiles the same
  lock in and resolves a binary only through `runtime::binary`: an unsupported version, a
  missing file, a symlink or a binary writable by anyone but its root owner is refused
  (fail closed). No runtime is downloaded, uploaded or taken from an
  app-controlled path. A version is removed from the catalogue only when no app can need
  it: a read-only check rejects missing pins before migrations, naming
  the apps, and changes nothing.
- **Pin.** `apps.pocketbase` holds the exact version. A new app gets the caller's
  `pocketbase` (any caller that may create apps, scoped app-creating keys included) or the
  newest supported version. The schema migration pins every existing app to 0.43.1, the one
  version the platform bundled before pins existed; nothing is upgraded implicitly, and an
  image upgrade keeps every pin.
- **Every invocation.** Worker start (wake, restart, activation and its revert, restore),
  superuser provisioning, managed-identity steps (create, ensure, rotate, import) and
  therefore cron discovery (the worker's hook) run the app's pinned binary. Backups and
  restores never run PocketBase outside a worker start.
- **Releases (amends D9).** A release starts only when its manifest names the app's pin
  (same normalisation as D9). Upload also accepts a release for a newer supported version,
  so a runtime upgrade can be prepared; `Release.runnable` says which can start. Older or
  unsupported versions are `422 incompatible_runtime`.
- **Archives (amends D59, D80).** `backup.json` already recorded `pocketbase`; it is now the
  app's pin. An archive opens only when that version is supported and its release names
  it. Import pins the new app to it. A restore of data restores its runtime too (data and
  runtime are one pair, and this is the only way back to an older runtime); a restore
  without data onto a different pin is `409 incompatible_runtime`. History rows record
  the version (`pocketbase`, null for older rows).
- **Runtime upgrade.** `POST /apps/{id}/runtime-upgrade` is host-only (amended by D136). It requires an exact
  newer supported version, a stored release declaring exactly it, and `confirm`. Under the
  app's operation and `maintenance` it drains, stops the worker and takes a verified manual
  checkpoint (runtime, release, data, variables, identity). It then restores that
  checkpoint through the restore pipeline with the new pin and release: the live `pb_data`
  is kept aside and the platform state saved before the newer PocketBase starts (and may
  migrate the copy). Readiness decides. On failure, or after an interruption, the previous
  `pb_data`, pin, release, variables and identity are put back and the app resumes on them
  (`422 runtime_upgrade_failed`). The executable alone is never assumed to undo a
  migration, and a database restore is never described as undoing what the attempt did
  outside the app's data. There is no in-place downgrade (`409 runtime_not_newer`);
  returning to an older runtime is a restore of the checkpoint with its data.
- **Compatibility validation for a catalogue entry.** Before a version is added: native
  administration and managed identities (provisioning, rotation, drift), admin-route
  protection and authentication (D29, the 0.42 `Authorization` middleware), JS hooks and
  migrations, cron discovery and sleeping workers (D36/D40), settings encryption (D80),
  backup, restore and import, the sandbox and outbound broker (D35, D49), and review the
  upstream release notes. Record the result in `docs/reference/pocketbase-versions/<version>.md`
  (date, source, checksums, commands/results, architecture, pass/fail and gaps) using
  `scripts/add-pocketbase.sh <version>`; that record is the canonical status history and is
  updated with every catalogue change. A version with a known upstream regression is not
  shipped. The e2e `runtimes` group runs the security regressions against every catalogue
  version.

### D146 — Older PocketBase lines in the catalogue, and where their archives live (amends D84, D137, D138)

- **Catalogue.** The supported catalogue is broader than one line per minor: today
  `0.39.11`, `0.40.6`, `0.42.3`, `0.43.1` and `0.43.3` (newest still the default for new
  apps; existing pins untouched). Each entry is one exact upstream release, never a range,
  and every entry has its own dated record in `docs/reference/pocketbase-versions/` with the
  source, checksums, validation and gaps. Only the latest safe patch of a line is listed;
  a release with a known upstream security fix pending (0.39.0–0.39.6, 0.39.7–0.39.10,
  0.40.0–0.40.5, 0.42.0–0.42.2, 0.43.0–0.43.2) is excluded; 0.41.1 was added once its official
  binaries and checksums could be obtained and verified (D147).
- **Archive location.** Releases older than the current line stay on GitHub while the
  official host serves only the newest. `pocketbase.lock` may name an `archives` URL per
  version, tried after the mirror and the official location and held to the same pinned
  SHA-256; the gateway and `scripts/fetch-pocketbase.sh` use the same three locations in
  the same order. A version with no archive entry has only the two D138 locations.
- **0.42.0 middleware.** PocketBase 0.42.0 added a global middleware that answers any
  unrecognised `Authorization` header with its own 401. On 0.39 and 0.40 the same header
  is ignored by PocketBase; the platform's D29 admin-route block still answers 403 and a
  platform key still grants nothing. The security regression test accepts either answer
  according to the pinned version.

### D147 — PocketBase 0.41.1 joins the catalogue (amends D84, D146)

- **Catalogue.** `0.41.1` is now a supported entry (newest stays 0.43.3; existing pins
  unchanged): today `0.39.11`, `0.40.6`, `0.41.1`, `0.42.3`, `0.43.1` and `0.43.3`. Its lock entry
  carries the two official linux zip SHA-256 values and no `archives` URL: GitHub has no
  v0.41.x release, so the archive location D146 allows would 404. The official host's `url`
  template serves it, and the mirror-first order (D138) serves it from the public mirror's
  `v0.41.1` release.
- **Provenance.** The official zips were downloaded from `ganigeorgiev.com` through a host
  whose egress allows it, verified against the upstream `checksums.txt` in the release's own
  file directory, and published unchanged to the mirror; both mirror downloads match the
  pinned digests.
- **Findings.** 0.41.1 carries no advisory of its own; it was built with Go 1.27.3 and
  `golang.org/x/net` v0.62.0, so GO-2026-7051/7052 (fixed in x/net v0.64.0 and Go 1.27.5) apply
  as they do to 0.40.6, which also shares GO-2026-6860/6866 that 0.41.1 lacks. Only 0.43.3 is
  clean. The version record lists the details.
- **0.41 before 0.42.0.** PocketBase 0.41 ignores an unrecognised `Authorization` header like
  0.39/0.40 (the 0.42.0 middleware in D146 applies from 0.42), so the security regression test
  treats 0.41.1 as a pre-0.42 runtime.

### D148 — PocketBase runtime security floor and an HTTP/1-only worker transport (amends D84, D137, D138, D146, D147)

- **Catalogue.** The supported catalogue is `0.41.1`, `0.42.3`, `0.43.1` and `0.43.3`
  (`latest()` stays 0.43.3; existing pins of those four are untouched). `0.41.1` is the
  minimum: its official zips were checksum-verified and mirrored (D147), it ran natively on
  ARM64 and in the AMD64 e2e, and its remaining advisories are the CPU-only Go 1.27.3
  `net/http` IDNA finding (GO-2026-7051) shared with 0.42.3 and the x/crypto `openpgp`
  finding (GO-2026-5932, not imported) — it is not broken, so it is kept.
- **Withdrawn for older toolchain/dependency advisories.** `0.39.11` (Go 1.26.6, x/net
  v0.58.0) and `0.40.6` (Go 1.27.3, x/net v0.61.0) were tested and passed on 2026-12-27 but
  are removed from `pocketbase.lock`: their prebuilt binaries carry GO-2026-6603,
  6610–6612, 6617, 6860, 6866, 7051 and 7052 (plus x/crypto 6354/6355/5932) that a prebuilt
  binary cannot be patched for. Their version records keep the dated test evidence and
  state that they are withdrawn. A host with an app still pinned to a withdrawn version
  refuses to start and names the app (D84); the operator moves it through an explicit
  runtime upgrade first. `0.43.2` stays excluded (upstream regression fixed in 0.43.3).
- **Downloads.** No per-version archive location: the `archives` map is removed from
  `pocketbase.lock` with its last two users (D146), and `scripts/fetch-pocketbase.sh`
  and the gateway fall back only from the mirror to the official site (D138), each zip
  checked against the pinned SHA-256. A version not in the lock is refused before any
  download is tried, and a stale copy in `build/<arch>/runtimes` is deleted by the fetch
  script.
- **Remaining advisories (OSV, 2026-12-27, read from each binary's embedded build info via
  `go version -m`).** 0.41.1: Go 1.27.3, x/net v0.62.0, x/crypto v0.58.0 — GO-2026-7051
  (Go `net/http` IDNA CPU on outbound host names), GO-2026-7052 (Go `httputil.ReverseProxy`
  trailers, not used by PocketBase or the gateway's forward hop), GO-2026-5932 (openpgp,
  not imported). 0.42.3: Go 1.27.4, x/net v0.62.0, x/crypto v0.59.0 — GO-2026-7051/7052
  (CPU-only). 0.43.1: Go 1.27.5, x/net v0.63.0, x/crypto v0.60.0 — the Go 1.27.5 stdlib
  fixes both `net/http` findings; the x/net copy is a PocketBase dependency only. 0.43.3:
  Go 1.27.5, x/net v0.65.0, x/crypto v0.62.0 — no Go advisory. `imaging` v1.6.2 (TIFF
  decode, not reachable through the thumbnailer) is shared by all four. The version records
  carry the details and applicability.
- **HTTP/1-only worker transport.** The gateway compiles no HTTP/2 (axum without its
  default `http1`-only superset — explicitly `form,http1,json,matched-path,original-uri,
  query,tokio,tower-log,tracing`, hyper with `server`+`http1`, reqwest 0.12 without its
  `http2` feature) and serves both listeners with hyper's HTTP/1 connection builder
  (`server::serve_http1`): an HTTP/2 preface gets no HTTP/2 answer (`400`) and an h2c
  upgrade is refused as a malformed upgrade. Every forward hop to a worker is HTTP/1.1.
  An HTTPS edge that negotiates h2 with clients (stock Caddy) speaks HTTP/2 itself and
  forwards HTTP/1.1, keeping forwarded client addresses intact. No new architecture,
  listener, permission or setting; legitimate X-Forwarded-* headers are handled as before
  (D28, D43).
- **Tests.** Unit: the catalogue floor, refused withdrawn versions, no archive location,
  the listener's HTTP/1-only behaviour. Contract: the lock's floor is 0.41.1 and has no
  `archives`. e2e: all four supported runtimes (web/SSE/cron surface and the security
  regression set, 0.41.1 taking the pre-0.42 `Authorization` branch), HTTP/1-only through
  the gateway, through stock Caddy HTTPS for h2 clients, and forwarded addresses through
  Caddy with an h2 client. `contract/openapi.json` re-rendered.

### D36 — Scheduled jobs: kept awake by default; sleep allowed by a host setting

- **PocketBase owns every job.** The platform never runs, parses or
  re-schedules app code. Whether an `on-demand` app may sleep between runs
  is one host setting, `scheduled_jobs_may_sleep` (D21; boolean, default
  false, `false` = kept awake), not an operator environment variable: it is
  stored in the platform DB, changed by a host key through the host-settings
  endpoint or the dashboard, applies live on the next reconcile without a
  restart, and never reaches workers. It is best effort in both states, with
  the limits below. With it off (the V1 behaviour), an `on-demand` app whose
  active release has known registered jobs is **kept awake** instead of
  sleeping between runs, so PocketBase can run them; its stored
  `PLATFORM_MODE` does not change. An app with no discovered jobs
  (`none`) sleeps normally. `always-on` runs independently and is the
  existing mode for critical jobs; `disabled` is never started for a
  schedule. Disable, the worker cap, eviction eligibility and the D30
  cooldown all apply to kept-awake starts exactly as to request wakes.
- **Discovery from the running worker.** Each start uses a platform-owned,
  worker-readable copy of the release's `pb_hooks` (since D47 the
  `pb_hooks/` of the stock-shaped worker root `apps/<id>/tmp/app/`)
  plus an image-owned hook (`_platform_cron.pb.js` and its module). On the
  first request a new worker serves — the gateway's readiness check, after
  every `onBootstrap` handler — it writes PocketBase's own
  `$app.cron().jobs()` list to `<worker tmp>/.platform-cron/first.json`;
  it re-reports (`report.json`) after any request that changed the
  registrations and every minute while awake. Activation always
  starts a worker, so every release is discovered at activation, also for
  dormant apps; the result is stored in `cron_schedules` and survives
  restarts. The gateway reads these app-writable files bounded (256 KiB),
  without following symlinks. Expressions are evaluated with PocketBase
  the grammar (derived from v0.40.6; the 0.41-0.43.1 release notes list no `tools/cron` change) and semantics (`tools/cron`: macros, 5 fields, all
  fields must match), in UTC (PocketBase's default; the worker's `TZ` is
  UTC).
- `__hooks` in the worker points at the copy. A release that already has a
  file with the hook's name gets no discovery (`unknown`, with the reason).
- **Excluded:** PocketBase's internal jobs (`__pb…`: logs cleanup, DB
  optimise, MFA/OTP cleanup, auto backups) and the platform reporter never
  wake an app; they run whenever it is awake.
- **Wake window (setting on only).** For the next due minute *D* of any app job, the reconciler
  targets *D − 30 s* for startup (through the ordinary wake path: capacity,
  eviction, cooldown, maintenance all apply) and treats the app as
  *scheduled* until *D + 20 s*. PocketBase's ticker fires at second 0 of
  each minute and a run's marker is written as it starts. A start made from
  the window records its due minute on the app runtime before the worker is
  spawned, so the worker it starts is known to be a *schedule start*; that
  record is cleared when the worker stops or exits and never survives a
  request wake, a transient start, a restart or an activation.
- **Completion.** The hook wraps each app job (same id and expression) so a
  run leaves a `run-*` marker for as long as it executes; while any marker
  exists the app is *scheduled*. A scheduled app is never idle-stopped or
  evicted (D30).
  A *schedule start* closes when the job is done rather than on the idle
  timeout: with no request in flight, no marker, and its due minute's window
  over (*D + 20 s*), the reconciler stops it at once (stop reason
  `scheduled`), so a nightly job does not hold a worker for a full
  `PLATFORM_IDLE_TIMEOUT`. A request that reaches the worker while it is up
  makes it an ordinary worker (the schedule record is dropped) and the idle
  timeout applies from that request in the usual way. Eviction never closes
  a schedule start — it hands the slot to another app, and a worker past its
  window may still be wanted; only the reconciler closes it, and only with
  no request in flight.
- **Fallback to always-on (both gate states).** While the worker has an app job that its
  first report did not have (registered or changed from a request, another job or a
  timer), or one whose expression cannot be evaluated, the app's status is
  `always-on-fallback`: it is kept running and started like always-on, without
  changing `PLATFORM_MODE`. Amended by D140: it ends when that job is removed.
- **Status:** `resources.scheduled_jobs` (`unknown` | `none` | `scheduled` |
  `always-on-fallback`, reason, jobs, running) and `resources.next_wake_at`.
  The stored mode is never rewritten by discovery. With the setting off, a
  `scheduled` on-demand app carries a reason saying it is kept awake and
  `next_wake_at` is null (no wake is planned); `state.runtime` shows the
  actual worker. With it on, `next_wake_at` is the planned wake.
- **Unknown is not pinned.** `unknown` discovery (no report yet, or a
  release whose own file blocks the reporting hook) never keeps an app
  awake under either setting, so ordinary apps are not held awake
  indefinitely on an absent report. Schedules that cannot be reliably
  detected — unknown discovery, a hook-name collision, or an unobservable
  timezone/interval change — belong in explicit per-app `always-on`.
  Changed schedules are still detected while the app is awake (a job
  registered or changed after startup holds the app as above).
- **Missed runs.** A worker started inside the due minute first ticks at the
  next minute. A late start, a failed start or an operator action that leaves
  the worker down at the due boundary can miss a run. Failed starts in the
  window (setting on) or for a kept-awake app (setting off) log
  `app.cron_wake_failed` with the existing once-per-window suppression. A
  start that succeeds after the boundary can miss the job without that
  warning. There is no catch-up and no automatic replay; the report-only
  D40 monitor records and reports such a due minute as late/missed without
  changing any behaviour.
- **Bounds:** `$app.cron().setTimezone()` / `setInterval()` are not
  observable; such apps must be `always-on`. Jobs are discovered only by
  starting the release: apps deployed before this phase show `unknown`
  until their next start. A superuser "run now" of a job also leaves a
  marker (the app stays awake while it runs).

### D40 — Scheduled-wake monitor (report-only)

- **What it is.** A second gateway loop (`cron_monitor_loop`, beside
  `reconcile_loop`) that observes, for each on-demand app whose active
  release's discovery is `scheduled`, whether the live worker was
  startup-ready by each due minute, and records/reports the result. It is
  observation only: it never starts, stops, retries, pins or evicts a
  worker, and never rewrites `PLATFORM_MODE`, the discovery status or any
  setting.
- **Ready signal.** The launch path stamps `CronRuntime.ready` at the one
  existing readiness completion point (PocketBase's `/api/health` answer,
  plus the broker's positive signal when egress is on, D39), with the
  generation, version and UTC time. The stamp is cleared whenever that
  worker exits (crash, limit termination) or is stopped, so only the live
  generation can satisfy a due minute. The monitor reads the stamp; it
  adds no health polling and does not infer readiness from logs or ports.
- **Lead time.** `lead_seconds = due − ready_at`, signed, from the stamp's
  own time — not from the tick that noticed it.
- **Outcomes** (per due minute, one record, latest only): `pending` until
  the due minute or the hold is reached; `ready_before_due` when a live
  stamp existed at or before the due minute; `late` when the first live
  readiness came after the due minute; `missed` when no live readiness
  existed by due + `WAKE_HOLD` (20 s, the same constant as D36). A worker
  that died before the due minute has no stamp and therefore reports
  `missed` (`app.cron_wake_failed` still covers the failed start itself).
- **Execution stays separate and never claims completion.** `execution` is
  `unobserved` | `observed_running` | `observed_marker_cleared`, derived
  from the hook's existing run markers. `observed_marker_cleared` means the
  wrapping hook returned or threw, never that the job succeeded; a ready
  worker with no marker is `unobserved`, not "ran" and not "missed".
- **Where it is exposed.** `resources.scheduled_jobs.last_wake` (`due_at`,
  `ready_at`, `lead_seconds`, `outcome`, `execution`), null unless the
  active release's status is `scheduled`; plus `app.cron_wake_late` /
  `app.cron_wake_missed` (warn, once per due minute, with due, ready, lead,
  outcome and execution in `fields`). In memory only: a gateway restart
  starts a fresh record and never back-fills past dues.
- **No policy change.** The default (host setting `scheduled_jobs_may_sleep`
  off: a known schedule keeps the app awake), request wakes, explicit per-app
  `always-on`, the worker cap, eviction eligibility, the D30 cooldown and
  the D37 limits are unchanged — the monitor only makes a late or missed
  due visible, including on the kept-awake path where the app is up but
  was not ready in time. There is no catch-up and no replay; PocketBase
  still owns execution, and an app that repeatedly misses its due minute
  belongs in explicit `always-on`.

### D14 — Failure outcomes

See [state-machine.md](state-machine.md). Summary:

| Situation | `active_version` | Mode | Outcome | HTTP |
| --- | --- | --- | --- | --- |
| Target ready | target | unchanged | `activated` | 200 |
| Same healthy version | unchanged | unchanged | `unchanged` | 200 |
| Target failed, previous restarted | previous | unchanged | `reverted` | 422 `activation_failed` |
| Target failed, previous failed | previous | unchanged (D129) | `revert_failed` | 422 `activation_failed` |
| Target failed, no previous | none (app stays `undeployed`) | unchanged | `failed` | 422 `activation_failed` |
| Preflight rejected | unchanged | unchanged | none recorded | 404/409/422 |
| Gateway crashed mid-activation | unchanged (previous) | unchanged | `interrupted` (recorded at next start) | — |

An `activation_failed` body carries `attempted_version`, `active_version`,
`recovery` and the full app `state`. `errors[].message` never contains a
filesystem path of the platform's own layout (D68): the directories of absolute
paths are dropped and the last segment kept, so a failing hook is still named. `details.data_may_have_changed` is true
whenever the target started far enough to run migrations, because applied
migrations are never undone.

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

### D74 — PocketBase's own log is readable, host-only and read-only

The platform log (D31) is the worker's stdout/stderr plus lifecycle entries. It is
*not* PocketBase's own log, which PocketBase writes to the `_logs` table of the
app's `pb_data/auxiliary.db` (`id`, `level` INTEGER, `message`, `data` JSON,
`created`). Request logs, hook and cron errors, and `$app.logger()` output that
never reaches stdout live only there, so until now they were invisible to the
operator and to an agent.

- **Read-only, from the file.** PocketBase owns the table, its `logs.maxDays`
  (default 5) and `logs.minLevel` settings and its cleanup job; the platform
  never inserts, updates, deletes, checkpoints, vacuums or prunes it, and adds no
  setting for it. The query opens `auxiliary.db` with `mode=ro`, so it cannot
  write, cannot recover or checkpoint a crashed worker's WAL, and cannot hold a
  write lock that would delay a worker. Verified on the pinned 0.43.1: read-only
  reads during live traffic (13 170 reads, no error, no stale view) and over a
  crashed worker's hot WAL (the rows the WAL held were returned). **D82** adds one
  refinement: the query runs under the app's own identity rather than the gateway's,
  because opening a WAL database creates its `-wal`/`-shm` side files, owned by
  whoever opened it. Everything else here is unchanged.
- **No lifecycle side effects.** A read never starts, wakes, stops or restarts a
  worker. A dormant, disabled, stopped or crashed app's retained log is readable;
  the platform's Clear (`DELETE /logs`) never touches `_logs`, and this endpoint
  has no clear operation.
- **Host only.** `x-scopes: [host]`: the payload carries request metadata (URLs,
  remote IPs, user agents) and error details, which is broader than the platform
  log. App keys and app-set keys are refused (`403 forbidden_scope`); the
  dashboard is host-session-only anyway.
- **Redacted on the way out.** Message and every string in `data` are scrubbed
  with the same case-insensitive literal matching as D31's ingest (app secret
  values) plus the installer/key-token redaction, and each is cut at 8 KiB
  (`… [truncated]`). This is read-time redaction only: it matches a whole
  secret value, not a partial, re-encoded or split one, exactly as D31 documents.
- **Shape.** `GET /api/v1/apps/{id}/pocketbase-logs` newest first with `since`
  (inclusive), `until` (exclusive), `level` (at least that severity), `limit`
  (1–1000, default 200) and an opaque `cursor`. PocketBase's integer level maps
  to the existing `debug|info|warn|error`; an unexpected value is reported as
  unknown (`level: null`) rather than guessed. `data` is always a JSON object
  (a non-object payload is wrapped as `{"value": …}`). The response also carries
  a read-only `retention` hint (`max_days` from PocketBase's settings, the
  oldest retained timestamp) so the UI can state PocketBase's own bound instead
  of implying the platform's 20 MB / 14-day settings apply.
- **Not counted or bounded by the platform.** These bytes stay inside
  `pb_data` and count as PocketBase's data (D32 `storage_bytes.data`), not as
  `storage_bytes.logs`; nothing here changes retention, storage accounting or
  the free-space floor, and no platform log entry is written for a read.
- **Failure.** A locked, unreadable, corrupt or too slow database gives `503 app_unavailable`
  (narrow with `since`/`until`); a missing `auxiliary.db` or `_logs` table (an app
  that never started) is an empty page, not an error.
- **The file is untrusted input** (amended after the pre-release security review). The
  worker owns `pb_data`, so everything read from it is bounded or refused before it is
  parsed:
  - *Paths.* `pb_data`, `auxiliary.db` and `data.db` must be real entries: a symlink,
    a non-regular file or a hard-linked database (`nlink > 1`) is refused (`503`), as is
    a symlinked `-wal`/`-shm` side file, and SQLite is opened with `NOFOLLOW`. This
    keeps a worker from pointing the gateway's read at another app's database or at
    `platform.db`. A directory swapped between the check and the open is a residual race
    (the same one every pb_data walk has; D49), which `NOFOLLOW` closes for the database
    file itself.
  - *Hostile content.* The connection is `query_only`, `DEFENSIVE`, with
    `trusted_schema` off; a row or value over 16 MiB is refused by SQLite (the page
    fails closed, narrow the window). A `_logs` that is not an ordinary table (a view)
    is treated as no log.
  - *Bounded reads.* Each text field is read as a bounded raw prefix plus its byte
    length before decoding: `message` at most 32 KiB raw (shown cut at 8 KiB), `data`
    is parsed only when at most 64 KiB (otherwise `{"omitted": "..."}`), `id`/`created`
    at most 64 bytes. Invalid UTF-8 is replaced, malformed or non-object JSON becomes
    `{}`/`{"value": ...}`, an unparsable or non-ASCII `created` reports the epoch and a
    non-integer `level` reports `null`.
  - *Bounded response.* A page stops growing at about 1 MiB of rendered message and
    data (at least one row is always returned) and returns a cursor for the rest.
  - *Bounded work.* At most 4 reads run at once across all apps (`503` beyond that, no
    queue), and a query is interrupted after 5 s (retention hints 1 s each).
- **Redaction limits.** Redaction is applied on read to **every string value and every
  object key** of `data` and to `message`, by case-insensitive whole-value matching of
  the app's *current* secret values plus installer/key tokens. It cannot redact:
  a secret that was rotated, changed or deleted after the line was written (the log
  holds the old value, and the platform keeps no history of secret values and does not
  store any); a secret the app transformed before logging (hashed, base64, URL- or
  JSON-escaped beyond what decoding the stored JSON undoes, split or truncated, partly
  quoted); a numeric or boolean JSON value that happens to equal a secret; and two
  keys that collide after redaction keep only the first. A message cut by the raw
  bound loses its tail before matching, so no secret fragment is shown at the cut.
  Treat the endpoint as host-only for that reason; do not log secrets in a release.

### D50 — One test runner, layered output, read-from-disk

- **Choice**: `scripts/test.sh` is the required entry point for the whole
  suite. It runs the existing wrappers (`cargo.sh`, `check.sh`, `e2e.sh`)
  once, writes every detail to a per-run folder under `.scratch/test-logs/`, and
  prints only a short summary. Reading the run folder replaces re-running:
  `failures.txt` first, `--full <test-id>` for one test's log, `--last` for the
  newest summary. No second reporter exists.
- *Rationale*: the engines (libtest, unittest) are kept, not replaced, so the
  coverage and the wrappers CI calls are unchanged. Because libtest prints a
  test's line only when it finishes, per-test bracketing inside the engines is
  unavailable; the parser brackets at binary granularity for Rust and at test
  granularity for Python, synthesises the records, and compares the engine's
  own totals with its count, printing `COUNT MISMATCH` and marking all counts
  unreliable when they disagree. A bracket with no result (a dead binary, a
  suite with no end marker) is an `ERROR`, never a silent pass, and carries the
  engine's last frame only when that frame's file matches the bracket, so a
  later parse error cannot be blamed on the previous test. A whole-file load
  failure stays a standalone crash record.
- *Cost*: a defect in the parser is a false pass, so the parser is checked
  offline against fixtures (a clean run, a mid-run failure, runner death, count
  drift, a killed suite) by `tests/runner/harness.sh`, which swaps only the
  execution step for a fixture copy. The runner is not part of the suite it
  runs: the harness is a separate gate, run when the parser changes.

### D122 — One first key, one Compose file (amends D3, D45)

- **First key.** `MANAGEMENT_KEY` is the only way to supply a host key from the environment.
  `BOOTSTRAP_KEY` is gone: two variables for one job meant a save-and-delete step that the
  other did not need. Its value is never read.
- **Existing installs.** A key registered with it stays an ordinary host key, and the platform
  starts with a warning while the old variable is still set. Setting `MANAGEMENT_KEY` to the
  same value takes that key over: the same row, id and sessions, now named `management` and
  marked `supplied`. The same applies to a `management` key released by unsetting the variable.
  Only a live host key that no variable owns is taken over; a revoked one is refused as before,
  so a revocation cannot be undone by accident.
- **New installs.** `BOOTSTRAP_KEY` with no key registered and no `MANAGEMENT_KEY` refuses to
  start and names the new variable, instead of coming up with no way to sign in.
- **Compose.** `compose.yaml` is the only Compose file, with the limits, restart policy and
  health check the production file had. It runs unedited from a checkout or beside an env file
  that sets `PLATFORM_IMAGE`: Compose reads its `build:` section only when it has to build.
- **Proxy.** `examples/Caddyfile` (a name per app) and `examples/Caddyfile.wildcard` (one wildcard
  for all) are the supported Caddy configurations, and are what the end-to-end tests run.
