# V1 functional specification

**Companion:** the gated implementation plan is operator-held outside this repository.
**Product name:** Cargo Pants. This spec uses neutral terms
(*platform*, *platform DB*, *release manifest*, *reserved variable prefix*);
see [`naming.md`](naming.md). Fixed neutral defaults: platform DB
`platform.db`, release manifest `manifest.json`, reserved variable prefix
`PLATFORM_`. Each is a single constant in code.

Open edges are resolved in
[`contract-decisions.md`](contract-decisions.md) (`D…` IDs below); the API is
[`../contract/openapi.yaml`](../contract/openapi.yaml).

**Goal:** deliver the complete self-hosted, agent-first PocketBase hosting
platform. Not an abbreviated public MVP.

## 0. Baseline and limitations

V1 delivery and release gates target native Linux AMD64. Native ARM64
support is an optional extension: packaging is code-ready, but ARM64 support
is not claimed until the native suites pass on a real ARM64 host.

The gateway and launcher designs were proven in read-only spikes before
this production repo: PB1 (stock PocketBase compatibility and a Linux
Landlock/seccomp launcher, with the bundled PocketBase) and PB2 (the Rust
gateway, with hostname routing, on-demand workers, idle shutdown,
SSE-aware leases, restart, worker cap and gateway-death cleanup). PB2 is
a spike, not a production control plane. Requests made at the exact
instant of a worker crash can fail; recovery after reap was verified.
The production repo is a clean start: port proven designs deliberately
and re-verify them. Do not copy the spikes wholesale. M1 (Wasmtime) is
frozen historical evidence only, never a second backend.

Known gaps:

- Landlock ABI 6 (minimum for the optional layer) is verified natively on AMD64 kernel 6.12; ABI 7 has not been tested.
- Some process metadata remains visible without Landlock (D49). The
  other layers were inspected on such a host: see the [threat
  model](threat-model.md#deep-inspection-without-landlock).
- The container's `/dev/shm` is shared between app identities without
  Landlock (D52); the platform does not change its mode, and no `/dev/shm`
  mount blocks startup. The shipped Compose files mount their own
  root-owned `0700` tmpfs there, which closes it for workers on hosts
  without Landlock (D68). See
  [production](operations.md#devshm-isolation).
- There is no hard per-app RAM or disk quota.

## 1. Architecture and persistence

- One long-running Docker container and one persistent bind mount, `./data`.
  D49 requires per-app Linux identities, file permissions, seccomp,
  no-new-privileges and a socket broker. The root entry prepares storage,
  drops FOWNER and SETPCAP and serves as 10001 with CHOWN, DAC_OVERRIDE,
  KILL, SETGID and SETUID. Workers have no usable capabilities. Landlock
  ABI ≥ 6 adds a second layer in auto when available, is required in
  strict and disabled in standard. Required setup failures refuse startup.
  No Docker socket, required sidecar, external database, nested runtime
  or build service.
- A curated catalogue of pinned, unmodified, checksum-verified PocketBase
  executables bundled read-only in the image, each shared by every app on that
  version; every app is pinned to one exact version (D84). One worker process
  per active app. Keep the Rust gateway and tested launcher design unless a
  measured issue justifies an explicitly approved change.
- An external reverse proxy terminates TLS. The platform does no certificate
  or DNS automation.
- Security controls fail closed. Never silently fall back to an unrestricted
  worker.
- Scope is private hosting by a single operator who chooses every app. The
  sandbox still treats each app as untrusted, because its code may be buggy or
  taken over; the [trust model](threat-model.md#trust-model) states exactly what
  is assumed and promised. PocketBase applies each app's native authentication
  and collection rules.
- **Platform DB** (one central SQLite file) holds apps, releases, host
  variables, app variables, API keys and minimal extras such as sessions.
  Native PocketBase data stays entirely separate. Use durable transactions and
  explicit schema migrations. No generic ORM or reconciliation engine.
- Approved data layout:

```text
./data/
  platform.db
  <host encryption key, if generated locally>
  apps/
    <app-id>/
      pb_data/              # native data.db, auxiliary.db, storage, …
      releases/
        <version>/
          manifest.json
          pb_hooks/
          pb_migrations/
          pb_public/
      logs/
      tmp/
```

- The active release is selected in the platform DB, not by copying data or
  swapping a symlink. The launcher takes the release directory separately from
  the app data directory. Switching versions never overwrites `pb_data`.
- Out of scope: app code editor, source builds, custom PocketBase SDK, custom
  schema engine, arbitrary or downloaded PocketBase versions, mutable dev release, metrics
  history DB, cloning, and a required CLI/MCP.

## 2. Management API and authentication

- REST under `/api/v1/`, driven by a declarative release manifest. The same API
  serves agents and the dashboard.
- Once V1 is frozen, the contract stays backward compatible; breaking changes
  need a new major version.
- Operations are synchronous and bounded. No background deployment queue,
  operation IDs to poll or reconciliation loop.
- Errors use one stable machine-readable shape: code, message, actionable
  details, and the current state for operations that may already have changed
  state. An activation response timeout identifies the attempt and points to
  `GET /active` for persisted state.
- **Management hostname** is dedicated, in both shared-port and separate-port
  mode. Env vars set the main port, the optional management port (shared by
  default) and the management hostname.
  - App hostnames never expose management endpoints.
  - A separate port is not authentication.
  - Trusted-proxy and host validation are explicit.
  - The platform serves no HTTPS in V1.
- **Bootstrap:** on a fresh install, a host key is supplied through an env
  var. There is no setup wizard and no username/password.
  - The key's hash is registered once.
  - On later starts the variable is ignored, and there is no silent
    re-bootstrap after revocation.
  - A simple documented rule prevents unrecoverable admin lockout, without
    a second authentication system.
- **Keys:** multiple named, randomly generated keys, each with optional
  expiry (including never) and revocation. Only hashes are stored, and a key is
  shown only when it is created.
  - **Host keys** provision and manage everything.
  - **App keys** are scoped to one app, or to one **explicit set of apps**
    with a separately chosen subset of the app permissions per app (D60). They
    can manage releases, activation, app variables/secrets, status and logs on
    the apps they name, and nothing else; an app outside the set is as
    unreachable as a missing one, and no two apps' permissions combine. With
    Deploy on an app they may also start, stop or restart that app (D64). They
    can never change platform-admin settings, hostnames, backup policy or
    PocketBase delegation; import needs the create duty, and an app's own
    backups need Administer on it (D83). An app-set key issued with the optional
    app-management duties may create apps (capped, Deploy-bundle grant) or
    delete apps already in its set (D64); a single-app key never can.
  - Only host keys issue and revoke keys (D4).
  - Lockout rule and bootstrap details: D3.
- **Dashboard sessions:** a host key is exchanged for a temporary, secure
  browser session.
  - Sessions expire and can be revoked.
  - Cookie-authenticated state changes are protected against CSRF.
  - No credentials go in persistent browser storage, and no secrets go in
    URLs or logs.
  - Document how TLS termination interacts with secure cookies.
- **Discovery** on the management hostname: `GET /api/v1/info`,
  `GET /openapi.json`, `GET /SKILL.md`. Anonymous visibility is a contract
  detail (D19, `GET /api/v1/info`); never expose operator config, secrets or app inventory
  anonymously.
- Core paths (the full set is finalised in the contract and
  [`permissions.md`](permissions.md)):

```http
POST   /api/v1/apps
GET    /api/v1/apps
GET    /api/v1/apps/{id}
DELETE /api/v1/apps/{id}                    # host key, exact ID confirmation
POST   /api/v1/apps/{id}/releases            # upload immutable ZIP or tar (D87)
GET    /api/v1/apps/{id}/releases
GET    /api/v1/apps/{id}/active
PUT    /api/v1/apps/{id}/active              # {"version":"1.2.0"}
DELETE /api/v1/apps/{id}/releases/{version}  # inactive only
PATCH  /api/v1/apps/{id}/variables           # atomic bulk update
POST   /api/v1/apps/{id}/restart             # host key, or app key with Deploy (D64)
GET    /api/v1/apps/{id}/logs
```

- Add only the minimum endpoints for:
  - host and app variables
  - keys
  - log clearing
  - resource status
  - notifications (settings and test)
  - import and backups (create, download, restore, delete)
  - sessions

  No action aliases and no equivalent alternative deployment flows.

## 3. Provisioning and variables

- **Empty app:** a host-level caller can create an app independently of any
  release.
  - An undeployed hostname returns 503.
  - No worker runs just because an app exists.
  - Host callers may issue app keys.
- **Initial superuser:** a caller may supply a native PocketBase superuser
  email and password through the API. If omitted, the platform provisions a
  private managed superuser with encrypted credentials before creation commits.
  - The platform encrypts the latest named credential (D105); one-click
    admin signs in as the managed superuser (D119). The password never appears in argv, logs,
    responses or process metadata.
  - Native superusers can be managed later through the API: by host
    callers, and by an app key holding Administer this app (D69), including
    a separate human login a host creates on its own authority (D71).
    The Users tab lists regular users below superusers (D104). It allows
    account creation, protects the managed account,
    and supports email changes, password resets, token revocation and confirmed
    deletion. Generated passwords are shown once in the browser.
  - Never falsely claim that the superuser was created.
  - Never expose a setup token or an uninitialised superuser route.
  - The mechanism must work with the stock runtime under the sandbox, with no
    blanket bypass. D6 names the mechanism (stock `superuser upsert` takes
    argv, so it must not be used as-is).
- **Variables** live in separate host and app tables.
  - The app table holds both ordinary config and reserved `PLATFORM_*`
    settings, which only host admins can write. Only ordinary variables reach
    the worker environment, beside platform-set values the launcher adds: the
    app's directories (D44) and its primary public URL
    `PUBLIC_URL_PRIMARY` = `https://<primary hostname>` (D72), read at each
    start, never settable by an app.
  - There is no inheritance engine and no external secrets provider.
  - Platform settings cover hostname, mode, idle/execution timeouts, egress
    (including the optional LAN extension, D66), native dashboard access, the
    notification toggle and resource limits.
    Host-wide limits always win.
- **Hostnames (D51):** the app ID is the routing name; each app routes
  `<app-id>.<app base>` (the management hostname is the base when no app base
  is set) plus optional custom FQDNs, all at once, with one movable primary.
  - Hostnames are normalised and unique, first saved wins, and the management
    hostname is reserved.
  - Only host-level callers change hostnames. Creation, import, custom-name
    updates and app-base changes validate the complete routing set and apply
    all or nothing. No DNS/ACME: records and certificates are the operator's.
- **Secrets:** a secret flag makes a variable write-only through the API
  while keeping it readable inside the runtime.
  - Secrets get authenticated encryption at rest. The key is generated
    automatically and stored separately in `./data`, or supplied by the
    operator through an env var. No rotation framework.
  - Never overwrite or regenerate the key while encrypted values exist.
  - Document that a local key protects against a DB-only leak, not theft of
    the whole mount.
  - Secrets are redacted in logs and errors. App code may disclose its own
    secrets; the platform cannot prevent that.
- **Updates** are atomic and bulk.
  - Invalid changes are rejected before commit.
  - A running app restarts at most once, and only if runtime settings changed.
    Dormant apps stay dormant unless the setting requires a running worker.
  - Platform-only changes do not force a restart.
  - If the restart fails, report the persisted config together with the
    startup failure. Never claim settings were rolled back.

## 4. Releases and activation

- **Archive:** a ZIP, gzipped tar or plain tar (D87) containing
  `manifest.json`, plus native `pb_hooks/`, `pb_migrations/` and `pb_public/`;
  tar entry names may carry a `./` prefix, which is stripped. All formats carry
  the same tree and hash identically (D8).
  - Partial plain tar uploads (D126) can name a base version and hash.
    After replacing selected folders and overlaying individual files, the
    server publishes a complete release under the same validation rules.
  - Rejected: `pb_data`, dependencies, server-side builds, executable
    plugins, path escapes, symlinks/hardlinks, duplicate or ambiguous paths
    and unsafe names.
  - Empty or missing native directories are allowed only if the platform
    normalises them safely; the exact contract is documented.
  - Sizes and extraction bounds are checked before writing. Files are staged,
    then published atomically.
- **Identity:** release bytes are immutable, and a documented deterministic
  content hash is covered by tests.
  - Same version + same content succeeds idempotently. Same version +
    different content conflicts.
  - Version tags must be human-readable and safe. No semver ordering.
  - Deletion is manual only, and the active release cannot be deleted.
- **Manifest (minimal):** `version`, PocketBase compatibility,
  `required_variables`, and optional display name, description and icon.
  - No platform defaults or operational settings.
  - Releases run only on the app's pinned PocketBase version (exact match, no
    ranges); upload also accepts a newer supported version to prepare an
    explicit, checkpointed runtime upgrade (D84). Anything else is rejected.
  - Missing required variables block activation, not upload.
  - No runtime downloads.
- **Activation** (`PUT /apps/{id}/active`):
  - Re-activating the already-selected healthy release is an idempotent
    no-op. Conflicting per-app operations are serialised.
  - A new activation runs these steps:
    1. Enter maintenance (503 + `Retry-After`).
    2. Drain ordinary requests for up to 5 s, ending early when none remain.
    3. Stop the worker and disconnect any remaining streams.
    4. Start the selected release against the existing `pb_data`.
    5. Wait for readiness within a bounded deadline.
    6. Persist the result and return the actual outcome.
  - Every activation validates startup, even for dormant apps.
  - A disabled app may be started privately for validation and then stopped.
    It never receives traffic while disabled.
  - The API has a **58 s response deadline** after request validation.
    If the result is pending it returns `504 activation_timeout`. An
    activation that entered maintenance keeps its lock until it finishes
    safely. Poll `GET /active` for the matching intent or outcome (D13).
- **Recovery:** if activation fails, try the previous code once against the
  same data. If that also fails, disable the app and report both failures.
  - With no prior release, report the failure. The exact resulting state
    (undeployed / failed / disabled) is part of the state machine
    ([`state-machine.md`](state-machine.md), D14).
  - No migration rollback, automatic database rollback or recovery engine.
    (Host-scheduled backups and the manual same-app restore are the D59
    extension below; an activation failure still never rolls data back.)
    Applied migrations are never undone, and code rollback is never reported
    as data rollback.
  - Recoverable failures still return non-success, with the attempted
    version, active version, recovery outcome and actual status.
  - Persist enough state (a minimal intent record, not a jobs framework) to
    recover unambiguously after a gateway crash mid-activation. Test retries
    and client disconnects.

## 5. Lifecycle, security and resources

- **Modes (admin-only):** `on-demand`, `always-on`, `disabled`.
  - Explicit restart is a host key, or an app key with Deploy on that app
    (D64); start and stop are likewise transient runtime actions a Deploy
    holder may call (D53). App keys can also trigger implicit restarts
    through deploys and variable changes.
  - Host Start and Stop preserve mode (D53). Stop suspends automatic recovery
    of an always-on app until a successful launch, mode change or platform
    restart. Start and ordinary requests can wake it. Jobs may be missed
    during this pause. Unexpected exits still trigger recovery.
  - Idle shutdown respects in-flight requests and SSE.
  - Under capacity pressure, LRU-evict genuinely idle workers only. Never
    evict busy, SSE, scheduled-job, always-on or transitioning apps.
  - When no worker is eligible, return 503 (there is no request queue).
  - Keep the tested child lifecycle, parent-death cleanup and
    generation-aware recovery. Never replay ambiguous writes.
  - Improve diagnostics; do not hide failures.
- **Native admin `/_/`** is off by default. The admin can enable it per app,
  either globally or restricted to IP/CIDR ranges.
  - The policy covers the superuser auth and management API, not just the UI.
    Verify the actual routes on the bundled version.
  - Trust only the direct peer or explicitly trusted proxies, never arbitrary
    forwarded headers.
  - Ordinary users' native auth must keep working.
  - No platform management routes on app domains.
- **No bundled extension runtime (D103).** The platform does not run or ship
  first-party worker engines: there is no extension catalogue, grant, private
  channel or worker packaging in the image. An app that needs such processing
  runs it in its own PocketBase hooks with its own dependencies. A release
  manifest field `extensions` is refused like any unknown field.
- **Egress (D35, D109):** outbound is on for new apps, from a host default the
  operator can change, and can be set per app by the host. It allows TCP to
  addresses classified as public and DNS to the configured resolvers (TCP/UDP
  port 53, the only UDP allowance). Ordinary
  access to public apps, including siblings via their public hostnames, is
  intentional and their normal authentication and access rules still apply.
  The broker checks destination addresses. Private-network isolation under
  arbitrary host routing is outside the validated scope (D35).
  - In all modes, PocketBase and the broker must both signal readiness
    within the existing start deadline. With outbound on, a later broker exit fails subsequent
    outbound connects closed and serves in-memory `degraded` health. Inbound
    keeps running until the next ordinary stop/start (D39).
  - **LAN egress (D66, optional refinement):** a second per-app, host-only
    opt-in (`PLATFORM_LAN_EGRESS`, default off) extends the same broker to RFC
    1918 and IPv6 unique-local destinations, and only while ordinary egress
    is on. Loopback, link-local, cloud metadata and the platform's own
    endpoints stay refused; there is no destination allowlist, port filter,
    custom DNS or service discovery. Revoking it restarts the worker, so
    established connections drop and later connects use the new policy.
  - Host-level notification connectivity is separate from app egress.
- **Scheduled jobs (D36):** PocketBase runs the jobs; the platform only
  discovers supported schedules from a running worker. Whether an on-demand
  app may sleep between runs is one host setting,
  `scheduled_jobs_may_sleep`, which defaults off (kept awake) and is
  best effort in both states. With it off (V1), an on-demand app with
  known registered jobs is kept awake instead of sleeping between runs, its
  stored `PLATFORM_MODE` is unchanged, and its effective state shows the
  kept-awake reason with no planned wake. An app with no discovered jobs
  sleeps normally. Detected unsupported or changed schedules (registered
  or changed after startup, an unevaluable expression) keep the worker
  awake via `always-on-fallback`, as before. Schedules that cannot be
  reliably detected (unknown discovery, a hook-name collision, an
  unobservable timezone/interval change) are not pinned: set the existing
  per-app `always-on` mode for those, and for critical jobs generally.
  Missed runs have no catch-up and no replay. With it on, such an app may
  sleep and is woken shortly before a due job; the worker that wake starts
  is stopped once that job has finished and its due window has ended, not
  on the idle timeout, while a request reaching it in the meantime keeps
  the ordinary idle timeout. A report-only wake monitor
  (D40) records each due minute's readiness outcome (readiness lead time
  versus the due minute, `late`, `missed`, and separately whether a job run
  was observed) in `resources.scheduled_jobs.last_wake` and logs it, without
  starting, stopping, pinning or replaying anything.
- **Live resources:** RSS, sampled CPU, uptime, last activity, HTTP/SSE
  counts, active release, runtime status, next wake (gated branch only;
  null by default), and storage for data/releases/logs. No history charts.
- **Resource limits:**
  - Host worker cap: none unless the operator configures one (D54;
    `max_active_workers` null = no platform-imposed limit, container/host
    resources still constrain workers). With a cap configured and
    saturated, a scheduled wake can miss its run and is not replayed.
  - Per-app allowance (unlimited allowed).
  - A free-space floor for upload, deploy and import, with storage accounting
    that includes staging and decompression.
  - Runtime memory and storage enforcement in ordinary Docker use **reactive
    sampling and termination** (D37). The sampling intervals are targets.
    The memory allocation backstop covers only data-segment and relevant
    writable private allocations. CPU is observed only.
  - On a breach: log, notify, terminate, then allow a wake after a bounded
    cooldown, with no permanent disable. Always-on cannot defeat the
    cooldown. Avoid log floods and restart storms.
  - The PB1 64 MiB per-file limit was diagnostic only. Revisit realistic
    sizes.
- **Logs:** structured app and lifecycle logs with severity (where known),
  timestamp and source.
  - Bounded per app by size **and** age (default 20 MB / 14 days),
    configurable and clearable.
  - No external log system or live streaming.
  - The native PocketBase log DB is separate. State exactly what is counted
    and retained, and do not touch native internals unnecessarily. It is
    readable through a host-only, read-only endpoint (D74) that never writes,
    prunes or checkpoints it and never starts an app to read it. The read runs
    under the app's own identity, never the supervisor's (D82), so it can never
    leave files in the app's data directory that the app cannot open.

## 6. Portability, notifications and UI

- **App archive** (D80), one format for backup, download, restore and import:
  the active release, the manifest, the app settings and runtime
  compatibility, plus two optional parts chosen per archive: the app's
  variables and a consistent `pb_data` including files.
  - Creating one stops the worker for the copy, respects maintenance and state,
    and restores the prior mode afterwards.
  - Preserve all selected bytes. Backup policy is host state and never travels. Data includes
    native accounts, managed identity, pending rotation, policy and settings
    key. Variables includes ordinary and secret values. Both default on.
    ZIPs are plaintext. Protect them as credentials. Exclude host secrets,
    management keys, host permissions and external storage objects (D80).
  - Import verifies integrity, compatibility, paths and limits, and stages
    before publishing. A collision is rejected unless an explicit new ID or
    custom hostnames are supplied; archived hostnames are never claimed.
  - Imported PocketBase credentials live in native data. Never overwrite them
    via bootstrap.
  - Validate a restore on a separate clean install and on vanilla PocketBase.
    Full clones retain authentication state. Per-app archives (D59, D80) are not a host
    backup. Each holds one app, either locally or in the selected repository.
- **Notifications:** host-level, through three channels (D41):
  - a webhook (custom URL, headers and payload, plus a built-in ntfy
    template)
  - Telegram (bot token and chat ID), formatted for readability (D73)
  - SMTP

  Events are resource breach, failed activation, crash, recovery failure and
  low host storage, plus opt-in granular kinds (D56): worker
  start/stop/restart with the lifecycle reason, routine scheduled wakes
  (independent of late/missed/failed wakes, and never proof a PocketBase
  job ran), app created/updated/deployed/deleted, and platform-key
  created/revoked. Each connector (webhook, Telegram, SMTP) chooses its own
  subset of these kinds and delivers only those; the same flat list is
  never split into routing rules, and a group is only a selection shortcut
  in the dashboard (D57). A connector with no list of its own keeps the
  legacy host-wide selection as a fallback, so existing setups and API
  clients keep working; an explicitly empty selection means the connector
  receives nothing. There is a per-app toggle that defaults to on; granular
  kinds default off.
  - Delivery has bounded timeouts, test buttons, dedup/cooldown and failure
    logging.
  - Reliability (D48) uses bounded retries for failed connections and
    transient responses including HTTP 429 and 5xx. A webhook may already
    have acted before responding, so duplicates are possible. Timeouts
    and ambiguous SMTP acceptance are never retried. Delivered, dropped
    and finally failed counts are visible without payloads or destinations.
    SMTP messages
    carry a `Date`, a per-delivery-stable `Message-ID` and UTF-8 content.
  - No persistent queue or provider framework.
  - Credentials are protected and templating is safe (no shell). There are no
    recursive failure notifications, and delivery concurrency is bounded.
- **Dashboard** runs on the same management API: host login; app list,
  status and resources; create; scoped keys; variables with secrets masked;
  platform settings; release upload/list/activate/delete;
  logs/filter/clear; backups and import; notification settings/test; host
  settings.
  - No code or DB editing, and no duplicated app auth. The native PocketBase
    dashboard is reachable only per policy.
  - Start and Stop are transient (D53) and reversible by the next request or
    by each other, so the dashboard acts on a single click with no
    confirmation dialog; the disabled-button tooltip is the only gate. Every
    irreversible or far-reaching action keeps its confirmation.
  - **Permanent deletion** (host only):
    - The UI has a separate danger zone, requires the exact app ID to be
      copied in, puts the final button in a distinct position and shows an
      explicit irreversible warning. The API requires exact confirmation.
    - The worker is stopped and reaped first. Then data, releases, logs,
      variables, keys and all local backups are removed. Both warnings
      explain that local backups are deleted. Crashes or partial filesystem
      errors are reported visibly.
    - A soft disable is never treated as a delete.

## 7. App backups and same-app restore (D59, D83, D106)

- **Destination.** One host setting selects Local ZIP (default on fresh and
  upgraded hosts) or Remote Restic over HTTP(S). Each backup records its own
  storage. Local ZIPs remain under `<data>/backups/<app id>/<trigger>/<backup id>.zip`
  with private permissions. The gateway sends the staged files directly to
  Restic for encrypted, deduplicated snapshots.
- **Contents.** The D80 release, settings and selected variables and data come
  from the same stopped app. The platform database, host credentials, other
  apps, inactive releases and external storage are excluded.
- **Policy is host-level (D83).** Named schedules (cron in the host timezone, an
  app selector, contents, a count per app) and one deploy policy (on by default,
  every app, three kept) decide what runs; there are no per-app settings. Three
  types: Manual (kept until deleted), Scheduled (per schedule and app) and Deploy
  (per app). Retention is count-based, runs only after a verified archive is
  published, and obeys the host free-space floor and a documented archive bound.
  Notes are database metadata and never rewrite an archive.
- **Offline capture.** A trigger takes the app's existing operation lock and
  `maintenance` lifecycle, refuses new work, drains ordinary requests for at
  most 5 s, then stops the worker with its normal graceful signal. A bounded
  drain failure is a logged scheduled skip or an aborted activation; nothing
  is force-killed and there is no quiet-window polling. The prior
  run/sleep/disabled behaviour is restored afterwards.
- **Remote publication.** Manual and scheduled uploads run after service
  resumes. Deploy requires successful publication at the selected destination (D112).
  Retention counts are independent per repository and local storage.
  A host operator can discover snapshots on a fresh host and import an app
  with the saved recovery credentials. Snapshot discovery matches only immutable
  application UUIDs. Import always creates a new identity with empty history. See [production](production.md).
- **Local publication.** The archive is written to a private temporary file,
  flushed, reopened and verified, then published by rename. An incomplete
  write is removed, records a failure and changes nothing; the last complete
  archive is retained until its replacement is complete.
- **Deploy backup.** For an app that already has an active release, an
  applicable deploy policy runs inside the same activation operation
  after maintenance, drain and stop and before the target release starts.
  Failure during this blocking step aborts activation with the previous
  release and data intact.
  A first deploy has no prior pair and never invents a checkpoint.
- **Restore is manual, confirmed and same-app only.** It requires the exact
  backup ID recorded for that app and explicit confirmation (the dashboard
  shows the capture time, release and a newer-writes warning; the API
  requires `confirm: true`). The archive is staged and validated (paths,
  sizes, digests, app and release binding, a supported PocketBase version (D84),
  `PRAGMA integrity_check`, and the release tree hashing to the stored
  release row) before `pb_data` is swapped. The original is kept until the
  restored pair passes readiness; on any failure or interruption the previous
  release and data are put back, and data is never rolled back independently
  of its code. Host state, app secrets, variables and routing are unchanged.
- **A self-contained archive restores without the local release (D81).** The
  archive always carries the release, so if the app's own release row or tree
  is missing or no longer matches the recorded content hash, the restore
  rebuilds it from the verified archive with the import's own extraction and
  checks, publishes it by rename and records the row it was missing. The
  rebuilt tree must hash to the stored row when that row survives. The
  publication is rolled back with the restore; the result reports
  `release_recovered`.
