# Contract decisions

Use the [specification](v1-spec.md) for guarantees, [OpenAPI](../../contract/openapi.yaml)
for requests and responses, the [permission matrix](permissions.md) for
authority and the [state machine](state-machine.md) for transitions. These records
explain the choices behind them.

Keep IDs permanent. Choose the next unused number above the largest ID and add the
record under its topic. Update affected records and the index together. Move replaced
text to the [archive](decision-archive.md) and leave a pointer under Superseded
when an entire decision retires. Resolve conflicting rules in the affected records.

## Topics

- [Conventions and naming](#conventions-and-naming)
  [D115](#d115--product-name-extends-d4-d74-d75), [D116](#d116--bare-operator-environment-variable-names-supersedes-the-d115-prefix), [D117](#d117--brand-assets-in-the-dashboard-and-docs-extends-d10-d115), [D22](#d22--error-shape-and-status-codes)
  [D23](#d23--timeouts), [D24](#d24--log-clearing), [D50](#d50--one-test-runner-layered-output)

- [Hostnames and client addresses](#hostnames-and-client-addresses)
  [D1](#d1--app-ids-and-hostname-rules), [D2](#d2--app-base-changes), [D19](#d19--management-host-ports-and-unknown-hosts), [D51](#d51--generated-and-custom-hostnames-one-movable-primary)
  [D88](#d88--unknown-hosts-can-redirect-to-a-fixed-url-amends-d19-d21), [D92](#d92--deploy-keys-manage-an-apps-external-custom-hostnames-amends-d51-d64), [D72](#d72--the-worker-is-told-its-primary-public-url), [D28](#d28--reverse-proxies-and-the-client-address-i12)
  [D43](#d43--the-client-address-stock-pocketbase-is-given-i12), [D132](#d132--compose-trusts-the-proxy-on-its-own-host-amends-d28)

- [Keys, permissions and sessions](#keys-permissions-and-sessions)
  [D139](#d139--a-first-run-with-nothing-to-configure-amends-d3-d45-d128), [D150](#d150--the-dashboard-flags-an-unset-management-hostname-extends-d139), [D151](#d151--base_domain-names-everything-extends-d51-d139-d150), [D152](#d152--temporary-lan-addresses-with-nothing-configured-extends-d51-d139-d151), [D154](#d154--temporary-public-app-previews), [D156](#d156--a-public-previews-start-and-stop-are-in-the-host-log), [D157](#d157--the-cli-allows-plain-http-to-a-trusted-private-lan-address), [D158](#d158--the-activation-result-names-an-app-address-that-works-extends-d129-d152), [D3](#d3--first-key-and-the-lockout-rule), [D45](#d45--a-configured-management-key-applied-on-every-start), [D122](#d122--migrating-the-first-key-and-compose-setup)
  [D128](#d128--plain-http-cookie-default-a-hardened-compose-sets-cookie_securetrue), [D10](#d10--dashboard-sessions-csrf-and-tls), [D4](#d4--keys-format-storage-expiry-and-management-authority), [D5](#d5--scope-enforcement)
  [D127](#d127--trusted-app-keys), [D60](#d60--one-credential-for-an-explicit-set-of-apps), [D61](#d61--discovery-reports-a-single-app-keys-effective-permissions), [D64](#d64--app-set-keys-may-be-issued-app-management-duties)
  [D85](#d85--upload-and-deploy-are-independent), [D65](#d65--one-keys-token-can-be-rotated-in-place-and-a-revoke-can-rotate), [D67](#d67--a-live-keys-settings-can-be-edited-in-place-without-a-new-token), [D63](#d63--a-dead-key-row-can-be-deleted-and-the-dashboard-keeps-stubs-out-of-the-way)
  [D77](#d77--a-key-can-be-switched-off-and-on-without-revoking-it), [D79](#d79--apps-can-be-enabled-and-disabled-by-a-deploy-key-builds-on-d30-d53), [D149](#d149--deleting-an-app-deletes-the-keys-that-only-served-it)
  [D159](#d159--an-agent-gets-an-app-keys-second-credential-with-a-one-time-claim-extends-d4-d65)
- [PocketBase administration and users](#pocketbase-administration-and-users)
  [D6](#d6--initial-superuser-mechanism-no-argvlog-exposure), [D70](#d70--managed-identity-by-default), [D75](#d75--the-managed-identitys-email-names-the-platform), [D110](#d110--managed-pocketbase-access-per-app-extends-d42-d71-d76-d80-d105-d108-d109)
  [D111](#d111--resumable-managed-access-changes-extends-d110-d108-d13), [D42](#d42--managed-record-access), [D114](#d114--one-managed-sign-in-per-burst-and-a-visible-rate-limit-extends-d42), [D46](#d46--accounts-with-a-schema-defined-user-model)
  [D104](#d104--regular-users-in-the-app-users-tab-extends-d46), [D71](#d71--host-human-account-creation-is-authorized-on-its-own), [D29](#d29--native-dashboard-policy-platform_admin_ui-i13), [D78](#d78--a-blocked-native-admin-request-answers-a-generic-403-forbidden-amends-d29-d76)
  [D76](#d76--a-hosts-dashboard-session-opens-any-apps-native-admin-amends-d29-d19-i1-i13), [D105](#d105--one-click-stock-admin), [D119](#d119--one-click-admin-signs-in-as-the-managed-superuser-amends-d105)

- [Releases and PocketBase versions](#releases-and-pocketbase-versions)
  [D7](#d7--archive-layout-normalisation-path-safety-and-limits), [D87](#d87--release-upload-accepts-zip-targz-and-tar-amends-d7), [D126](#d126--partial-release-uploads), [D143](#d143--app-keys-can-download-release-code-and-releases-may-carry-source-amends-d7-d85-d126)
  [D8](#d8--deterministic-content-hash), [D9](#d9--manifest-and-compatibility-normalisation), [D20](#d20--upload-idempotence), [D26](#d26--release-storage-publication-and-recovery)
  [D58](#d58--release-notes-are-optional-write-once-plain-text-in-a-request-header), [D86](#d86--count-only-pending-staged-releases-re-activating-an-older-release-is-rollback-amends-d85), [D84](#d84--per-app-pocketbase-runtimes), [D62](#d62--discovery-links-to-the-default-pocketbase-version)
  [D148](#d148--runtime-security-floor-and-http1-transport), [D137](#d137--stock-runtimes-are-downloaded-when-needed-amends-d84), [D138](#d138--runtimes-come-from-the-mirror-first-upstream-as-fallback-amends-d137), [D123](#d123--a-runtime-upgrade-can-keep-the-active-release-amends-d84)
  [D136](#d136--deploy-may-upgrade-its-own-apps-runtime-amends-d84), [D135](#d135--optional-release-bound-pocketbase-binaries-extends-d7-d9-d84-d85), [D103](#d103--remove-the-bundled-extension-runtime-supersedes-the-extension-decisions)
  [D153](#d153--the-cli-installer-url-names-the-release-so-a-pre-release-serves-it-extends-the-d7-release-rule)

- [Variables and settings](#variables-and-settings)
  [D11](#d11--variables-reserved-settings-and-update-failure), [D12](#d12--encryption-key), [D21](#d21--host-settings-not-free-form-host-variables), [D109](#d109--host-level-application-defaults)
  [D25](#d25--worker-environment-and-private-temp-directory), [D44](#d44--a-worker-is-told-its-own-directories), [D47](#d47--stock-directory-layout-as-seen-by-hooks)

- [Activation and lifecycle](#activation-and-lifecycle)
  [D13](#d13--activation-budget-serialisation-idempotence-and-disconnects), [D27](#d27--activation-details), [D15](#d15--first-activation-of-a-disabled-or-empty-app), [D14](#d14--failure-outcomes)
  [D129](#d129--a-failed-deploy-never-disables-the-app-amends-d13-d14-d15), [D130](#d130--unfinished-operations-recover-in-place-and-one-app-never-blocks-startup-extends-d13-d16-d49-d59-d91), [D30](#d30--lifecycle-durability-mode-changes-restart-eviction-cooldown), [D53](#d53--route-level-start-and-stop-are-transient-runtime-actions)
  [D55](#d55--lifecycle-reasons-name-the-initiator-of-the-transition), [D118](#d118--worker-startup-time-in-the-lifecycle-log-extends-d55), [D54](#d54--no-worker-cap-unless-the-operator-configures-one), [D124](#d124--a-suggested-worker-cap-amends-d54)
  [D16](#d16--deletion)

- [Traffic, storage and resource limits](#traffic-storage-and-resource-limits)
  [D121](#d121--request-download-and-file-limits-sized-for-real-traffic-amends-d23-d30-d33-d89-d90-d91), [D89](#d89--app-traffic-realtime-streams-free-their-request-slots-request-bodies-stream-amends-d23-d30), [D90](#d90--the-largest-app-request-body-is-a-host-setting-amends-d89-d23), [D145](#d145--app-websockets-amends-d68-d91-and-d121)
  [D32](#d32--storage-accounting-allowance-and-the-free-space-floor), [D33](#d33--hard-versus-reactive-limits-and-rlimit_fsize), [D155](#d155--the-reported-cpu-is-a-moving-average-amends-d33), [D37](#d37--resource-controls-in-ordinary-docker), [D91](#d91--production-readiness-audit-fixes-amends-d30-d31-d59-d89)
  [D131](#d131--each-app-is-held-to-256-threads-extends-d33)

- [Scheduled jobs](#scheduled-jobs)
  [D36](#d36--scheduled-jobs-and-sleep-policy), [D140](#d140--scheduled-job-discovery-follows-the-current-registrations-workers-read-tzdata-amends-d36), [D141](#d141--a-cron-timezone-is-never-slept-through-amends-d36-d140), [D40](#d40--scheduled-wake-monitor)

- [Isolation and outbound network](#isolation-and-outbound-network)
  [D49](#d49--portable-application-isolation), [D38](#d38--capability-matrix), [D52](#d52--devshm-stays-shared-without-landlock-the-bootstrap-rewrite-was-rejected), [D68](#d68--penetration-test-remediation-2026-12-13-fixes-sandbox-metadata-limits-and-the-trust-model)
  [D35](#d35--egress-the-agreed-public-only-fallback-toggle), [D39](#d39--egress-broker-readiness-and-post-ready-broker-exit), [D66](#d66--optional-lan-egress-a-per-app-extension-of-the-same-broker)

- [Logs](#logs)
  [D31](#d31--logs-what-is-retained-and-counted-i14), [D34](#d34--internal-event-types-recorded-only-delivery-is-d41), [D74](#d74--read-only-pocketbase-logs), [D82](#d82--a-native-log-read-runs-as-the-app-never-as-the-gateway-amends-d74)
  [D120](#d120--the-host-log-extends-d31-d55)

- [Notifications and mail](#notifications-and-mail)
  [D134](#d134--a-fixed-list-of-alerts-one-short-message-three-simple-channels-supersedes-d56-d57-d73-amends-d41-d48-d120-d125), [D41](#d41--notifications-sealed-host-settings-and-bounded-delivery), [D48](#d48--notification-delivery-bounded-retries-and-honest-counters), [D125](#d125--one-smtp-client-amends-d41-d48)
  [D108](#d108--opt-in-managed-mail-relay-extends-d35-d42-d66)

- [Backup, restore and import](#backup-restore-and-import)
  [D83](#d83--backup-policy-belongs-to-the-host-amends-d59-and-d80), [D144](#d144--a-host-timezone-setting-amends-d59-d83), [D59](#d59--local-zip-backups-and-staged-same-app-restore), [D80](#d80--lossless-application-zip-supersedes-d17-and-amends-d6-d18-d42-d59-d66-and-d70)
  [D81](#d81--a-restore-rebuilds-its-release-from-the-archive-amends-d59-and-d80), [D133](#d133--large-backups-and-a-size-check-before-the-app-stops-amends-d59-d84-d112), [D106](#d106--host-backup-destination-and-independent-recovery-extends-d59-d80-d83), [D112](#d112--portable-snapshot-identity-and-blocking-deploy-backups-supersedes-d107-extends-d80-d93-and-d106)
  [D113](#d113--one-backup-identity-block-in-the-archive-and-in-restic-tags-extends-d80-d106-and-d112), [D18](#d18--import-collisions-amended-by-d80), [D142](#d142--an-app-creating-keys-import-takes-the-hosts-defaults-amends-d18-d80-d83-and-d110), [D93](#d93--import-on-an-apps-page-attaches-the-archive-to-that-app-amends-d80)

- [Superseded](#superseded)
  [D17](#d17--export-passphrase-and-format-superseded-by-d80), [D56](#d56--granular-opt-in-notifications-reuse-the-d41-selector-transports-and-bounds-superseded-by-d134), [D57](#d57--each-connector-selects-its-own-events-the-old-global-list-stays-as-a-fallback-superseded-by-d134), [D69](#d69--former-app-administration-grant-superseded-by-d127)
  [D73](#d73--telegram-messages-are-formatted-the-other-channels-keep-the-plain-body-superseded-by-d134), [D94](#d94--trusted-add-ons-and-the-private-pdf-reader-channel-superseded-by-d103), [D107](#d107--fast-deploy-with-zip-fallback-superseded-by-d112), [D146](#d146--former-archive-locations-superseded-by-d148)
  [D147](#d147--initial-0411-catalogue-entry-superseded-by-d148)

## Conventions and naming

### D115 — Product name (extends D4, D74, D75)

The product is called **Cargo Pants**, and that name is final. Names derived from it are listed in
[naming](naming.md); every name fixed by the spec stays (`PLATFORM_*`, `platform.db`,
`platform.key`, the app and backup layout, `/api/v1`). The executable keeps the neutral name
`gateway`; the process title is `cargopants`.

Keys issued under the earlier name (`LEGACY_KEY_TOKEN_PREFIXES`) keep working and are still
masked in logs: lookup is by hash and the prefix is only a shape hint (D4, D31). Stored
managed-identity emails stay as they are.
The original record is in the [archive](decision-archive.md#d115--product-rename-and-the-dev-host-cutover-extends-d4-d74-d75).

### D116 — Bare operator environment variable names (supersedes the D115 prefix)

Operator configuration uses bare, unprefixed variable names: `DATA_DIR`,
`LISTEN`, `MANAGEMENT_LISTEN`, `MANAGEMENT_HOST`,
`MANAGEMENT_KEY`, `ISOLATION`, `ENCRYPTION_KEY`, `TRUSTED_PROXIES`,
`COOKIE_SECURE` (`src/config.rs::OPERATOR_VARS`, docs/internals/naming.md). The
`ENV_PREFIX` constant, the `gateway names` `ENV_PREFIX` row and the
`<ENV>_` doc placeholder are gone, so a future rename never changes the
operator environment. The app-facing `PUBLIC_URL_PRIMARY` (D72) is bare and
stays launcher-controlled (D11) in any spelling.

- **What is read.** Only those names; `src/config.rs` reads them from the OS
  environment by name, and unrelated process variables are never inspected.
  `Config::from_pairs`, the test/embedded path, refuses any name outside the
  list (typo protection stays for code that builds a config). A missing
  required `MANAGEMENT_HOST` still fails startup; optional variables fall back
  to their defaults.
- **No compatibility shim.** Prefixed operator variables are ignored; an existing env file is edited with the image
  (values unchanged,
  including a supplied `ENCRYPTION_KEY`). Keys, cookies, managed identities,
  app hostnames, data layout and archives are unaffected: nothing on disk
  records the environment variable names.
- **Scripts and tests** read bare names (`gateway names` no longer prints an
  `ENV_PREFIX`); the e2e harness keeps an `env_name()` helper that returns the
  bare name.

### D117 — Brand assets in the dashboard and docs (extends D10, D115)

The dashboard carries the brand identity: logo, favicon, web manifest and palette.

- **Embedded subset.** `src/dashboard/brand/` holds the mark and stacked logo
  (light and dark), the favicon (SVG, ICO), the Apple touch icon and the 192/512
  and maskable PNGs. They are embedded in the binary and served from the
  management host only, under `DASHBOARD_BRAND_PREFIX`; `/favicon.ico` serves
  the same icon. They are documents like the other dashboard assets: no data,
  no grant, not part of the OpenAPI contract, same CSP and `no-store` headers.
- **Manifest from the constants.** `site.webmanifest` is generated at serve time
  and takes its `name` and `short_name` from `PRODUCT_NAME`; no manifest file
  repeats the name. The logo artwork is outlined glyphs and cannot be templated;
  a rename replaces the files in `src/dashboard/brand/` and `docs/brand/`.
- **Light and dark.** The header mark and the sign-in logo switch with
  `prefers-color-scheme` (`<picture>`), the same signal the stylesheet uses. The
  product name text beside the header mark still comes from `/api/v1/info`.
- **Palette.** The dashboard colours follow the brand tokens: deep teal ink,
  sand surfaces, a darkened turquoise accent in light mode (text contrast) and
  light teal in dark mode. Orange is reserved for the active-tab underline. Inter
  is listed first in the font stack and used when installed; it is not bundled.
- **Docs.** `docs/brand/` is the full brand set (logos, icons, marketing art,
  theme tokens) used by the README and sharing; the reference concept board is
  not copied.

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
| Backup capture | 600 s |
| Import upload | 600 s; staging validation 600 s (D133) |
| Deletion | 30 s, then `deletion_incomplete` |
| Logs query | 5 s |
| App request body (proxy, D89, D90) | ≤ `request_body_max_bytes` (default 128 MiB) for methods other than GET/HEAD, streamed with ≤ 30 s between chunks; GET/HEAD ≤ 64 KiB (D121), read in 30 s |

Proxies in front of the management host need a ≥ 65 s timeout for
activation, and longer for uploads, backups and imports of large apps.

### D24 — Log clearing

App keys with Deploy can read and clear logs on the addressed app. Clearing records one lifecycle entry (`logs_cleared`, key ID,
time) that cannot itself be cleared by the same call.

### D50 — One test runner, layered output

Use the shared test runner so local and CI selections retain comparable
test identities, outcomes and diagnostic logs. The [contribution guide](../../CONTRIBUTING.md)
owns suite selection, concurrency and troubleshooting.

## Hostnames and client addresses

### D1 — App IDs and hostname rules

- **App ID**: chosen by the creator, immutable, globally unique,
  `^[a-z][a-z0-9-]{1,30}[a-z0-9]$` (3–32 chars, a valid DNS label, no `--` at
  positions 3–4 so it can never look like punycode). It is the app's name for
  routing: there is no second name field and no renaming. Reserved IDs: none
  (paths never put a verb where an ID goes, see D19).
- **Normalisation** (every hostname, generated or custom): ASCII only (IDNs
  must be supplied as `xn--` A-labels), lowercased, one trailing dot stripped.
  Each label 1–63 chars of `[a-z0-9-]`, not starting or ending with `-`; at
  least two labels; total ≤ 253; no port, no IP literal, no wildcard.
- **Uniqueness**: a hostname routes to at most one app and never equals the
  management hostname. A primary key on the name enforces it; D51 defines the
  rest (what is generated, custom names, precedence).
- **Who may change**: host callers control the base domain. D92 allows Deploy to manage external custom names. The former `PLATFORM_HOSTNAME`
  setting and the `#` template syntax no longer exist (D51).

*Rationale:* IDs that are DNS labels make the generated hostname always valid;
caller-chosen IDs keep agent workflows readable and idempotent.

### D2 — App-base changes

**`PATCH /host/settings {"base_domain": …}` re-derives every app's generated
hostname in one transaction (D51).** Before commit it checks each derived name
for validity, collision with the management host and ownership by another app;
any failure rejects the whole change with `409 hostname_conflict` and
`details.conflicts`, and every current route stays. After commit the in-memory
routing table is swapped atomically; in-flight requests finish on their old
route. Unsetting the app base is allowed: the management hostname becomes the
base again. Nothing is ever removed by a base change (see D51, `retained`).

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
  `/openapi.json` and `/SKILL.md`, is proxied to that app's PocketBase (the gateway handles
  `/_/grant/<code>` and `/_/handoff/start` inside the reserved `/_`, D76 and D105).
- Unknown hosts get `404 unknown_host` with no app inventory hints and never
  wake anything, unless a host setting names a fixed redirect URL for that kind of
  host (D88). Missing/duplicate/malformed `Host` → `400`.
- Both listeners reject absolute-form targets and CONNECT before reading
  `Host` (D68). After host validation, upgrades are refused on management
  routes and management-only listeners. D145 permits valid app WebSockets.
- No verbs in place of IDs: collection-level actions use separate nouns
  (`/api/v1/imports`), so no app ID needs reserving.

### D51 — Generated and custom hostnames, one movable primary

- **Generated name**: every app routes `<app-id>.<effective app base>`. The
  effective app base is the host setting `base_domain` (the *app base*) when
  set, otherwise the management hostname. With management host
  `platform.example.com` and no app base, app `scouts` is
  `scouts.platform.example.com`; with management host
  `admin.example.com` and app base `example.com` it is
  `scouts.example.com`. There is no wildcard toggle: the generated name routes
  as soon as the app exists. DNS and certificates belong to the operator;
  wildcard DNS and a wildcard certificate are the easy option, a record and
  certificate per name is equally valid (see
  [proxy.md](../proxy.md)).
- **Custom names**: optional FQDNs (`hostnames` at create and import,
  `POST /apps/{id}/hostnames` later), at most 16 names per app. The generated
  and custom names route simultaneously. If a custom name equals the app's own
  generated name it is the same route (stored once, as `generated`).
- **Primary**: one name per app is primary (`hostname` in the app JSON, the
  name the dashboard shows). New apps start with the generated name; apps
  migrated from an earlier version keep the hostname they had. `PUT
  /apps/{id}/primary-hostname` moves it in one update. The primary is a
  platform label only: nothing is redirected, no worker restarts, and
  PocketBase's Application URL, hooks, OAuth settings and email links are
  untouched (D72 publishes the primary to the next worker start as a read-only
  variable; it still sets no PocketBase setting) (opting in to managing PocketBase's URL is a separate later slice,
  to be proven on stock PocketBase first). The primary and the generated
  name cannot be removed (`409 hostname_primary` / `hostname_generated`).
- **Ownership** (one trusted operator, no squatting defence): first saved
  wins across apps, per name. A name is never stolen, reassigned or shadowed.
  A create, import or add whose prospective name is already routed to another
  app is `409 hostname_taken` and the host caller is told which hostname and
  which app owns it (`details.conflicts`: `hostname`, `reason`
  `owned_by_app` | `management_host`, `owner`). Anonymous callers get only the
  generic `404 unknown_host` for any unrouted name, never ownership details.
  The management hostname is reserved: it cannot be generated (an app ID that
  would derive it is refused) or added.
- **All-or-nothing**: creation, import, add, custom updates and app-base
  changes judge the complete prospective routing set inside one immediate
  transaction and apply it entirely or not at all; every conflict is reported,
  not only the first. Concurrent claims of one name have exactly one winner.
- **Preservation**: a base change adds the new generated name and keeps the
  old one as `retained` (still routed, primary if it was); migration copies
  every existing hostname as `custom` before any derived name is added, so an
  existing route can never lose to a derived one, and a derived name an app
  already owns is skipped (reported at start). Retained and custom names are
  removed with `DELETE /apps/{id}/hostnames/{hostname}`; they are never
  removed implicitly. A custom name that the app base later derives for the
  same app becomes its `generated` name. All three kinds count toward 16.
  A base move requiring a seventeenth name fails with `409 hostname_conflict`
  (reason `hostname_limit`). Startup skips that new name with a warning and
  preserves the stored routes.
- **Upgrade and rollback**: the migration creates `app_hostnames`, copies each
  `apps.hostname` into it and deletes the superseded `PLATFORM_HOSTNAME`
  variable rows. An older binary refuses a newer database. For rollback,
  preserve post-upgrade writes separately and restore the complete stopped
  pre-upgrade snapshot with matching credentials, image and Compose file
  ([upgrade instructions](isolation.md#isolation)). Restoring
  only `platform.db` can leave app data and ownership out of sync. Archives
  keep their legacy hostname fields, now carrying the primary name (D18).
- *Rationale*: the app ID is already unique, immutable and a valid label, so
  it is the only name an app needs; a table keyed by hostname gives atomic,
  first-writer-wins ownership without a second source of truth.

### D88 — Unknown hosts can redirect to a fixed URL (amends D19, D21)

- **Two host settings** (D21, stored in `host_settings`, live, never reach workers):
  `unknown_app_redirect_url` for a host under the effective app base (D51: the
  configured `base_domain`, else the management hostname) that no app serves, and
  `unknown_host_redirect_url` for any other unserved host. "Under" means a proper
  subdomain: the base itself and lookalike suffixes (`evilapps.test`) are the other kind.
- **Value.** Null (the default) keeps the generic `404 unknown_host`. Otherwise a fixed
  absolute `http://` or `https://` URL of printable ASCII, at most 2048 bytes, with a
  host and no credentials; anything else is `422 validation_failed`, a non-string
  `400`. Nothing is derived from the request: no path, query or host is appended, so the
  setting cannot be turned into an open redirect.
- **Answer.** `302` with `Location` and `Cache-Control: no-store` (not cacheable, so
  a mistake or later change is not pinned in browsers). No body, no app inventory
  hint, and nothing is woken, exactly as for the 404.
- **Scope.** The management hostname is never unknown. An app in `deleting` is answered
  as unserved by the same rules, so deletion does not reveal that the name existed.
  Redirects that point back at an unserved host under this gateway loop; the operator
  owns the target.

### D92 — Deploy keys manage an app's external custom hostnames (amends D51, D64)

- **Routes.** `POST /api/v1/apps/{id}/hostnames`, `DELETE /api/v1/apps/{id}/hostnames/{hostname}`
  and `PUT /api/v1/apps/{id}/primary-hostname` also accept app keys (`x-scopes: [host, app]`)
  holding **Deploy** on the addressed app (`x-app-permission: deploy`); no new permission or
  setting. An app outside the key's scope is `404 app_not_found`, an app in scope without
  Deploy `403 forbidden_scope` (D60). Create-enabled app-set keys (D64) hold the Deploy bundle
  on every app they create, so they manage its names through the same calls.
- **Host's own range is off-limits.** For an app key, a name equal to the effective app base
  (`base_domain`, else the management hostname) or any subdomain of it — compared at DNS label
  boundaries, so `evilbase.test` is not under `base.test` — is `403 forbidden_scope` on all
  three calls, including a deletion of an existing `retained` alias inside that range. The
  generated `<app-id>.<base>` name is fixed: it always routes and is never removed. A host key
  or dashboard session (`Caller::Host`) keeps every right it had, including base names and
  the existing refusal to remove a generated name or a primary.
- **Deleting the primary external name.** An app key may remove the app's primary when that
  primary is an external custom name: in one transaction the row is deleted and `apps.hostname`
  resets to the app's `generated` row, so the generated name becomes primary and keeps routing
  throughout. Making an external name primary is the same atomic single-row update as before;
  adding keeps the D51 validity, management-host reservation, 16-name limit and first-saved-wins
  conflict rules unchanged.
- **Unchanged.** App creation (`POST /api/v1/apps`) still refuses `hostnames` for app keys
  (names are added afterwards, D64); import still keeps hostnames host-only; DNS and TLS stay
  the operator's job. No ownership challenge, DNS provider or proxy integration.

### D72 — The worker is told its primary public URL

**Choice.** Every serve start publishes one more platform-set variable,
`PUBLIC_URL_PRIMARY`, whose value is `https://<primary hostname>`: the app's
primary name (D51), lowercase, no port, path or trailing slash. An app that must build
an absolute link (an invite, a password-reset or OAuth callback, `settings.meta.appURL`)
reads it instead of keeping a hand-maintained variable that goes stale when names
change. Apps that ignore it, and apps that already set their own variable such as
`PB_PUBLIC_URL`, are unaffected: nothing is removed, migrated or rewritten.

- **Platform-set only, self-protecting.** The gateway reads the primary at each start and
  hands it to the launcher as its own argument, not in the variable block. The launcher
  applies it after the cleared environment and the app's variables (beside the D44
  directories), and refuses the name in the variable block (`allowed_name`, exit 125),
  so no stored variable, key, release content or inherited value can set, shadow or
  pre-empt it. The name is launcher-controlled (D11) in any spelling: the variables API
  answers `422 reserved_variable` for it, a release may not list it in
  `required_variables`, and a row of any case that an older version or a restored
  backup might hold is never sent to a worker. Deleting such a stray row stays possible.
  The name derives from the naming module (`gateway names` prints it as
  `PUBLIC_URL_ENV`, and the launcher is compiled with it), so no other file spells it.
- **Follows the primary, no forced restart.** `PUT /apps/{id}/primary-hostname` stays the
  single-row label change D51 describes: it restarts nothing. The next start of the app
  (wake, restart, revert, activation or an ordinary-variable restart) reads the then-current
  primary and publishes it; a worker that is already running keeps the URL it started
  with. An operator who needs the value changed at once restarts the app (for example by
  changing an ordinary variable). Only the primary is published, whatever its kind
  (`generated`, `custom` or `retained`); secondary and retained names never are.
- **Fail closed.** D51 keeps exactly one primary per app (`apps.hostname`, mirrored in the
  routed names). If no unique primary is found, or its name is not a plain DNS name, the
  variable is left **unset**: no name is invented, and the app starts normally. The
  launcher re-checks the value is `https://` plus a lowercase hostname without port,
  userinfo or path, and refuses to run (125) on anything else.
- **Scheme.** Always `https`. The gateway's own listener is plain HTTP on loopback or
  behind the operator's TLS proxy; a browser-facing link needs the scheme the *visitor*
  uses, and the supported deployments (`docs/proxy.md`) put TLS in front of every public
  name. The value is therefore a statement of the public address, not a description of
  the gateway-to-worker hop. A deployment that exposes an app over plain HTTP only has
  no correct value to publish; its apps keep using their own variable.
- **Provision, import and export.** Not published there. Provisioning runs only the
  image-owned hook, never app code (as with D44), so nothing could read it; import and
  export recovery end in an ordinary serve start, which publishes it.
- **No new surface.** An environment variable set by the launcher, like D44: no listener,
  Landlock rule, seccomp rule or network path changes, and no new API shape beyond the
  name being reserved. D51's sentence that nothing changes in PocketBase's own URL
  settings stands: the platform publishes a value and touches no setting.

### D28 — Reverse proxies and the client address (I12)

**Vanilla HTTPS works with no proxy-specific setting.** An ordinary TLS
proxy (Caddy `reverse_proxy`, Nginx Proxy Manager, nginx `proxy_pass`)
forwarding the original `Host` to the normal HTTP listener needs no app URL,
no force-HTTPS option and no trusted-proxy setting. The platform never reads
`X-Forwarded-Proto`, `X-Forwarded-Host`, `X-Forwarded-Port`, `Forwarded` or
`X-Real-IP` to decide anything about routing, scheme, origin or session
handling, and never redirects to HTTPS. Host routing, management-host
isolation (D19) and credentials are unchanged by any forwarding header.
`COOKIE_SECURE` defaults to `false` (D128), so a plain-HTTP trial works with
no proxy; a deployment behind an HTTPS proxy sets `true` (the browser sees
HTTPS) and its cookie is then Secure-only.

**The client address** exists for exactly one purpose: the per-app native
dashboard allow-list (D29). Nothing else (keys, sessions, management routes,
routing) depends on it.

- The *peer* is the TCP peer address of the connection. By default it is
  the client address, whatever headers say. Forwarding headers are stripped
  from every request before it reaches the worker (unchanged).
- `TRUSTED_PROXIES` (comma-separated IPs/CIDRs or `gateway`, default empty; D132) is the
  only trust setting. It is optional, and only needed when an IP-restricted
  `PLATFORM_ADMIN_UI` must see the real client behind a proxy. Entries with
  prefix length 0 (`0.0.0.0/0`, `::/0`) are refused at startup: "trust every
  peer" is exactly the spoofing hole.
- **Only when the peer is inside that set** is `X-Forwarded-For` read; no
  other header is ever read. All `X-Forwarded-For` header lines are joined in
  order and the combined list is walked from the right. Each entry must be a
  plain IP address (IPv4-mapped IPv6 is normalised to IPv4). The first entry
  that is **not** inside the trusted set is the client. If every entry is
  trusted the leftmost is the client. If the header is absent the client is
  the peer. An entry that is not a plain IP address makes the client
  *unknown*, and unknown never matches an allow-list (fail closed).
- Configured mapped IPv4 addresses use the corresponding IPv4 prefix.
  An IPv6 `/120` on a mapped address becomes IPv4 `/24`.
  Prefixes shorter than `/96` are invalid on a mapped address, and `/96`
  maps to the forbidden IPv4 `/0`. This applies to D29 allow-lists too.
- Privilege and scope of a trusted entry: a host inside it can assert any
  client address for the dashboard allow-list of any app, and nothing else.
  It cannot affect authentication, routing, management access or any other
  decision. Keep the set to the proxy's own address or network.
- With no trusted proxies, an IP/CIDR dashboard restriction sees the proxy's
  address for every client behind it: the restriction then cannot tell
  clients apart, and the API says so in `GET /apps/{id}/variables`'s setting
  description and in `SKILL.md`. PocketBase itself also sees the gateway as
  its client (`127.0.0.1`); forwarded addresses are not passed to it.

### D43 — The client address stock PocketBase is given (I12)

An audit follow-up to D28. Until this decision a worker could not tell
clients apart: PocketBase's own request handling (rate limiting and
`superuserIPs`), its request log and any app hook that asks for the client
address all saw `127.0.0.1`, the gateway. Nothing app-facing changed; the
address was simply lost at the worker boundary.

**One policy, unchanged.** The client address is still resolved exactly as
D28 says: the TCP peer, plus -- only when the peer is inside
`TRUSTED_PROXIES` -- the `X-Forwarded-For` chain walked from the right.
The default configuration is still "the proxy is the client", needs no
setting, and plain HTTP and ordinary HTTPS (Caddy `reverse_proxy`, NPM,
nginx) work without one. What changes is only what a worker is told.

**The channel is the gateway's, and only the gateway's.**

- For every forwarded app request the gateway strips every forwarding header
  (`Forwarded`, `X-Forwarded-*`, `X-Real-IP`) and then sets exactly one header
  it owns, `Remote-Address` (`WORKER_ADDRESS_HEADER`), to the address it
  resolved. A caller's own value under that name is dropped first, so it never
  reaches a worker under any spelling. When the address is unknown no header
  is set at all: the worker keeps its own peer, which is the gateway.
- A resolved address is stated as one bare IPv4 or IPv6 address (IPv4-mapped
  IPv6 normalised to IPv4). No port, no brackets, no list, never a hostname.
  Measured on the pinned 0.43.1: `203.0.113.9` and `2001:db8::1` are read as
  addresses, while a port or bracket form (`1.2.3.4:99`, `[2001:db8::1]:4000`)
  and a token like `unknown` fall back to the TCP peer.
- PocketBase 0.43.1 is told to read exactly that header through its stock
  trusted-proxy setting (`trustedProxy.headers = ["Remote-Address"]`,
  `useLeftmostIP = false`). The platform writes it from the image-owned
  provisioning hook `launcher/provision/pb_hooks/client_address.pb.js`, which
  runs only in the sandboxed `provision` step and never in a serving worker.
  The setting is outside the delegated settings interface (D42 projects only
  display name and SMTP fields), so no app key, app variable or host API
  call can retarget it. Data imports preserve the native settings. The hook
  applies this value on the next provision. The launcher admits exactly this channel name and
  refuses any other inherited `PB_TRUSTED_PROXY_HEADERS` value with exit 125,
  so a misconfigured channel fails closed and no worker runs.
- The rightmost rule matches D28: if the header ever carried more than the
  single value the gateway sets, the hop nearest the gateway wins.
- Configuration survives lifecycle changes because it is not per-request
  state: a wake, restart, revert, recovery or capacity eviction starts a
  worker from the same provisioned database with the same setting, and every
  request is resolved again. No environment variable is stored per app and
  none is needed in a release.

**What a worker can and cannot believe.** The worker sees the resolved
address on every request it receives through the gateway, so PocketBase's own
per-client behaviour (rate limiting, `superuserIPs`, request logs) works as
stock PocketBase documents it, and app hooks get it from `e.realIP()`.
`e.remoteIP()` stays the gateway, as PocketBase documents for any proxy. The
gateway's own dashboard allow-list (D29) keeps using its own resolution and is
unaffected. Nothing about a worker's view changes routing, authentication,
management access or the dashboard policy (D28).

**Tested and not tested.** Tested on native Linux AMD64 with synthetic
clients and synthetic data: plain HTTP on loopback, a stock Caddy HTTPS site
(`reverse_proxy`, `tls internal`) with the gateway trusting the proxy, two
clients with separate source addresses keeping their own resolved addresses
through that proxy, PocketBase's own health report and per-client rate
limiting under the channel, a gateway restart, and an ordinary request that
skips the gateway. Nginx Proxy Manager is documented as untested
(`docs/proxy.md`); nothing in this decision depends on a particular
proxy, only on the gateway's own resolution. No exploit was reproduced and no
live service was touched.

### D132 — Compose trusts the proxy on its own host (amends D28)

- **Before:** nothing set `TRUSTED_PROXIES`, so behind the documented HTTPS proxy every visitor had
  one address, the Docker gateway's. PocketBase's per-visitor rate limits then hit everyone at once.
- **Now:** `TRUSTED_PROXIES` accepts the word `gateway`: the container's IPv4 default gateway, read
  from `/proc/net/route` at start, as a `/32`. A proxy on the Docker host reaches a port published
  on `127.0.0.1` from that address. With no default route the word trusts nothing.
- **On in `compose.yaml` only** (`${TRUSTED_PROXIES-gateway}`), where the port is on loopback. An
  empty value in `.env` switches it off; an address replaces it. The gateway's own default is still
  to trust nobody, so the README quick start, which publishes the port widely, is unaffected.
- **Condition:** it is safe only while that port stays on loopback. Compose, the production guide
  and the proxy guide say so beside the setting.

## Keys, permissions and sessions

### D139 — A first run with nothing to configure (amends D3, D45, D128)

- **Hostname.** With no address set the dashboard is `cargopants.localhost` (D151). Browsers resolve every
  `.localhost` name to the machine they run on, so the dashboard and each `<id>.localhost`
  work with no DNS and no hosts file. A server sets its own name. `GET /api/v1/host/settings`
  reports that default in use as `management_host_defaulted` (D150).
- **Key.** When no key was ever registered and `MANAGEMENT_KEY` is unset, the gateway registers a
  random host key named `first-run` and prints it once, after its listeners are bound. It is an
  ordinary host key: only its hash is stored, it can be revoked or rotated, and none is generated
  again. Setting `MANAGEMENT_KEY` to the same value adopts the row. `503 not_bootstrapped` remains in
  the contract for the moment before that key exists.
- **The log holds a credential.** That is the one exception to "keys never appear in logs". The
  container log is readable by whoever controls Docker on the host, who already controls `./data`.
  Setting `MANAGEMENT_KEY` before the first start avoids it.
- **Sample.** The gateway embeds `examples/sample-app` and serves it as a release ZIP at
  `/assets/sample-app.zip` on the management host. It needs no variables, and nobody can write text
  of their own to it, so a forgotten public copy cannot be abused as a message board. The dashboard
  deploys it through the ordinary release API.
- **New app wizard.** Creating asks for the ID alone; everything else is under Advanced. The app
  exists after the first step, so every later step can be abandoned. The agent step issues an app-set
  key with Upload and Deploy on that one app. Its prompt carries a one-time claim
  code, not the key (D159).
- **First upload.** With no live release the upload form offers **Deploy it straight away**, on by
  default. Later uploads default to staging, as before.
- **Visitor pages.** A browser that reaches an undeployed app or an unknown hostname gets a small
  page; other clients keep the JSON error. Statuses are unchanged. The page names neither the product
  nor the management host.
- **Agent guide.** `/SKILL.md` is the normal deploy only. The rest moved to `/SKILL-reference.md`.

### D150 — The dashboard flags an unset management hostname (extends D139)

`MANAGEMENT_HOST` is operator environment only: no endpoint or dashboard control changes it,
and a new value takes effect at the next start. To make an unset one visible, `GET
/api/v1/host/settings` (and the `PATCH` response) carries two read-only fields beside
`custom_runtimes_available`: `management_host`, the hostname this start serves, and
`management_host_defaulted`, true when neither it nor `BASE_DOMAIN` (D151) was set and the D139 default is
in use. Both come from the process configuration, not the database, and are not accepted in a
`PATCH` (`400 bad_request`). While `management_host_defaulted` is true the signed-in dashboard
shows a warning banner on every view naming `BASE_DOMAIN` for LAN testing or an HTTPS
reverse proxy and saying to restart; it is not dismissible, because there is nothing in the UI to
change it to. The temporary LAN address banner (D152) is informational.

### D151 — BASE_DOMAIN names everything (extends D51, D139, D150)

One variable is a whole address plan. `BASE_DOMAIN=example.com` puts apps at `<id>.example.com` and the
dashboard at `cargopants.example.com`, so one wildcard covers both and nothing has to be set after
sign-in. An app made before a base was set used to keep the wrong primary name.

- **Override.** `MANAGEMENT_HOST` still names the dashboard when set. An empty value of either is unset.
- **Precedence.** A supplied base is written to `base_domain` at each start, before names are derived, so
  every reader sees one value. The old generated names stay as `retained` (D51). Unsetting the variable
  leaves the stored value, which the API can then change.
- **Read-only while supplied.** A `PATCH` with another `base_domain` is `409 supplied_base_domain`, since the
  next start would undo it; the same value is accepted. `GET /api/v1/host/settings` adds
  `base_domain_supplied` and `app_base`, the base in effect.
- **Unchanged installs.** With `MANAGEMENT_HOST` alone, a stored base still applies and a missing one still
  means the management hostname.
- **Local default.** With neither set, apps are `<id>.localhost` beside `cargopants.localhost`. That base is
  not stored, so setting an address later starts clean.

### D152 — Temporary LAN addresses with nothing configured (extends D51, D139, D151)

- **Automatic mode** is: no `BASE_DOMAIN`, `MANAGEMENT_HOST` or `MANAGEMENT_LISTEN`, `COOKIE_SECURE` not
  `true`, and no stored `base_domain`. Anything else behaves exactly as before.
- **Dashboard.** In automatic mode `localhost` and loopback or RFC 1918 IPv4 literals in `Host` are also
  the dashboard. DNS cannot rebind a literal, so no outsider's name is admitted. A cookie write's `Origin`
  must name the same host the request did; cookies stay host-only and CSRF is unchanged.
- **Inference.** `GET /api/v1/host/settings` by a session (not a bearer key) at a private IPv4 `Host`
  stores `lan_base` = `<a-b-c-d>.sslip.io`. No body, forwarded header or anonymous request sets it.
- **Routing.** Each `<label>.localhost` name also answers as `<label>.<lan_base>`; stored names, primaries
  and `base_domain` are untouched, a stored name wins, and it survives restarts. The dashboard shows the
  temporary links, with its own port, only while open at that address.
- **Scoped keys** cannot claim any `*.<private-ip>.sslip.io` name (D92).
- **No lockout.** The IP dashboard never depends on DNS. Storing a base ends automatic mode, so doing it
  from a LAN IP or loopback name is `409 temporary_address`.

### D154 — Temporary public app previews

Only a host caller can start or stop sharing or read the URL through the management
API. The gateway keeps one connector per shared app in memory. It launches the
image-pinned binary with an empty inherited environment and loopback metrics, as
uid and gid 60000. That identity belongs to no app and not to the gateway: the
connector is a gateway helper with outbound network access and without the
launcher's sandbox, so under an app's uid the app's code could reach into it (D49).
It uses no worker credentials and leaves the worker’s egress policy unchanged.
Restoring a backup of a disabled app ends sharing, as disabling it does.

Each connector gets a loopback HTTP/1 gateway listener bound to the app UUID.
Every request uses the current primary route for that UUID and the ordinary
worker proxy. Incoming hostnames cannot select a route. The listener rejects
native admin requests and grants and treats the client address as unknown,
even if the main listener trusts a local proxy. Management has no handler here.
Cloudflare independently selects the public tunnel by hostname at its edge.

### D156 — A public preview's start and stop are in the host log

Starting a preview the connector published writes `host.preview_started`, and ending one writes
`host.preview_stopped` with `fields.app_id` and `fields.reason`. The entry's timestamp is when
sharing began or ended; the tunnel URL is not recorded and neither entry carries a credential.
A tunnel that closes on its own logs its stop (`reason: closed`), so a preview that ends is
always closed out in the log.
Reasons: `stopped` (the host caller stopped sharing), `closed` (the connector ended on its own),
`disabled`, `app_stopped`, `app_deleted`, `worker_stopped` (idle, scheduled or evicted),
`shutdown` and `restore`. A preview that ends before its tunnel is up logs nothing, so a failed
or cancelled start never produces a stop. Starting a connector that cannot launch writes
`host.preview_failed` (warning). One stop entry is written per preview that was sharing: cleanup
paths share one `AppRuntime::stop_preview`, so a second stop for the same preview is a no-op
and logs nothing. Requesting a start while already sharing returns the existing URL and logs
nothing. These are host-level entries only (D120); the app's own log, notifications and the
preview API are unchanged.

### D157 — The CLI allows plain HTTP to a trusted private LAN address

The CLI accepts an `http://` server origin only on loopback (`localhost`, `*.localhost`,
`127.0.0.0/8`, `::1`, an IPv4-mapped loopback) or on a literal private LAN address (RFC 1918
`10/8`, `172.16/12`, `192.168/16`; IPv6 unique-local `fc00::/7`; or an IPv4-mapped form of
those). A host name is never resolved to classify it: only what the operator typed counts, so a
name that resolves to a private address still needs HTTPS, as does a public address or a
public name. A private LAN origin prints a warning on stderr (once per invocation, never with
the key) that the app key and uploaded code travel unencrypted on that network; it is not a
consent prompt, and the same rule applies to `link`, `push`, `deploy` and `pull`. Redirects are
never followed, so the key in `Authorization` is not re-sent to another origin or scheme.
A loopback origin is contacted directly without a proxy; a LAN literal is contacted directly
too, so a configured HTTP proxy cannot see the key. TLS validation is unchanged and HTTP
remains refused for every other origin. The README LAN quick start works with this; the docs
keep HTTPS as the recommendation for real use.

### D158 — The activation result names an app address that works (extends D129, D152)

`PUT /apps/{id}/active` and the `unchanged` result carry a `url` a caller can open. In
automatic LAN mode (D152, with a `lan_base` stored), an app whose primary name is
`<label>.localhost` answers at `http://<label>.<lan_base>:<port>` (the published port of
the management listener, plain HTTP): that is the URL the result now carries, the same one
the dashboard links to. Configured installs keep `https://<primary hostname>` (D72), and a
custom or non-`.localhost` primary is never rewritten. D72's worker variable
`PUBLIC_URL_PRIMARY` is unchanged: it stays `https://<primary hostname>`.
The CLI prints the returned `url` as given, except that when the server answered with a
`<label>.localhost` URL and the linked server is a private LAN IPv4 address, it derives
the same `http://<label>.<a-b-c-d>.sslip.io:<linked port>` address the dashboard would
show (D152); a loopback link and any configured domain or HTTPS URL are untouched. The
key still travels only to the linked origin, never to the printed app address.

### D3 — First key and the lockout rule

D139 covers automatic first sign-in and D45 covers a configured key.
The last live host key without expiry cannot be revoked, disabled, given an
expiry or demoted (`409 last_host_key`). This keeps API changes from locking
out the operator. Lost credentials are recovered through the
[operator environment](../keys.md#change-the-management-key).

### D45 — A configured management key, applied on every start

Each start applies `MANAGEMENT_KEY` to one non-expiring host row named
`management`. Only its hash persists. Changing the value invalidates sessions
from the previous value and leaves independently issued keys alone. An
unchanged value is idempotent. If no row is currently managed, an enabled, unrevoked host key
named `first-run`, `bootstrap` or `management` with the same token can
be adopted in place (D122). An unsafe collision refuses startup.

The row is marked `supplied`. API revocation would be undone on restart,
so the environment controls replacement. Unsetting the variable releases
the row as an ordinary key. See [key lifecycle and restrictions](../keys.md#your-first-sign-in-key).

### D122 — Migrating the first key and Compose setup

Use one environment variable for operator-supplied sign-in (D45).
The retired bootstrap variable is ignored with a warning on existing installs.
On a fresh install with only the old variable, startup names the replacement
instead of silently choosing another credential. Adoption preserves the key ID. D139 covers an unconfigured first run.

The repository supplies one hardened Compose file for both source builds
and published images. The README shows a minimal local trial (D128).

### D128 — Plain-HTTP cookie default; a hardened compose sets COOKIE_SECURE=true

- **Choice: `COOKIE_SECURE` defaults to `false`.** The dashboard session cookie
  is then `cargopants_session` and the native-admin grant cookie
  `cargopants_admin_grant`, with `HttpOnly`, `SameSite`, `Path=/` and no
  `Secure`. `COOKIE_SECURE=true` gives the `__Host-` names with `Secure`, and
  the CSRF Origin check then accepts only `https://<management host>`. The
  default accepts `http://<management host>` for the same reason: a browser at
  `http://` never sends a `Secure` cookie and a plain login would otherwise
  answer `401` on every request.
- **Rationale.** The gateway speaks plain HTTP and session handling ignores forwarded schemes
  (D28), so the only trustworthy scheme signal is the operator's setting. A
  container run out of the box on a laptop — no proxy, no certificate — must
  work; the hardened path is the one that states it.
- **Where the secure flag lives.** `compose.yaml` sets `COOKIE_SECURE: "true"`
  beside its loopback-only port and resource limits: copying the repository's
  Compose file is the supported hardened install. The README quick start leaves
  it unset (plain HTTP on the LAN, D152) and sends permanent installs to the
  [install guide](../install.md), which copies `compose.yaml` and puts the HTTPS
  proxy in front. `docs/settings.md`, `docs/proxy.md` and the startup notice for
  an unset address say the same.
- **No other change.** Cookie names, lifetimes, CSRF derivation and the grant
  flow (D76) are unchanged; the grant cookie follows the same setting.
- **Tests.** The default-plain and opt-in-secure cases are both asserted in
  `tests/sessions.rs`, `tests/admin_grants.rs`, the dashboard/grant e2e groups
  and the browser `http` (defaults) and `https` (`COOKIE_SECURE=true`) lanes.

### D10 — Dashboard sessions, CSRF and TLS

- `POST /api/v1/sessions {"key": "<host key>"}` exchanges a **host** key for a
  session; app keys get `403 forbidden_scope`. The key travels in the JSON
  body, never a URL.
- Session token: 32 random bytes; only its hash is stored. Cookie:
  `HttpOnly; SameSite=Strict; Path=/`, plus `Secure` and the `__Host-` name
  when `COOKIE_SECURE=true` (default is `false`, D128). Absolute lifetime 7 days, idle
  timeout 24 h, no refresh beyond the absolute lifetime.
- The response carries a `csrf_token`. Every cookie-authenticated request
  other than `GET`/`HEAD` must send it in `X-CSRF-Token` and, if an `Origin`
  header is present, it must equal the management origin; otherwise
  `403 csrf_failed`. Bearer-authenticated requests are not cookie-based and
  need no CSRF token. If both are present, the bearer key wins and the
  cookie is ignored.
- A session survives a gateway restart. It dies when it expires, on
  `DELETE /api/v1/sessions/current`, or when its key is revoked or expires. Activity
  is saved to the platform DB at most once a minute, so the idle deadline can
  arrive up to a minute early.
- Automatic dashboard refreshes use `GET /api/v1/apps` with
  `X-Session-Activity: passive`. The request checks session and key validity
  without resetting the idle timeout. Interactive requests refresh the idle
  timestamp as usual.
- TLS: the platform speaks plain HTTP behind a TLS-terminating proxy. The
  cookie is plain-HTTP by default (D128); an HTTPS deployment sets
  `COOKIE_SECURE=true` and the cookie is then Secure and `__Host-` named.
  Startup logs a note while `COOKIE_SECURE=true` says the listener needs
  HTTPS in front of it.
- Session endpoints are part of the contract.

The host-only cookie has no Domain attribute. Origin checks use the configured
scheme (D128) and management hostname. A session can recover its CSRF token
from authenticated discovery. Passive requests never extend the idle deadline.

### D4 — Keys: format, storage, expiry and management authority

- Generated token: `<KEY_TOKEN_PREFIX>_` + 43 chars base64url (32 random
  bytes from the OS CSPRNG). Shown once on creation or rotation, including the first-run banner (D139). D115: tokens
  issued under an earlier title prefix (`LEGACY_KEY_TOKEN_PREFIXES`) remain
  valid and redacted; only newly generated tokens use the current prefix.
- Stored: `sha256(token)` (unique index), name, scope, app ID, created, expires,
  revoked, last-used (coarse, ≤ 1 write/min). High-entropy tokens make a
  fast hash sufficient; lookup is by hash.
- Presented as `Authorization: Bearer <token>` only. Keys never go in URLs.
- **Expiry**: `expires_at` is RFC 3339, must be in the future and at most 10
  years out, or `null` for never. Checked on every request; no grace period.
- **Revocation** is immediate (`DELETE /keys/{key_id}`), keeps the row as an
  audit stub (`revoked_at`), invalidates its sessions, and is idempotent.
  The stub can later be deleted outright with `?purge=true` (D63).
- **Errors**: `401 invalid_key` (unknown or malformed), `401 key_expired`,
  `401 key_revoked`. Revealing expiry to the holder of the token leaks
  nothing to anyone else.
- **Management authority: only host keys create, list, revoke and rotate
  keys**, of both kinds (confirms the spec's proposed default). App keys
  cannot mint keys for their own app, and cannot rotate any key, their own
  included (D65).
- Deleting an app removes its single-app keys and its entries in app sets (D60), and
  the app-set keys left with nothing to do (D149).

*Rationale:* an app key that can mint keys turns a leaked key into a
permanent one; the operator controls key lifetime.

### D5 — Scope enforcement

Host and app callers have distinct authority. An app caller can address one app or an explicit set (D60). Every route declares its allowed scopes
(`x-scopes` in the contract); the router enforces it centrally before the
handler runs. An app key addressing another app's ID gets
`404 app_not_found` (no inventory disclosure); addressing a host-only route
gets `403 forbidden_scope`. App keys writing reserved `PLATFORM_*` variables
get `403 reserved_variable`. A variable write authenticated with an app key
revalidates the key's app binding, expiry and revocation in the same
transaction as the write. See [permissions.md](permissions.md).

### D127 — Trusted app keys

Supersedes the grant and enrollment rules of D42, D46, D60, D61, D69, D83 and D85.
Each app independently grants Upload code (`upload_releases`), Deploy & manage
(`deploy`, including D92) and Data access (`data_access`). Explicit objects default
off. Omission and D64 creation grant upload and deploy only. Discovery reports the
three switches. Users, accounts, superusers, settings, backups and restores are host-only.

Schema 27 strips legacy read, edit, users and administer bits from single and set
entries. Only explicit code grants survive alongside existing app selection and duties.
A host must explicitly opt in to broader data access. Retired request fields are rejected.

Managed access enables collection discovery and record CRUD across all present and
future non-system base collections, bypassing application rules. It is full
access to the app's own database, not a per-table, per-field or per-user scope:
where the app keeps permission, role, grant or audit data in its own base
collections, a Data access key can read and change it. App behaviour and user
permissions can therefore change indirectly, and app audit records are not
tamper-proof against such a key. Code editing, building, deploying, app
deletion and management keys stay outside this grant (D85, D64, host scope); an
app needing limited record access should expose its own scoped API instead of
issuing a Data access key. Use exact IDs and
supported visible scalar fields from discovery. Deletes remove whole records.
D42 field safety, paging, validation and caller rechecks remain. Schema checks run
on the worker, so authorized requests may wake it even for an invalid collection.
The policy endpoint is retired. Historical policy metadata in archives grants nothing.

### D60 — One credential for an explicit set of apps

An `apps` key stores explicit app IDs with separate grants (D127).
An empty permissions object keeps the app addressable without any grants.
No wildcard or grant on another app can confer access. D64 covers creation
and deletion duties. Deleting an app removes its entry transactionally,
so reusing its ID never revives the grant. Sensitive writes recheck the
addressed binding and key validity before commit.

See the [scoped key example](../keys.md#make-a-key-for-an-agent).

### D61 — Discovery reports a single-app key's effective permissions

For single-app keys, `GET /api/v1/info` reports `caller.effective_permissions`
even when the issuance request omitted permissions. This lets clients
discover D127 defaults while preserving the original scope shape. App sets
carry permissions on each entry. Host callers need neither field.

### D64 — App-set keys may be issued app-management duties

- **Choice: `scope.app_management` on an `apps` key** carries two independent
  duties, both off by default: `create_apps` and `delete_apps`. Creating needs
  exactly one of a positive `max_apps` (1–1,000,000) or `unlimited: true`;
  the other fields are refused when `create_apps` is off. There is no
  ceiling on the number of apps; a key that may
  create apps can be issued with an empty `apps` list, any other `apps` key
  still needs at least one app. More initial apps than `max_apps` is `422`.
- **One count, no provenance.** `max_apps` bounds the number of distinct apps
  the key reaches, whether granted at issuance or created later. There is no
  separate "created by this key" counter. A deleted app's entry cascades away,
  so a successful deletion frees its slot; an app stuck in `deleting` still
  holds it.
- **Atomic.** `POST /api/v1/apps` from such a key is checked twice under the
  creation lock: before any provisioning work, and again in the transaction that
  inserts the app, where the key must still be live, still hold the duty, and
  have a free slot. The app row, its managed identity and the key's grant commit
  together or not at all, so concurrent creates against one remaining slot
  yield one `201` and one `409 app_limit_reached`.
- **What a created app grants.** The key receives the Deploy bundle on it (`deploy` and
  `upload_releases`, D85; the others are off). Nothing is delegated automatically for
  PocketBase records, users or settings, and the host's delegation policy
  stays host-only. A key-created app is an ordinary host app.
- **Creation boundaries.** A creating key can choose an ID, mode and supported pin.
  Only hosts may set managed access, custom hostnames or a superuser at creation. D92 covers
  later hostname management. Creation also permits import under host defaults
  (D142). Backups, restores and key management require a host. A single-app key
  never has creation or deletion duties.
- **Deletion.** `delete_apps` permits deleting an app already in the key's own
  set, with the same exact `?confirm=<id>` as D16. An app outside the set is
  `404 app_not_found` as everywhere (D60); in the set without the duty,
  `403 forbidden_scope`. The key is re-read from storage in the step that marks
  the app `deleting`.
- **Lifecycle.** Deploy on an app now also allows `start`, `stop` and `restart`
  of that app only (D30, D53); the addressed app's own entry decides, and the
  permissions of other apps never apply. This applies to single-app keys with
  Deploy as well.
- **Upgrade is lossless.** Migration 11 adds a new table, `key_app_management`,
  keyed by the key (cascade on delete). No existing row changes; a key without a
  row holds neither duty. `scope.app_management` is reported only when a duty is
  held.
- **Dashboard.** Issuing an app-set key is a two-step wizard: step 1 chooses
  the duties (and a maximum or Unlimited), step 2 chooses existing apps with
  their permissions, or creates an app through the normal host flow and adds it
  to the selection. The key is issued only at Finish. An app created in step 2
  is a real host app and remains if the wizard is cancelled.

### D85 — Upload and deploy are independent

Staging immutable code and executing it require separate authority. Upload
alone cannot start code. Deploy alone cannot stage a new bundle. Either can
inspect releases and download code (D143). D127 defines issuance defaults
and the [permission matrix](permissions.md) lists each route.

### D65 — One key's token can be rotated in place, and a revoke can rotate

- **Problem.** Before this, the only way to replace a leaked or shared credential
  was to issue a new key and revoke the old one (D4). That loses the row: a new
  key id and name, an audit trail split in two, and for an app key or an
  app-set key (D60) every scope entry re-entered by hand. The configured
  management key (D45) had a workaround (change the variable and restart) that
  the API could not offer.
- **Choice: `POST /api/v1/keys/{key_id}/rotate`.** It replaces the row's
  `token_hash` and nothing else: id, name, scope type, app, per-app permissions,
  app-management duties (D64), `created_at` and `expires_at` are unchanged, so
  the key keeps exactly the authority it had. The response is the create
  response's shape (`200` with `token` shown once), because there is no other
  way to learn the new token. Rotation neither extends nor shortens expiry and
  never revives a key.
- **The old token dies at once.** The update, the session cleanup and the
  rotation commit in one transaction, so a session minted from the old value
  ends with it (D10) and no request can slip through between the write and the
  cleanup. `last_used_at` is kept, so a rotated key's usage history stays
  continuous.
- **A dead row can be rotated too.** A revoked or expired stub may take a new
  hash (it still cannot authenticate), which makes the retired value
  unreplayable if it is ever pasted back; it does not make the row live.
- **Revoke with `rotate`.** `DELETE /api/v1/keys/{key_id}` still takes no body,
  and may take `{"rotate": true}` (D65): the key is revoked and its credential
  replaced in the same transaction, so a key being retired for a leak does not
  stay live with the leaked token. The revocation outcome is unchanged —
  `404 key_not_found`, `409 last_host_key` (D3), `409 supplied_key` (D45) — and
  an already-revoked row is still an idempotent no-op that now also rotates.
- **Who may rotate.** Host scope only (D4): a host key or a dashboard session
  rotates any key shape, including another host key. An app key cannot rotate
  anything, its own key included (`403 forbidden_scope`): an app key is not a
  key-management credential, and self-rotation would turn a leaked app key into
  a credential its holder could keep alive forever.
- **The supplied key is not rotatable through the API.** `409 supplied_key`:
  the variable re-applies its value at every start (D45), so an API rotation
  would last until the next restart and then silently revert. The rotation path
  for that credential is a new `MANAGEMENT_KEY` and a restart, which the
  start already applies to the same row.
- **Dashboard.** The keys page gains a Rotate button on every row it can
  rotate (every live key except the supplied one), behind a confirmation that
  states the old token stops working immediately and that the new token is
  shown once. The new token is displayed in a dialog to be copied; nothing is
  written to browser storage, as for creation.

### D67 — A live key's settings can be edited in place, without a new token

- **Problem.** D60 and D64 told operators to "revoke and reissue" when a key's
  scope or duties changed. That is correct for a leaked credential and wrong
  for a routine change: adding one app to a set or raising a cap forced a new
  token, so every client using the key had to be reconfigured. The dashboard
  had no way to fix a key issued with the wrong duties.
- **Decision.** `PATCH /api/v1/keys/{key_id}` replaces a live key's `name`,
  `expires_at` and `scope`. The token, the id and `created_at` never change, so
  a holder keeps authenticating and simply sees the new scope on its next
  request. Rotation (D65) remains the operation for "this credential is
  compromised"; editing is the operation for "this key should do something
  else".
- **Whole scope, never a merge.** `scope`, when sent, is validated and stored
  exactly as on create (the same parser), replacing the key's scope rows and
  its `app_management` row in one transaction. An omitted `apps` list is an
  empty set and an omitted `app_management` is no duties, so an operator cannot
  accidentally keep a duty they meant to drop. An absent top-level field is
  left unchanged; an empty body is `422`, because it can only be a mistake.
- **Scope may change type.** A key can move between `host`, `app` and `apps`,
  including to and from host. Editing never creates or revives a key, and it
  cannot do what revocation refuses: an edit that would leave no live
  non-expiring host key — demoting that key to `app`/`apps`, or giving it an
  expiry — is `409 last_host_key`, counted inside the same transaction as the
  update. Any edit that keeps the key a non-expiring host key is unaffected, so
  permitted edits and host recovery are exactly as before (D3).
- **Refusals.** The configured management key is `409 supplied_key` (D45: the
  variable re-applies its value at every start, so an edit would revert). A
  revoked or expired row is `409 key_not_revoked` (D63's code and spirit):
  giving a dead credential a scope would create access nobody asked for. An
  edit that would leave no live non-expiring host key is `409 last_host_key`,
  the same code revocation gives (D3). A named app that does not exist or is
  mid-deletion is `404 app_not_found`, as on create.
- **Cap.** The D64 cap still counts every app the key reaches, so a set larger
  than `max_apps` is `422` — editing cannot be used to exceed the limit the
  key was given, and lowering the cap below the current set is refused rather
  than silently dropping apps.
- **Inline creation.** The edit wizard keeps the create step's "create a new
  app now" control, but the app is made by `POST /apps` (as on creation) and
  then named in the saved scope; the edit request itself never creates an app,
  so it cannot smuggle one in outside the cap or skip app provisioning.
- **Dashboard.** Every live non-supplied row gains **Edit**, which opens the
  same two-step wizard used for creation, pre-filled with the key's name,
  expiry, duties, apps and per-app grants. The only new control is the Save
  button; step 1 is unchanged in shape, so an operator who knows the creation
  flow already knows this one.

### D63 — A dead key row can be deleted, and the dashboard keeps stubs out of the way

- **Choice: `DELETE /api/v1/keys/{key_id}?purge=true` permanently removes an
  already dead key row** — revoked, or past its `expires_at`. That is the same
  URL, scope (host only) and CSRF rule as revocation (D4); the parameter only
  chooses between "stop the key working" and "stop listing the stub". The
  response is `{"id", "deleted": true}` (`KeyDeleted`).
- **Two deliberate steps, never one.** Purge is refused for a key that is
  neither revoked nor expired (`409 key_not_revoked`), so a delete can never
  double as an unlogged revocation, and a caller that omits the flag can only
  ever revoke. The supplied key (D45) is refused as before (`409 supplied_key`):
  the next start would recreate its row. Removing a stub changes no
  authentication outcome — the key already fails with `401 key_revoked` or
  `401 key_expired` — and its sessions are already gone (D10).
- **What it costs: the audit stub.** The row is the only record in the platform
  of that key's name, scope and dates; deleting it is the operator explicitly
  giving that up. The host log's own `host.key_*` entries (D120) stay. Deleting an
  app still removes its keys (D4) without needing this parameter.
- **The dashboard splits the list by purpose and by life.**
  `GET /api/v1/keys` still returns every row (D4), unchanged. The keys page
  draws the live rows in two tables — **App keys** (every other scope) first
  and **Host Admin Keys** (`scope.type` of `host`) second — with identical
  columns and widths, so the two read as one grid split by what a key can
  reach, with the scoped credential an agent usually needs first. Creating a
  host key is titled "New Host Admin Key" and opens with a red warning that
  such a key can make major changes affecting all applications, pointing the
  operator to an app key for agents or for uploading and managing
  applications instead; app-key creation and editing an existing key keep
  their existing titles and show no such warning. Revoked and expired
  rows go in the collapsed "Revoked and expired keys" panel at the bottom,
  with a Delete action per row. Only the presentation moves: the API's audit
  view is still complete for any client that asks for it, and neither table
  changes what a row may do.

### D77 — A key can be switched off and on without revoking it

- **Problem.** The only way to stop a key working was revocation (D3/D4), which is
  permanent: the row becomes an audit stub and the holder needs a new token. There was no
  way to pause a key, for example while investigating a suspected leak.
- **Decision.** Every key row carries `enabled` (default `true`, so every existing and
  new key starts on). `PATCH /api/v1/keys/{key_id}` accepts `{"enabled": true|false}`
  alone or with the other D67 fields. A disabled key keeps its id, token, scope and
  expiry and is listed in the ordinary keys table, but every request with it is
  `401 key_disabled` (checked after revocation and expiry, so those codes win). Switching
  it on again restores it exactly as it was.
- **Sessions.** Disabling deletes the key's dashboard sessions (D10), and a session whose
  key is disabled is not live; enabling does not bring a session back, the holder signs in
  again. Native-admin grants (D76) end with their session.
- **Refusals.** The configured management key (D45) is always enabled: `PATCH` on it is
  `409 supplied_key`, as for every edit, and each start re-applies it as enabled. A
  disable that would leave no enabled, non-revoked, non-expiring host key is
  `409 last_host_key`; the D3 lockout count now means enabled keys, so revoking an
  already-disabled host key is never refused as a lockout. A revoked or expired
  row is `409 key_not_revoked`. The dashboard shows the toggle as a checkbox in the keys
  table, disabled for the supplied key.
- **Not a revocation.** Disabling is reversible and creates no audit stub, so it logs no
  `host.key_revoked`.

### D79 — Apps can be enabled and disabled by a Deploy key (builds on D30, D53)

- **Problem.** Switching an app off meant writing `PLATFORM_MODE=disabled`, a host-only
  reserved variable, and there was no obvious on/off control in the API or dashboard.
- **Decision.** `POST /api/v1/apps/{id}/disable` and `POST /api/v1/apps/{id}/enable` are
  open to a host key and an app key with Deploy on that app (D64). Disable is exactly a
  `PLATFORM_MODE=disabled` write (D30): the op lock, a drain of at most 5 s, the worker stopped
  and never woken, hostname `503 app_disabled`. Enable writes `on-demand`; a previous
  `always-on` is not remembered. Both are idempotent and return the app state.
- **No access at all.** A disabled app starts nothing: Start answers `409 app_not_startable`
  and no request wakes a worker. A browser (`Accept` names `text/html`) gets a plain 503
  page saying the application is disabled; every other client gets the JSON error.
- **Unchanged.** `PATCH` of `PLATFORM_MODE` stays host-only; an app key still cannot write
  any `PLATFORM_` variable, so the new endpoints are its only way to change the mode.
- **Dashboard.** A red `disabled` pill shows in the apps table and the app page, with an
  Enable / Disable button in each.

### D149 — Deleting an app deletes the keys that only served it

Deleting an app deletes, in the same transaction, its single-app keys and every app-set key
whose only app it is, unless that key holds `create_apps` (it can still make apps). Such a
key would otherwise stay listed with no access. Keys with other apps lose only this entry;
host keys are unaffected. Revoked and expired rows that match are removed too, and dashboard
sessions of a removed key end. A `delete_apps` key that deletes its only app removes itself.

### D159 — An agent gets an app key's second credential with a one-time claim (extends D4, D65)

- **Problem.** The agent prompt quoted the app key, so the key stayed in chat logs.
- **One key, two credentials.** Creating or rotating an app key (`app` or `apps` scope,
  including one that may create apps) returns the primary token and a claim code. Redeeming
  the code at `POST /api/v1/keys/claim` returns a separately generated secondary token.
  Both belong to the one key ID, so scope, enabled state, expiry, edits, revocation and
  rotation apply to both. Only SHA-256 hashes are stored. Host keys, including the
  configured management key, never get either.
- **The claim.** 256 random bits, valid 15 minutes and never past the key's expiry,
  redeemable once. It authenticates nothing else. Checking the key, consuming the claim and
  storing the secondary happen in one transaction. A new claim comes only from rotating.
- **Rotation** replaces the primary, drops the secondary and any unused claim, and issues
  one new claim, atomically. Revoke-with-rotate drops them and issues none. Editing a key to
  host scope drops them.
- **Existing keys** are unchanged until rotated.
- **The prompt** carries the claim code and one command that writes the response to
  `~/.config/agent-keys/<host>/<app or key id>.key` with mode 0600. The dashboard offers that
  command only for HTTPS, loopback or a private LAN address, the CLI's rule (D157).
- **Limits.** This keeps the key out of the transcript; it does not stop the agent from
  reading the file. If a claim's response is lost, rotate. A claim someone else used first
  shows up as `401 invalid_claim` for the agent.

## PocketBase administration and users

### D6 — Initial superuser mechanism (no argv/log exposure)

**Mechanism: a platform-owned bootstrap hook, run by a one-shot sandboxed
`pocketbase migrate up`, reading credentials from a FIFO in the app's private
temp directory.**

1. `POST /apps` accepts optional `superuser: {email, password}` (password 8–71
   characters, PocketBase's own minimum is 8; bcrypt limits the maximum).
   Managed access independently controls creation of a private identity
   (D70, D110). When neither account is needed, provisioning skips this hook.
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
   commit the app row and answer `201`. The response includes `superuser:
   {email, created: true}` only when a human account was supplied. On any failure it removes everything it created and answers
   `422 superuser_invalid` (PocketBase validation message passed through, it
   never contains the password) or `500 provisioning_failed`.

Provisioning passes the password through a kernel pipe. Plaintext stays out
of argv, env, files, logs, responses and process metadata. PocketBase stores
its own bcrypt hash. The latest named credential
provisioned here is also stored encrypted (D105). Managed credentials
are encrypted at rest as in D42. No setup token is ever generated, because PocketBase prints an installer token only
when `serve` starts with zero superusers, and every created app has one
before any `serve`.

Evidence (unsandboxed, AMD64, pinned v0.40.6, digest-verified):
FIFO + `migrate up` + hook created a superuser that could then authenticate
via `auth-with-password`; a 7-char password failed with exit 1 and the
message `password: Must be at least 8 character(s).`; `serve` against data
with zero superusers printed a `/_/#/pbinstall/<JWT>` URL to stdout. This must hold under the launcher on both architectures
(the launcher needs a provision mode with no `--http` and the FIFO path
readable).

Defence in depth: worker stdout/stderr capture redacts any
`pbinstall/` token, and activation refuses to `serve` an app whose
provisioning is not recorded as complete.

A host may later call `POST /apps/{id}/superusers` with the same credential
object. The platform stops the app worker under its operation lock, then uses
the sandboxed hook to create an additional account. Duplicate emails return
`409 superuser_exists`. Existing accounts and managed credentials are preserved.
A stopped worker wakes normally on the next request.

Imports with Data preserve all native accounts (D80). Only a fresh database
accepts an optional human superuser and can provision a new managed identity.

*Rationale:* stock `superuser upsert` takes the password in argv. A hook run
by stock PocketBase under the sandbox needs no fork, no blanket bypass and no
network listener. Provisioning before publication protects apps that request managed access.
D110 describes the stock installer behaviour when it is off.

### D70 — Managed identity by default

New apps normally provision a private managed superuser before publication.
Its encrypted credentials commit with the app. The operator may disable
managed access (D110). Existing apps keep their state. A data archive
preserves the identity (D80). This separates delegated work from human logins.

### D75 — The managed identity's email names the platform

**Choice.** A generated managed PocketBase identity (D42, D70) uses the email
address `<PROCESS_TITLE>-managed-<32 lowercase hex chars>@<MANAGED_IDENTITY_DOMAIN>`.
Before this it was `managed-<32 hex>@platform.invalid`, which said nothing about who
created the account when an operator or agent meets the row in a native `_superusers`
list. D115: the prefix follows `PROCESS_TITLE`, not the neutral gateway executable
name (`BINARY_NAME`).

- **Derived, never spelled.** The local-part prefix is `PROCESS_TITLE` and the domain is
  the fixed-spec constant `MANAGED_IDENTITY_DOMAIN`, both in the naming module
  (`docs/internals/naming.md`), so a rename of the product carries the prefix and no file but
  the naming table spells the title.
- **Generated identities only.** The format is decided when an identity is created:
  a new app, an import without Data (D80), the lazy first identity for an app that predates default
  provisioning, and a rotation of an app that has none. Existing identities keep their
  stored email exactly as sealed: a rotation changes only the password, and nothing
  reads or parses the email's format, so no migration, re-provisioning or restart is
  performed and no stored credential is rewritten.
- **Unchanged properties.** The suffix stays 32 random hex characters, so identities
  remain random and distinct and a collision still fails closed. The email is visible
  to hosts (D127) and remains reserved: no human account may take it, in
  either format, because the check compares against the stored identity's own email
  rather than a pattern.

### D110 — Managed PocketBase access, per app (extends D42, D71, D76, D80, D105, D108, D109)

The platform-managed superuser (D42) is an app setting, independent of public admin policy
(D29). Host Settings → Application defaults has `managed_access` (factory on), snapshotted
when an app is created; `POST /api/v1/apps` may override it (host callers only). The choice
is the reserved variable `PLATFORM_MANAGED_ACCESS`: unset is on, so every existing app,
import and restore of an older archive keeps its behavior, and no write path other than
`PUT /api/v1/apps/{id}/managed-access` can set it.

- **Off at creation:** no managed superuser and no settings key are created; PocketBase
  starts stock (a hosting-only app with no superuser offers PocketBase's own installer).
- **Create** (`enabled: true`): fresh managed credentials (a retained settings key is reused),
  provisioned with the worker stopped, then the choice is recorded. **Remove**
  (`enabled: false`): the choice is recorded first, so the platform stops using the account before
  it is deleted; one-click admin grants, the stored named credential (D105) and host mail
  (D108: relay credential revoked, SMTP settings cleared while the account still exists,
  custom SMTP left alone) end; then only the managed account is deleted (matching id and
  stored credential, raw SQL because PocketBase will not delete its only superuser). Human
  superusers, data and the settings encryption key stay. A drifted record is left in place
  (`409 managed_identity_conflict`); repeating the call is safe.
- **Enforcement:** while off, `409 managed_access_disabled` for the delegated users, data,
  accounts, settings and superuser endpoints (D42, D127, D104), identity rotation, host mail
  enable (D108) and `admin-access` (D76); no lazy identity creation (D71). Hosting, public
  admin policy, backups and human superuser creation are unaffected.
- **Portability:** the choice travels in an archive's `PLATFORM_*` settings with the data
  and identity it belongs to. A restore that brings data takes the archive's choice; one
  that leaves data alone keeps the app's. Restoring a backup that holds the managed account
  into an app with access off is refused (`422 restore_failed` naming the cause; create access
  first), so a restore cannot recreate it unnoticed. A restore that ends access also ends grants and mail.
  A host's import without data of an off archive provisions no managed account. An app-set
  key's import follows the host default, not the archive (D142).

### D111 — Resumable managed-access changes (extends D110, D108, D13)

Creating or removing managed access (D110) is a persisted, idempotent change that the platform
finishes by itself. Before any account, process or credential changes, one transaction records the
desired state (`PLATFORM_MANAGED_ACCESS`) and a pending marker (a `meta` row per app, outside archives
and cleared with the app); the marker is cleared only after the last step. Disabling is complete for
the platform at that first commit (every account-backed feature answers `409 managed_access_disabled`;
grants, the stored handoff and the relay credential are gone), so a pending account deletion or SMTP
cleanup never leaves access open.

- **Resume:** the existing reconcile loop looks (about every 5 s, and at once after a restart) at the
  apps that have a marker, and no others, so a healthy app is never woken. It reuses the same code as
  the API call, under the same per-app operation lock; a busy app is skipped, not waited for and not
  counted as a failure. Creation stores its fresh credentials before provisioning and a resume reuses
  them; removal deletes only the managed account (matching id and stored credential), clears the SMTP
  settings only when host mail was on (custom SMTP stays) and keeps human superusers, data and the
  settings key. A removal that is turned back into a creation keeps the existing account.
- **Retry:** a failed attempt is retried after 5 s, doubling to at most 5 min; the sixth consecutive
  failure, or a verified identity conflict at once, stops automatic retries and the app reports
  `managed_access_pending.state: needs_attention` (and an error log entry). The operator fixes the
  cause and repeats `PUT /apps/{id}/managed-access`, which restarts the count. A restart does not reset
  the backoff or the attention state.

### D42 — Managed record access

Use the managed identity through a constrained API so callers never receive
its credentials. D127 defines access to ordinary base collections. Discovery
and writes check actual worker metadata, exact IDs and visible scalar fields.
Record IDs are read-only. Files, relations, JSON, views, system collections
and authentication collections are outside this interface. Lists use numbered
pages of 25. The gateway rechecks authorization before writes and reports
uncertain outcomes rather than replaying a mutation. D114 bounds sign-ins.

The former field policy is retired. D110 governs managed access and D46
and D104 describe separate host-only account operations.

### D114 — One managed sign-in per burst, and a visible rate limit (extends D42)

Every delegated operation (D42) used to sign in as the app's managed superuser
before its real call. PocketBase's own rate limiter treats sign-in as one bucket
(`*:auth`), so a dashboard page that issued a few operations in a row, or a retry,
tripped it. PocketBase answered 429, which the gateway reported as a generic
`503 pocketbase_unavailable` while its own log stayed empty.

**Token reuse.** The gateway keeps the managed superuser token in memory, per app,
and reuses it for up to 300 seconds. It is bound to the worker generation and to the
managed identity ID, so a restart, a new release or a rotation signs in afresh. A
native call that PocketBase answers with 401 drops the cached token, so the next
operation signs in again. The token is never written to disk, logged or returned.
Sign-in stays inside the app operation lock (D13), so at most one is in flight.

**A rate limit says so.** A 429 from PocketBase becomes `503 pocketbase_unavailable`
with `details.reason: rate_limited` and a `Retry-After` header (PocketBase's value
clamped to 1-60 seconds, else 3). Nothing was applied, so it is safe to retry. The
reason is added to the D42 reason list; writes keep `write_outcome_unknown` only for
connection, request and response failures.

**Not silent.** The `app.pocketbase_delegation` log entry gains a `reason` field
whenever the operation was refused with one, so the app log shows why.

### D46 — Accounts with a schema-defined user model

Only a host caller can administer accounts. The gateway validates the
selected auth collection and its actual fields before writing. This keeps
custom account models usable without granting general schema editing or
access to system collections. D104 describes regular users and D71 covers
human superusers.

### D104 — Regular users in the app Users tab (extends D46)

Host callers can discover non-system auth collections,
manage visible scalar account fields, delete a record and revoke sessions.
These admin operations wake the enabled app without requiring a
collection policy. The narrower Manage users interface retains its policy,
permissions and field restrictions. Discovery returns names, IDs and editable
field descriptors only. PocketBase enforces native constraints. A PATCH with
only `{"@revokeTokens":true}` rotates the token key internally. A PATCH
carrying `password` is the password reset: PocketBase hashes it and rotates the
token key with it, so the old password and every existing session stop working
(observed on 0.43.1: a refresh with the old token answers 401). The Users tab's
Reset password dialog writes it, or generates one and shows it once. The prefix
cannot collide with an allowed custom field. Passwords remain write-only.

### D71 — Host human-account creation is authorized on its own

**Choice.** A host creating a separate human PocketBase superuser
(`POST /api/v1/apps/{id}/superusers`, D6) is authorized independently of the app's
managed identity (D70). Verified drift of that identity does not block it.

- **Drift is a distinct answer.** The provisioning hook reports a *verified* mismatch
  between the stored managed credential and the native `_superusers` record — its
  password or email changed by hand, or another account took its email — as its own
  code. Every other managed failure keeps the generic answer, so nothing unrelated is
  swallowed.
- **Reported, not repaired.** A drift is written to the app's lifecycle log as a
  warning naming the repair (rotate the identity). The sealed identity row is not
  rewritten, not rotated and not removed: whoever changed the native record may hold
  the credential that access was granted with, and silently overwriting it would hide
  that.
- **What still runs.** The human-account step runs without the managed settings key,
  which it never needed. An email that already exists stays `409 superuser_exists`
  (never a silent reset). A managed failure of any other kind still fails the request
  with `409 managed_identity_conflict`, as before.
- **Unchanged boundaries.** The route stays host-scope only (bearer host keys and host
  dashboard sessions; every app-scoped key, answers `403`
  `forbidden_scope`), no proxy or automatic sign-in is added, and the app's
  `PLATFORM_ADMIN_UI` policy is reported by the dashboard but never changed by it.

### D29 — Native dashboard policy: `PLATFORM_ADMIN_UI` (I13)

_Amended by D76: a live host grant (a signed-in host's dashboard session) also passes the gate; the policy itself is unchanged. Amended by D78: a blocked request's answer is the generic `403 forbidden`, not a code that names the policy._

- Values: `off` (the value when unset, including for existing apps), `on`, or a comma-separated
  list of up to 32 IPs/CIDRs (`203.0.113.7`, `198.51.100.0/24`, `2001:db8::/32`).
  The list is the allow-list; prefix length 0 is refused (use `on`). Host-only,
  applies without restart, durable in the platform DB. Deleting the setting
  resets it to `off`.
- D109 makes `off` the factory host default for newly created apps; the host
  application default is snapshotted into each new app. Existing apps retain
  their current policy.
- With `on`, anyone who can reach the app hostname can reach the native
  administration surface. PocketBase enforces its own superuser
  authentication.
- The policy is evaluated on **app hostnames only**, after host routing and
  before any worker wake, for every method. A blocked request answers
  `403 forbidden` and never reaches PocketBase or wakes it. The
  management host never serves app paths and never applies this policy.
- **Route surface** of the pinned PocketBase 0.43.1, verified by probing the
  unmodified binary (every listed path answered 401/403 unauthenticated; the
  rest of the `/api` surface is ordinary and rule-governed). After the
  normalisation below, these are policy-controlled:
  1. `/_` and everything under it (the dashboard and `/_/#/pbinstall`).
  2. `/api/settings` and everything under it (settings, test e-mail/S3, Apple
     client secret).
  3. `/api/logs`, `/api/backups`, `/api/crons`, `/api/sql` and everything under each.
  4. `/api/collections` itself, `/api/collections/{x}` (exactly one segment:
     collection view/update/delete, `import`, and the `meta` prefix),
     `/api/collections/{x}/truncate`, `/api/collections/{x}/scaffolds` and
     `/api/collections/meta/scaffolds`, `/api/collections/meta/oauth2-providers`
     and `/api/collections/meta/dry-run-view`.
  5. `/api/collections/{x}/impersonate/…` for any collection.
  6. Everything under `/api/collections/_superusers/` and under its fixed ID
     `/api/collections/pbc_3142635823/` (superuser auth, refresh, password
     reset, records).
- **Native batch** (`POST /api/batch`): PocketBase applies the outer
  `Authorization` credential to every batch item. A credential identifying
  the superuser collection, or a credential whose collection cannot be
  classified unambiguously, requires the same dashboard access as other
  superuser requests. This applies to the entire batch. The gateway uses
  the token's collection claim for the access check. PocketBase still
  validates the credential and applies collection rules. Anonymous and
  ordinary native credentials keep access to rule-governed JSON and
  multipart batches when enabled in PocketBase.
- Ordinary direct record CRUD, `auth-*`/`request-*`/`confirm-*` of ordinary
  collections, `files`, `realtime`, `health`, and routes added by the app's own
  hooks retain their native permissions.
- **Normalisation** before matching: split the path on `/`, percent-decode
  each segment (an encoded `/`, `\`, NUL or an invalid escape makes the
  request match the policy, i.e. it is treated as the controlled surface),
  drop empty and `.` segments, resolve `..`, and compare ASCII-lowercase.
  Matching is deliberately a superset of what PocketBase serves.
- A superuser token minted while the policy allowed it keeps working on
  ordinary direct record routes. Re-verify the route list and batch
  authentication semantics on every PocketBase version bump.

### D78 — A blocked native-admin request answers a generic `403 forbidden` (amends D29, D76)

- **Problem.** The gate of D29 answered a `403` with a policy-specific code. That code and its message
  named the admin policy, so any caller learned that an admin surface exists on the app and
  is switched off for them. D76 promised that a stranger "learns nothing", which the distinct
  code contradicted.
- **Choice.** Every request the gate blocks answers `403` with body
  `{"error":{"code":"forbidden","message":"forbidden"}}`. The gate's decision is unchanged:
  same paths, same methods, same `PLATFORM_ADMIN_UI` evaluation, same host grant (D76), same
  point before any wake. Only the answer changes.
- **Not changed.** Status `403` stays. `forbidden_scope` (management routes) is a different
  code and stays. Host routing answers are unchanged, so a caller can still tell an unknown
  app (`404 unknown_host`) from a known one; this decision removes only the policy-specific
  answer.
- **Clients.** Anything that matched on the retired policy-specific code must match on `403` alone. The
  dashboard does not read this code.

### D76 — A host's dashboard session opens any app's native admin (amends D29, D19, I1, I13)

**Choice.** A host signed in to the dashboard can always open an app's stock PocketBase
admin from **Open PocketBase Admin**, whatever that app's `PLATFORM_ADMIN_UI` says. The gate
of D29 is not removed or weakened for anyone else: a request to the native administration
surface now passes if the policy allows the client address **or** the request carries a live
host grant for that app. D105 adds sign-in on eligible
apps and falls back to normal login; since D119 that sign-in uses the managed superuser.

- **Why a link cannot do it.** The block is in the gateway before any worker wakes, and the
  dashboard session cookie is host-only for the management hostname (D10), so the browser
  never sends it to an app hostname.
- **Mint.** `POST /api/v1/apps/{id}/admin-access`: host scope **through a dashboard session
  cookie** with the CSRF token and `Origin` rule of every dashboard write. A bearer key of any
  scope (including a host key) is `403 forbidden_scope`; app and app-set keys are `403`, an
  anonymous caller `401`. It returns `{path, expires_in}` (`Cache-Control: no-store`): 32
  random bytes, shown once, stored only as a hash, redeemable once within 60 seconds, bound
  to the app and to the issuing session. The code is never logged; one platform log line
  names only the app.
- **Redeem.** `GET /_/grant/<code>` on any hostname of that app. It lives inside `/_`, the
  path the gateway already reserves for the native admin (D29), so no ordinary app path is
  taken. Exactly one redemption of a code wins. On success: `303` to `/_/`, with
  `Cache-Control: no-store`, `Referrer-Policy: no-referrer` and the grant cookie. Anything
  else (another method, a malformed, spent, expired or wrong-app code, a dead session) is not
  answered specially: the request continues through the ordinary policy, so a stranger gets
  the same `403 forbidden` as for any other `/_/` path and learns nothing.
- **Grant cookie.** `ADMIN_GRANT_COOKIE_*` (`docs/internals/naming.md`): `HttpOnly`, no `Domain` (one
  hostname), `Path=/`, `Secure` and the `__Host-` prefix exactly when the session cookie has
  them, **`SameSite=Lax`** (not `Strict`: the exchange is a top-level navigation that starts
  on the management host and ends on the app host through a redirect, and browsers withhold
  `Strict` cookies from every request of such a chain). The value is a second random token;
  only its hash is stored.
- **Lifetime.** 30 minutes from redemption, never past the issuing session's absolute
  expiry, and only while that session is neither expired nor idle (D10: 24 hours without a
  dashboard request) and its key is still live **and still a host key**: redemption and
  every later validation re-check the key's current scope, so a key edited down from host
  scope (D67) after minting or redeeming stops backing its code and its grant cookie at
  once, and the demotion deletes that key's grant rows for good, so promoting it back
  does not revive them (its ordinary sessions stay). Sign-out, key revocation, expiry, disabling (D77), rotation (D65) and
  deleting the app end every grant it issued at once. A grant on an idle session therefore
  lapses even if the admin tab is busy: the host keeps the dashboard open or reopens the
  admin from it.
- **Decision.** Looked up only for a request that carries the cookie and would otherwise be
  blocked, on the `Admin` surface and the superuser-credential `Batch` surface of D29 alike
  (the admin interface needs both). Any failure to decide leaves the request blocked. The
  cookie is removed from the request before it is proxied; the app never sees it, and
  ordinary traffic never consults it.
- **Scope of the grant.** One app hostname in one browser. It does not change the policy,
  does not let any other address, key or app in, and does not bind to the client address
  (a roaming host keeps working; a stolen cookie is limited by its 30 minutes, its session
  and PocketBase's own sign-in).
- **Rejected.** Widening the dashboard cookie to the parent domain (puts the host session in
  front of every app and misses custom hostnames, contradicting D10); signing in as the
  managed identity (credential exposure, breaks D72); dropping the address gate and relying
  on PocketBase's sign-in alone (exposes `/_/` and `_superusers` authentication to
  internet-wide guessing).
- **Amendments.** D19/I1: an app hostname still proxies every path to PocketBase except this
  one redemption path inside `/_`. D29/I13: the allow-list is no longer the only way past the
  gate; a host grant is the second.

### D105 — One-click stock admin

A host dashboard grant (D76) opens the unmodified PocketBase dashboard.
A single-use 30-second ticket bound to the app and grant cookie allows
the gateway to sign in through PocketBase on the worker loopback. Only
tested versions qualify. The no-store handoff page passes a native session
to the stock dashboard, so native token lifetime and MFA still apply.
D119 defines the managed identity, eligibility and fallback to normal login.

### D119 — One-click admin signs in as the managed superuser (amends D105)

D105's one-click sign-in used a sealed named superuser, so apps without one (including every
app that predates it) got the stock login. It now uses the app's platform-managed superuser
(D70, D110). Nothing else about D105 changes: the D76 grant, the single-use 30-second ticket,
the tested-version gate (`TESTED_VERSIONS`), PocketBase's own `auth-with-password` (its
password and MFA policy decide), the refreshable token handed to the stock bundle, and the
`303` to the stock `/_/` for every other outcome. There is no setting or toggle.

- **Eligible** when managed access is on and settled (no pending D111 change, no pending
  rotation), the app has a managed identity and the PocketBase version is tested. Otherwise
  the grant lands on `/_/` exactly as before.
- **Checked at sign-in.** The record PocketBase returns must be the managed account's id in
  `_superusers`. A refusal (drifted password, MFA, rate limit, worker gone) falls back and
  changes nothing: unlike a named credential, the managed one is never deleted by the handoff
  (repair is the D71 rotation).
- **Credential handling.** Opened inside `/_/handoff/start`, held in memory for that request
  and zeroized; never returned, logged, put in a URL or given to a worker. The browser only
  receives the token PocketBase issued. Removing managed access (D110) already ends grants
  and the handoff, so it revokes this path.
- **Audit.** Each attempt writes an `app.pocketbase_delegation` entry to the app log with
  `operation: admin_signin`, `status` (200 started; 303 fell back, with a `reason`),
  `actor_key_id` and `actor_session_id` of the dashboard session that minted the grant. IDs
  only, never a credential or token.
- **Named superuser.** `create app` with `superuser` and `POST /superusers` are unchanged and
  still seal the latest credential (D105), which the handoff no longer reads. Users → Create
  Superuser and public admin policy are untouched.

## Releases and PocketBase versions

### D7 — Archive layout, normalisation, path safety and limits

- Body is a raw archive (not multipart): ZIP, or tar and tar.gz under D87's rules. The **version comes from the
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
- The archive end is pinned (D68): the end-of-central-directory record must be
  the one the declared comment length places exactly at the end of the file,
  and the reader's entry count and central-directory offset must agree with
  it. A comment is data, never structure: one that contains an end-record,
  ZIP64-record or ZIP64-locator signature, or bytes the declared length does
  not cover, is `422 archive_invalid` before any entry is read. Extraction
  keeps its own independent checks (path, type, size, magic and no-follow
  create) and does not rely on this one.
- Limits (defaults; overridable host settings): archive ≤ 64 MiB, ≤ 10,000
  entries, uncompressed total ≤ 512 MiB, single file ≤ 128 MiB, per-entry
  compression ratio ≤ 200:1. Declared sizes are checked before writing and
  actual decompressed bytes are counted while writing; exceeding either
  aborts.
- Free space: the upload is rejected with `507 insufficient_storage` if the
  host floor would be crossed by archive + declared uncompressed size.
- Staging: extract into `apps/<id>/tmp/staging-<random>/`, fsync, then
  `rename` to `apps/<id>/releases/<version>/` (same filesystem, atomic). Files
  are written `0444`, directories `0555`; archive modes are ignored.

### D87 — Release upload accepts ZIP, tar.gz and tar (amends D7)

- **Wire formats.** `POST /api/v1/apps/{id}/releases` accepts the same release tree as a
  raw ZIP (`application/zip`, D7 unchanged), a gzipped tar (`application/gzip`, also
  spelled `application/x-gzip`) or a plain tar (`application/x-tar`). The declared
  `Content-Type` chooses the parser and the bytes must parse as that format; a mismatch
  is `422 archive_invalid`. Other media types stay `415 unsupported_media_type`. The
  64 MiB wire limit, the 120 s read bound and the upload-slot rules are unchanged and
  apply to the compressed bytes. This is ingress only: releases are stored as the
  extracted tree, platform-written backup/import archives stay ZIP (D80), and no
  download or export changes format.
- **Same tree rules.** Layout, manifest, path safety, duplicates, native-binary,
  size and staging rules are D7's, applied to the normalised tree before anything is
  written: `manifest.json` at the root plus `pb_hooks/`, `pb_migrations/`,
  `pb_public/` only; modes ignored; files `0444`, directories `0555`. Because the D8
  hash is over the tree, the same content in any format is the same release
  (idempotent `200`; different content at the same version still `409`).
- **Tar normalisation.** A leading `./` on an entry name is stripped (repeatedly) and
  a lone `.`/`./` directory entry is ignored, matching `tar -C tree .`. Nothing else
  is normalised: absolute paths, `..`, backslashes, wrapper directories and any other
  top-level entry are refused exactly as in ZIP. Directory entries are optional;
  parents are created by the platform.
- **Tar entry rules.** Only regular files and directories: symlinks, hardlinks,
  devices, FIFOs and GNU sparse entries (typeflag `S` or pax `GNU.sparse.*`) are
  refused, as are pax `size` overrides, so a header-declared size is always the size
  delivered. A pax `path` is accepted only as the resulting path, which then passes
  the same checks. A regular entry whose name ends `/`, or a directory entry carrying
  content, is `422 archive_invalid`. Long-name (`L`) and pax (`x`/`g`) extension
  entries are consumed by the reader and never surface as files.
- **Bounds.** Tar has no central directory, so inspection is one bounded scan of the
  buffered body before anything is written: entry count, per-file and total declared
  sizes (the host-settings limits) are checked on the walked headers, the manifest is
  captured within its 64 KiB bound, and the decompressed stream is capped at the
  total limit plus per-entry header overhead under the same 30 s deadline as
  extraction. There is no per-entry compression-ratio rule for tar (gzip compresses
  across entries); the total cap, the stream cap and the deadline bound the work
  instead, and the D32 free-space reserve still uses the declared total from the scan.
  After the tar EOF blocks only zero padding may remain, and the gzip stream is
  drained to its end so truncation and CRC errors are `422 archive_invalid`;
  concatenated gzip members are one ordinary gunzip stream. Extraction re-walks the
  stream and matches every file against the inspected plan.

### D126 — Partial release uploads

Send a plain tar with a fresh manifest and changes. Set `X-Release-Base` to
`<version> <content_hash> [folder ...]` from the same app. Each listed native
folder is replaced in full, including removal of omitted files. Elsewhere only
exact file paths are overwritten. The server checks the base under the publication
lock, validates the combined tree and stores a standalone immutable release.
Omit the header for an ordinary complete upload. D8 applies to the result.

### D143 — App keys can download release code, and releases may carry source (amends D7, D85, D126)

- **The gap.** A key could upload and deploy an app but not read it back, so an agent handed
  only a URL and a key could not fix an app it had not written.
- **Download.** `GET /api/v1/apps/{id}/releases/{version}/download` returns a stored release,
  active or not, as tar.gz. Host keys, and app keys with Deploy or Upload Releases on that
  app. Data access alone does not. No `pb_data` or variable values. Anything hard-coded in the
  code is visible to the holder, including Upload-only keys issued before this decision.
- **Round trip.** The upload route accepts the archive unchanged, with the same content hash.
- **`source/`.** An optional fifth top-level directory for what `pb_public` was built from.
  It follows every D7 rule and limit, counts in the content hash, backups and storage, and is
  never served, linked into a worker or run. A partial upload may replace it (D126). The
  dashboard's folder upload does not send it. Releases stored earlier have none.

### D8 — Deterministic content hash

`content_hash = "sha256:" + hex(SHA-256(L))`, where `L` is the concatenation,
in ascending byte order of path, of one line per **regular file** in the
normalised tree: `hex(SHA-256(file bytes)) + "  " + path + "\n"` (the
`sha256sum` format). Paths are relative, `/`-separated, NFC. Directory
entries, empty directories, timestamps, modes, compression and ZIP metadata
do not affect the hash. So the same content re-zipped by a different tool has
the same hash, and two different trees never share one (modulo SHA-256).
A golden-vector test pins this.

### D9 — Manifest and compatibility normalisation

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
- `pocketbase`: an exact version. Normalisation: trim whitespace, strip one leading `v`, then it
  must equal the app's pinned version exactly (`0.43.1`, D84). No ranges. Upload also accepts a
  newer supported version, so an upgrade can be prepared; anything else is
  `422 incompatible_runtime` with `details.required` and `details.available`.
- **One check, every start.** `lifecycle::runtime_compatibility` runs at upload, before
  activation, and inside `launch()`, which every worker start goes through: routed wake, restart,
  activation revert, restore and import. A mismatched release never starts anywhere. The wake path
  records `health: start_failed` and the D30 cooldown applies, restart answers
  `422 restart_failed`, and activation answers `422 incompatible_runtime` before any state change.
- **No automatic upgrade.** Only `POST /apps/{id}/runtime-upgrade` moves an app to a newer version
  (D84, D123). A code revert is never reported as a data rollback (D14).
- **Platform keys and app hosts.** PocketBase 0.42 and later answers `401` to any request whose
  `Authorization` header it does not recognise. The gateway forwards that header untouched, so a
  platform key sent to an app host gets PocketBase's `401`. Never send one there.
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
- The free-space floor is a host setting (`storage_floor_bytes`, default
  256 MiB, D32). Upload needs archive + declared size above the floor;
  activation needs the floor itself.
- An upload checks the app instance it saw before reading the body, and
  revalidates any app key before an existing-version response or publication.
  The insert transaction repeats both checks. Release deletion revalidates
  any app key in its transaction (as D5 does for variables).

*Rationale:* rename-then-row with a startup sweep gives one unambiguous
recovery rule and never leaves a row without its tree.

### D58 — Release notes are optional, write-once plain text in a request header

- **Choice**: a release may carry a short, human-readable **note** — "what
  changed" — separate from the manifest's app `description`. It is optional,
  plain text and stored with the release row. It is *not* a changelog, a
  rendered document, a per-app notes list or an edit endpoint.
- **Transport: a request header, not a multipart body.** The note travels in
  `X-Release-Notes` on the existing `POST /api/v1/apps/{id}/releases`. The
  body stays the raw ZIP with `Content-Type: application/zip`, so every
  existing caller keeps working untouched and nobody has to rebuild a ZIP to
  attach a note. Auth, scopes, app-key checks, D7 validation, D20 idempotency
  and D32 space reservation are unchanged; a multipart endpoint, a second
  upload route or a note in `manifest.json` would each have broken one of
  those (the manifest is inside the D8 content hash, so a note there would
  turn every note change into a `409 version_conflict`).
- **Rule**: after trimming, 1–1000 characters of single-line text with no
  control characters. Blank or whitespace-only is *no note*, not an error. A
  rejected value is `400 release_notes_invalid`, decided from the header
  alone before the body is read. HTTP header values are bytes: a non-ASCII
  note must be sent as bytes the HTTP stack accepts, and the dashboard sends
  what the browser can encode. The characters/bytes distinction is
  documented rather than hidden.
- **Immutability.** A note is written once, together with the new release
  row, in the same transaction that publishes the release. An identical
  re-upload is still `200 created: false` and returns the **stored** note,
  never the retried one: a retry can never silently edit history. A
  conflicting upload is still `409 version_conflict` and writes nothing.
  There is deliberately no update endpoint. Because the note is a column of
  the release row, it survives gateway restarts and code rollbacks (rolling
  back to an older version shows that version's own note).
- **Absent field, older releases.** `Release.release_notes` is always present
  and `null` when there is none. Migration 9 adds a nullable column, so every
  release published before this decision keeps its exact behaviour with no
  row rewritten; older clients simply ignore a field they do not know, and an
  upload without the header is byte-for-byte the pre-D58 request.
- **Not part of identity.** D8's `content_hash` still covers the release tree
  only, so the note never changes whether two uploads are identical and never
  needs the ZIP rebuilt.
- **Presentation.** The dashboard renders the note as text only — never
  Markdown, HTML or an interpreted string — beside the version in the release
  list (active and older), truncating long notes to a 160-character preview
  with an inline, keyboard-operable expander for the full text. Nothing is
  evaluated anywhere: the platform stores and returns the bytes.
- **Export/import.** The note rides in `export.json` as the optional
  `release_notes` field (D17 v1 is unchanged and still accepted; no new
  archive entry, no format bump). It is re-validated on import with the same
  rule and is *not* added to the file hash list. Limitation: an export carries
  only the **active** release, so notes of inactive versions are not part of
  a portable archive.

### D86 — Count only pending staged releases; re-activating an older release is Rollback (amends D85)

- **Count.** `App` gains required `staged_releases`: the number of never-activated releases
  (`activated_at IS NULL`, D85 `staged`) uploaded after the currently selected active release.
  With no active release, all never-activated releases count. Upload order is the release
  insertion order, not semantic version ordering. Older never-activated releases remain
  available as rollback candidates, but are no longer pending promotion. Computed at read time
  by one grouped count in the apps list and single-app reads; zero when nothing is pending. No
  migration and no permission change (same routes, same `x-app-permission-also` reads).
- **Purpose.** The dashboard's Apps page shows a Releases column flagging any app with a
  pending staged release, linking to its Releases tab. The Releases tab marks only pending
  staged uploads as Staged; older never-activated uploads remain Rollback candidates without
  the pending badge. Display only.
- **Rollback label.** An inactive release that has been active before is offered in the
  dashboard as **Rollback** (danger styling), as is a staged release uploaded before
  the active release. Other staged releases show **Promote**, including before first activation.
  It is the same `PUT /active` with the same pre-activation deploy backup, health check and
  code recovery; only the label and warnings differ. The confirmation warns in red that a
  rollback does not undo data migrations and may fail against data the newer release changed,
  and points at restoring a deploy backup (D83) to undo a deploy including its data. The
  API gains no rollback operation.

### D84 — Per-app PocketBase runtimes

The [lock](../../pocketbase.lock) defines the exact supported versions
and upstream SHA-256 per architecture. Apps keep their pin across host upgrades.
New apps default to the newest entry. A read-only startup check names any
unsupported pins before migrations run. Upgrade those apps on a compatible
host first. D148 defines admission and withdrawal. D137 and D138 cover downloads.

Upload may stage a newer supported version, but ordinary activation requires
the app's pin. An explicit upgrade pairs the new runtime with a matching
release (D123, D136). A verified checkpoint preserves the previous runtime,
release, data, variables and identity because starting new code may migrate data.
Readiness on a copy determines success. Failure or interruption triggers
rollback through the restore pipeline (D130).

Import requires a supported archive pin. Restoring data restores the matching
runtime too. Restoring without data across pins fails with `409 incompatible_runtime`.
See [upgrade behaviour](state-machine.md) and [version evidence](pocketbase-versions/README.md).

### D62 — Discovery links to the default PocketBase version

Discovery derives `pocketbase_version` and `pocketbase_reference` from
the newest supported entry (D84). Release and changelog links are version
specific. Upstream documentation covers multiple versions, so discovery
marks its scope as general. No operator information is needed.

### D148 — Runtime security floor and HTTP/1 transport

Keep only validated runtime builds in the lock. Withdraw a build when
an upstream regression or dependency risk makes it unsuitable. A successful
historical smoke test alone cannot establish support. D146 and D147 record
earlier catalogue changes. The [version history](pocketbase-versions/README.md)
explains withdrawals, remaining findings and the evidence for each build.
The mirror and official site use the same pinned digest (D138).

Both listeners and the worker hop use HTTP/1.1. The HTTPS edge may negotiate
HTTP/2 with clients. Keeping that protocol at the edge limits the gateway's
transport surface. HTTP/2 prefaces and h2c upgrades are rejected. The listener
hands valid HTTP/1.1 app upgrades to the WebSocket proxy (D145).

### D137 — Stock runtimes are downloaded when needed (amends D84)

- The image ships no PocketBase. `pocketbase.lock` is still the operator-controlled catalogue:
  the supported versions and the upstream release zip's SHA-256 per architecture, compiled into
  the gateway. Pins, upgrades, checkpoints, rollback and custom runtimes (D135) are unchanged.
- A missing version is downloaded from the lock's locations (D138) for the server's own
  architecture, checked against the pinned SHA-256 before anything is extracted, and renamed into
  `<data>/runtimes/<arch>/<version>/pocketbase`: gateway-owned, not writable by any app identity,
  one per version, with one download at a time. A cached binary is used without network access;
  its owner and mode are checked before every use. The data directory must allow execution.
- It is fetched when first needed: provisioning (app creation with a superuser or managed
  access), the first start of a release, a runtime upgrade, a restore or an import. At startup,
  deployed apps with a missing version are fetched in the background.
- A failed download changes nothing and is reported as `503 runtime_unavailable` before a worker
  is stopped. A start that needs it later (wake, or a restore of a backup too old to name its
  runtime) fails like any failed start and tries again the next time.
- Nothing is removed from the cache, so every version an app, release or checkpoint can return to
  stays available once fetched. There is no cleanup job, setting or screen.

### D138 — Runtimes come from the mirror first, upstream as fallback (amends D137)

- `pocketbase.lock` names a `mirror`, a public repository of the official release zips,
  unmodified, for catalogue versions only, and the official upstream `url`. The mirror is the
  primary source. Upstream is tried only when the mirror download fails, including a checksum
  mismatch. If every
  location fails, nothing is installed (D137).
- The mirror is not trusted: both sources' bytes pass the same pinned SHA-256, extraction and
  cache path. A second source adds availability, never a second accepted digest.
- Upstream stays the origin of new releases: their checksums are read from it before they are
  published to the mirror.
- Publishing is an explicit operator step (`scripts/publish-runtimes.sh`) with the operator's own
  credential; none is stored. A published release is never replaced.

### D123 — A runtime upgrade can keep the active release (amends D84)

- `POST /apps/{id}/runtime-upgrade` no longer needs `release`. A release names one exact
  PocketBase version, so before this every upgrade meant building and uploading the same code
  again.
- Without `release` the active release's files are stored as a new release that differs only in
  its manifest: `pocketbase` is the target and `version` is `<version>-pb<target>` (an earlier
  `-pb` suffix is replaced; `.2`, `.3` … when the name is taken; the base is shortened to fit 64
  characters). An existing release is never changed.
- Everything else is D84: the mandatory checkpoint, readiness, and putting everything back on
  failure, which now includes removing the release that was made.

### D136 — Deploy may upgrade its own app's runtime (amends D84)

- `POST /apps/{id}/runtime-upgrade` is open to a host and to an app key with Deploy on the
  addressed app, revalidated under the operation lock. Upload Releases and Data access, alone or
  together, are refused. Other apps stay invisible (`404`).
- Nothing else about D84 and D123 changes: exact newer version, custom-runtime gating, checkpoint,
  readiness, rollback and no downgrade. Backups, restores, the catalogue and host settings stay
  host-only, so returning to the older runtime needs a host.
- A named release must have its `required_variables` set, as at activation
  (`422 missing_variables`), for every caller. The upgrade runs detached from the request.
- Accepted cost: every attempt that reaches the checkpoint leaves a manual archive, which is never
  pruned, including failed attempts. A Deploy holder can therefore consume backup storage.

### D135 — Optional release-bound PocketBase binaries (extends D7, D9, D84, D85)

Three settings are all required: the `APPS_CUSTOM_RUNTIME` server gate
(default false), a host switch (on unless an admin turned it off) and a per-app
switch (off until a host admin turns it on). The app switch is a column of the
app row, so backups and imports never carry it. Switching on delegates native
execution to existing and future upload and deploy key holders together.
Switching off stops the custom worker and keeps data and releases.
The release contains a fixed-path executable with a digest in its manifest.
The release hash covers both. The executable stays private and non-executable
at rest. Every launch checks policy, architecture, static ELF structure,
digest and Go module metadata before writing a temporary launch copy under
the app's private gateway-managed directory. Activation and restore first
exercise the launcher, provisioning and API against disposable data.

The version pin still selects supported PocketBase semantics. A custom
upgrade needs an explicit release. Stock releases remain available to
enabled apps. Host imports with data stage the exact artifact under a new
UUID without granting execution. See [production](../../examples/custom-runtime/README.md#allow-it-on-the-server).

### D103 — Remove the bundled extension runtime (supersedes the extension decisions)

The platform ships and runs no bundled extensions. The routes under `/api/v1/extensions` and
`/api/v1/apps/{id}/extensions` answer `404 not_found`. A manifest that carries `extensions` is
refused like any unknown field (`manifest_invalid`), and an archived `PLATFORM_ADDON_PDF_READER`
setting like any unknown `PLATFORM_` setting (`reserved_variable`). Schema step 22 drops the old
tables; steps 20 and 21 keep their numbers and SQL so older databases can still be upgraded.
The original record is in the [archive](decision-archive.md#d103--remove-the-bundled-extension-runtime-supersedes-the-extension-decisions).

### D153 — The CLI installer URL names the release, so a pre-release serves it (extends the D7 release rule)

GitHub's `releases/latest` only ever names a non-prerelease release, so a beta or release
candidate is never reachable through `releases/latest/download/install.sh|install.ps1`. The
documented one-line install URLs are versioned to the release's exact tag
(`releases/download/v<core>-beta.<n>/install.sh` and `install.ps1`, and the same shape for a
final or `-rc` release), which works for every release. Each installer downloads the CLI
binaries from that same tag and keeps its pinned SHA-256 checksums. The GitHub release stays
marked prerelease for a tag with a suffix; the GHCR image `latest` tag keeps its own rule
(moved by a stable tag, and by a pre-release tag while no stable release exists). The README,
the CLI guide and the CHANGELOG name the current release's tag in the URL; a published
release is not re-tagged and has no CLI assets, so an older release's URL stays 404.

## Variables and settings

### D11 — Variables, reserved settings and update failure

- Names `^[A-Z_][A-Z0-9_]{0,127}$`. Values: UTF-8, no NUL, ≤ 32 KiB each, ≤
  256 KiB per app in total.
- Names the launcher controls are refused (`422 reserved_variable`) for every
  caller: `HOME`, `TMPDIR`, `TZ`, `PATH`, `GOMAXPROCS`, `GOMEMLIMIT`, `GOGC`,
  `GODEBUG`, `GOTRACEBACK`, `PB_CLIENT_ADDRESS`,
  `PB_TRUSTED_PROXY_HEADERS`, and any `LD_*`. The list is one constant
  (`LAUNCHER_CONTROLLED` in `src/validate.rs`), the launcher refuses the same
  names, and a unit test fails if the two lists diverge. `PB_CLIENT_ADDRESS`
  is the one name the launcher still admits, only with the single header value
  the gateway pins (D43). A row stored by an older version is never passed to
  a worker (the start path skips it) and stays deletable; it cannot be set
  again.
- `PLATFORM_*` names are typed platform settings, host-writable only. The
  allowed set is closed: `PLATFORM_MODE`,
  `PLATFORM_IDLE_TIMEOUT`, `PLATFORM_EXEC_TIMEOUT`, `PLATFORM_EGRESS`,
  `PLATFORM_ADMIN_UI`, `PLATFORM_NOTIFY`, `PLATFORM_STORAGE_ALLOWANCE`,
  `PLATFORM_MEMORY_LIMIT`; each is validated by type. Settings owned by a
  later phase are rejected with `422 unsupported_setting` until that phase
  implements them. They never reach the worker environment. (The
  launcher's own `PLATFORM_APP_*` directory names, D44, are not settings.)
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
  `state`. A later request or correction retries normally (the cooldown
  applies to always-on).

### D12 — Encryption key

32-byte key, resolved at every start in this order: a **non-empty**
`ENCRYPTION_KEY` (base64url) is authoritative and is never written to
disk; otherwise `<data>/platform.key` (`0600`) is loaded; otherwise, on a
genuinely fresh install, a key is generated from the OS CSPRNG once and
published atomically (a `0600` temporary file in the same directory, fsynced,
then linked into place, so nothing can truncate or overwrite key material).
Generation requires the setting to be absent *and* the DB to hold no key check
value and no encrypted value. An empty variable means "not supplied" (what a
Compose file interpolating an unset variable produces); a supplied non-UTF-8
or malformed value fails startup. Values are sealed
with XChaCha20-Poly1305, random nonce, AAD = `app_id || 0x00 || name`. The
platform DB stores a key check value (an encrypted constant); a start with a
different key while encrypted values exist fails with a clear error and
never rewrites anything. The key is never regenerated or overwritten while any
encrypted value exists, and a different key is not a rotation: nothing in the
platform rotates key material. A local key protects against leaking
`platform.db` alone, not against theft of the whole mount. Operator handling,
backup and restore are in [keys.md](../keys.md).

### D21 — Host settings, not free-form host variables

Host-level state is a closed set of typed settings stored in the host
variables table and exposed at `/api/v1/host/settings`: `base_domain`,
`max_active_workers` (unset by default, D54), and the
settings `storage_floor_bytes`, `log_max_bytes`, `log_max_age_days`. There is no free-form host variable API because nothing consumes it:
host values never reach workers and there is no inheritance; a host
setting added by a later decision joins this same closed set and schema.
Notification channels (D41) are a separate typed resource.

### D109 — Host-level application defaults

`GET/PATCH /api/v1/host/settings` exposes `application_defaults`. Factory values
are public egress on, LAN egress off, PocketBase admin UI off, `on-demand`,
300-second idle timeout, 30-second execution timeout, and unlimited storage and
memory. Only a host caller may change them. A successful application creation
snapshots the effective values into that app's `PLATFORM_*` settings; explicit
per-app values supplied at creation remain valid overrides. Later edits affect
only apps created afterwards. Existing rows and their effective settings are
untouched by upgrades. Imports, restores and release promotion keep their
existing policy and override behavior. Public egress still passes the existing
connect-time destination checks; LAN requires both its separate opt-in and
egress, and host-management and cross-app protections are unchanged.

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

### D44 — A worker is told its own directories

A GateMate finding. A stock PocketBase app that serves files from
`pb_public` in a hook (a single-page admin UI with deep links, say) had no
supported way to find that directory: a hard-coded `/pb_public` does not
exist in a worker, and `__hooks + "/../pb_public"` pointed nowhere because the
platform ran the release's hooks from its own composed copy
(`apps/<id>/tmp/hooks`, D36; fixed without app changes by D47). PocketBase itself was given the right path
(`--publicDir`); app code was not.

- In `serve`, the launcher sets four names after clearing the environment
  and applying app variables, alongside `HOME`, `TMPDIR` and `TZ` (D25):
  `PLATFORM_APP_PUBLIC_DIR` (the `--publicDir` value, `<release>/pb_public`),
  `PLATFORM_APP_RELEASE_DIR` (the release directory argument),
  `PLATFORM_APP_DATA_DIR` (the `--dir` value) and `PLATFORM_APP_HOOKS_DIR`
  (the `--hooksDir` in use: the composed copy, or `<release>/pb_hooks` in the
  launcher's 7-argument form). Each is the very string PocketBase receives,
  derived from the launcher's arguments; nothing assumes a fixed layout.
- `provision` runs only the image-owned hook (D6) and sets none of them.
- They are `PLATFORM_` names, so they cannot be spoofed at any layer: the API
  refuses them (`403 reserved_variable` for app keys, `422 reserved_variable`
  for host keys, as for any unknown `PLATFORM_` name, D11), the launcher
  exits 125 if the gateway ever passed one, and inherited values are cleared.
  They are not settings and are not listed by `GET /variables`.
- No sandbox rule changes: the release directory (and so `pb_public`) was
  already readable, and a composed hooks directory already has its own
  read-only rule. Paths are not secrets inside the app's own sandbox.
- Since D47 these are an optional aid only: the stock hooks-relative
  path (`__hooks + "/../pb_public"`) resolves in a worker as under stock
  PocketBase, so a stock bundle needs none of them.

### D47 — Stock directory layout as seen by hooks

A GateMate finding, after D44. The same unmodified GateMate bundle serves
`/admin/` and its staff deep links under stock PocketBase 0.43.1, but under
the platform they answered 404 although the files were present: its hook
serves the staff shell with `$os.dirFS(`${__hooks}/../pb_public`)`, and
`__hooks` was the composed copy `apps/<id>/tmp/hooks`, whose sibling
`pb_public` does not exist. D44's variables only help apps written for the
platform; a stock bundle must run as it is, with no app change, route
special case or platform-specific variable.

- **Stock-shaped worker root.** Each start composes the platform-owned
  directory `apps/<id>/tmp/app/`, laid out as a stock `pocketbase serve`
  deployment with default directories:
  - `pb_hooks/`: the copy of the release's `pb_hooks` plus the image-owned
    discovery hook (D36, unchanged). `--hooksDir`, `__hooks` and
    `PLATFORM_APP_HOOKS_DIR` (D44) are this path.
  - `pb_public`, `pb_migrations`: links to the release's own directories
    (only those the release has); `pb_data`: a link to `apps/<id>/pb_data`.
  From `__hooks`, `../pb_public`, `../pb_migrations` and `../pb_data` are
  the very directories PocketBase serves, migrates and stores.
- **No other change.** `--dir`, `--publicDir`, `--migrationsDir` and the
  other D44 values are the real paths as before; the launcher, its Landlock
  rules and the seccomp filter are unchanged. The gateway creates the links;
  the worker cannot create links (seccomp) and cannot write the root (it has
  only the existing read rule on `pb_hooks`). Landlock judges the resolved
  file, and every link target already had its own rule (release: read;
  `pb_data`: read/write), so a link grants nothing. Removal never follows a
  link. The root is rebuilt when the release version, the image-owned hook
  content or a link target changes; the pre-D47 `tmp/hooks` copy is deleted
  at the next start.
- **Scheduled jobs.** D36/D40 are unchanged: the reporting hook is still a
  file in the composed `pb_hooks`, discovery, wake, fallback and the
  name-collision rule (`unknown`, with the reason) behave as documented. No
  opt-in was needed: monitoring never depended on where `pb_hooks` sits.
- **Compatibility guarantee.** A bundle that runs under stock PocketBase at
  the pinned version (D9), from the standard layout (`pb_hooks`,
  `pb_migrations`, `pb_public` siblings, default `pb_data`), finds the same
  layout relative to `__hooks` in a worker and needs no platform variable.
  Intentional exceptions:
  1. `__hooks` also holds `_platform_cron.pb.js` and `_platform_cron.js`
     (D36); a release that already uses either name runs without discovery.
  2. The worker root itself cannot be listed (no read rule on
     `tmp/app/`); each entry resolves.
  3. The working directory is the worker's private temp directory
     (`tmp/worker/`, D25), not the root: rely on `__hooks` or
     `$app.dataDir()`, not on the current directory.
  4. Image-absolute paths (`/pb_public`, `/pb_data`) do not exist.
  5. The release and `pb_hooks` are read-only; only `pb_data` and the temp
     directory are writable.
  6. Platform policy still applies: the native dashboard and superuser API
     are blocked publicly (D29), egress (D35), memory (D37), the client
     address channel (D43) and the manifest's `pocketbase` must equal the
     pinned version (D9).

*Rationale:* fixing the layout in the platform keeps one bundle for stock
PocketBase and the platform without weakening isolation; links to
directories the worker could already reach were the smallest change that
does it.

## Activation and lifecycle

### D13 — Activation budget, serialisation, idempotence and disconnects

**Per-app serialisation**: one per-app operation lock covers activation,
variable restart, explicit restart, backup, restore and deletion. A second operation
gets `409 operation_in_progress` immediately with the current state. There is
no queue.

**Budget**. The handler waits up to 58 s after validating the request body.
The operation uses these target step budgets.

| Step | Bound |
| --- | --- |
| Preflight: release exists, compatible, required variables, superuser provisioned, free space. No state change. | ≤ 1 s |
| Enter maintenance, persist intent | ≤ 0.5 s |
| Drain ordinary requests; ends early at zero in-flight | ≤ 5 s |
| Stop: close realtime streams, SIGTERM, 3 s grace, SIGKILL, reap | ≤ 4 s |
| Start target, wait for `/api/health` | ≤ 20 s |
| If failed: stop/reap the failed worker | ≤ 4 s |
| If failed and a previous release exists: start previous | ≤ 20 s |
| Persist outcome, leave maintenance, respond | ≤ 2 s |
| **Planned total** | **56.5 s** |

The drain ends as soon as no ordinary requests are in flight. SSE and WebSockets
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
`health: ok`) returns
`200` with `outcome: "unchanged"` and starts nothing. If the active version is
**not healthy** (`health: unknown` or `health: start_failed`),
the same `PUT` performs a full activation of that version as an explicit
retry (no revert target: the "previous" is itself).

### D27 — Activation details

A persisted attempt ties the synchronous request to its eventual outcome
even across disconnects (D13). Read the matching attempt before issuing
another activation. The [activation matrix](state-machine.md#activation-matrix-lifecycle--mode)
governs which workers stay running. D130 covers recovery after an interruption.

### D15 — First activation of a disabled or empty app

- **Empty (undeployed) app**: normal activation without a revert target.
- **Disabled app**: the release is started privately for validation (no
  route, no traffic), then stopped. On success the release becomes active and
  the mode stays `disabled` until `POST /enable` (D79) or `PLATFORM_MODE`.
  Failure is reported like any other.
- Validation always starts a worker, even for dormant on-demand apps; the
  validated worker is then stopped for on-demand apps (it will wake on the
  next request) and kept for always-on apps.

### D14 — Failure outcomes

Report the attempted release, active selection, observed state and both
errors when recovery also fails. The [failure cases](state-machine.md#failure-cases)
distinguish a successful revert, failed revert and first-launch failure.
D129 preserves mode because a launch error conveys no operator intent to disable.
Applied migrations may survive every one of these outcomes.

### D129 — A failed deploy never disables the app (amends D13, D14, D15)

- **Choice: `revert_failed` leaves `PLATFORM_MODE` alone.** The app keeps its previous selection
  with `health: start_failed` and answers `503 app_unavailable`. The D30 cooldown bounds further
  starts, so a persistent disable added nothing, and the next good activation serves at once.
- **`url` in the activation result.** `activated` and `unchanged` carry the primary public URL
  (D72), or `null` for a disabled app. It says where to look; it is not a reachability check.
- **Upgrading.** An app an earlier version disabled this way stays disabled until it is enabled.
- *Rationale:* a caller that read `outcome: activated` could be looking at an app that still
  answered `503 app_disabled`, with no hint in the outcome that another call was needed.

### D130 — Unfinished operations recover in place, and one app never blocks startup (extends D13, D16, D49, D59, D91)

- **Choice: an intent under a free operation lock is recovered by the running gateway.** An
  operation holds its app's lock from before the intent is written until after it is cleared. If
  the outcome cannot be recorded (a failed database write, a panic), the app would otherwise answer
  `503` and refuse every operation until a restart. The maintenance loop checks about every 5 s and
  does what startup does: an interrupted restore puts the previous data, variables, configuration
  and identity back first, then the intent becomes `interrupted`. A failure is retried on every pass.
- **A restore starts clean.** It removes any `.restore-old` and saved state an earlier, committed
  restore left behind before it writes its intent, so recovery can only find its own rollback.
- **Choice: a fault in one app's files or rows keeps that app offline, not the host.**
  - Files that cannot be handed to the app's identity: its starts are refused, and each one tries
    again first. If its directory is open to other users the gateway still refuses to start.
  - A deletion that cannot finish stays `deleting` until the next start.
  - A restore that cannot be rolled back stays in `maintenance` and keeps `.restore-old`, which no
    sweep touches: it is the only copy of the previous data.
- Host-wide faults (the encryption key, the database, the data root, the hostname configuration)
  still stop the start.

### D30 — Lifecycle durability, mode changes, restart, eviction, cooldown

- Modes and timeouts are `PLATFORM_*` settings in the platform DB and are
  durable by construction; `PLATFORM_EXEC_TIMEOUT` (whole seconds, 1–600,
  default 30) is the gateway's deadline for an ordinary response, counted from the moment the request body has been sent (D89) until the answer starts, then between chunks (D121). SSE and upgraded WebSockets are exempt. A timeout does not stop app code (known).
- **Mode change to `disabled`** on an app with a running worker uses the
  operation lock, then persists the setting, enters `maintenance` (intent
  `kind: "mode"`), drains ordinary requests for ≤ 5 s (D13), stops the
  worker (realtime streams close) and leaves maintenance. A crash in between is
  recovered as `interrupted` with the setting committed (the worker is
  gone). The reconciler never stops a worker while the app's operation lock is
  held. Other mode changes start or stop nothing by themselves.
  `restart.outcome` is `stopped` when a worker was drained and stopped.
- **`POST /apps/{id}/restart`** (host or Deploy on this app, D64): `409 operation_in_progress`
  when busy, `409 app_undeployed` when no release is active. Intent
  `kind: "restart"`, drain ≤ 5 s, stop, start the active release (≤ 20 s),
  total ≤ 60 s. `always-on` keeps the new worker; `on-demand` and `disabled`
  validate and stop it again. A failed start answers `422 restart_failed`
  (`health: start_failed`, mode and code unchanged, no revert) with `errors`.
  An explicit restart clears the cooldown.
- **Requests racing maintenance.** A request that passed the route check
  just before an operation began, or while an activation ran, is refused by
  that operation and answers like the maintenance window it hit (`503` +
  `Retry-After: 5`), even if the activation has already replaced the route
  and returned to `deployed` before the request's own start check finished.
  It never answers the un-retryable `503 app_unavailable` start failure for
  what was a maintenance refusal, so every 503 during an activation carries
  `Retry-After`.
- **Eviction.** A wake that finds the host cap full evicts one worker when
  the app is `on-demand`, `deployed`, `running`, not holding an operation
  lock, has no ordinary request in flight, and was last active at
  least 1 s ago (60 s with open streams, D91). The least recently used wins. Always-on, disabled,
  transitioning (starting/stopping/maintenance) and scheduled (D36: a due
  window or a running job with scheduled sleep on, or a known schedule or
  the fallback kept awake with it off) apps are never candidates. Scheduled
  protection is judged live from the active release's recorded discovery
  (`cron_plan`) at selection and again under the slot lock, not from the
  reconciler tick's cached flag, so it applies as soon as a schedule is
  known, including one loaded at startup. Candidates are examined with `try_lock` only
  (no lock-order wait), and the worker is stopped under its slot lock after
  re-checking idleness, so a request cannot be in flight on an evicted
  generation. The freed slot goes to the waker. No candidate → `503
  capacity`, no queue.
- **Cooldown** (replaces the fixed 5 s always-on backoff). Per app:
  consecutive failures *n* (a failed start, or a worker that exits on its own
  with a status code < 60 s after it started) set a delay
  `min(5 s · 2^(n−1), 300 s)`. During it, no start is attempted: wakes answer
  `503 app_unavailable` with `Retry-After` set to the remaining seconds; the
  always-on reconciler waits. A worker killed by a *signal* (SIGKILL, an OOM
  kill, the sandbox) before it was stable was never observed to fail a start,
  and the request it died under is owed a respawn, so it is re-tried once
  without cooling down. If the respawn fails to start or another worker
  dies before becoming stable, that failure counts toward the cooldown. The
  `app.crashed` entry carries `signal` and `uptime_seconds` so this is
  auditable. A worker that stays up ≥ 60 s, or any explicit restart,
  activation or variable restart, clears the cooldown. Cooldown starts and
  clears are lifecycle log entries (`app.cooldown_started`).
- Worker stops always say why in the lifecycle log, and starts now do too:
  `fields.reason` names the initiator of the actual transition (D55). A
  worker that exits on its own is `app.crashed` with `reason: crashed`,
  never a graceful `app.worker_stopped`.

### D53 — Route-level start and stop are transient runtime actions

- **Choice**: `POST /api/v1/apps/{id}/start` and `POST /api/v1/apps/{id}/stop`
  act on the **running** state of an app and nothing else. Neither writes a
  variable, a mode, a route or any field other than the outcome of a start
  attempt (`health`), which already records exactly that. Start runs the same
  path as the first ordinary request — capacity reservation and idle eviction,
  cooldown, readiness, `active_version` and D49 isolation are unchanged — but
  with no request to proxy; a worker that is already running is left running,
  not restarted. Stop drains ordinary requests for at most 5 s and stops the
  worker. From the next instant the app is governed by its ordinary rules:
  an `on-demand` app still idle-stops after `PLATFORM_IDLE_TIMEOUT`, a running
  job and D36 schedules protect it exactly as before, and the next ordinary
  request wakes it. Start on a `disabled` app or one with no active release is
  `409 app_not_startable`.
- **Why a separate operation and not `PLATFORM_MODE`**: the mode is *policy*
  (`always-on`, `on-demand`, `disabled`) and is persisted, so using it as the
  button silently converted "start now" into "pin this app to always-on for
  good" — the mode a later deploy or operator never revisits. A transient
  action has to be transient in the contract too, and refusing to touch the
  mode is the only way the state machine stays honest: no transition row, no
  `maintenance` intent, no `restart.outcome` entry.
- **Always-on recovery**. A missing worker can mean a crash or an intentional
  Stop. Record the latter in memory, including between recovery attempts.
  The reconciler skips automatic starts for that app until a successful
  launch, mode change or gateway restart. This preserves crash recovery,
  capacity retries and cooldown for all other always-on workers. Jobs in
  a manually stopped always-on app can be missed. D36 on-demand scheduling
  is unchanged.
- **`409 app_not_startable` is not `422`**: nothing about the request is
  wrong, the app's own state forbids the action, which is what `Conflict`
  already means for `app_undeployed` and `operation_in_progress`.
- **What this is not**: it is not a policy override and not a scheduler. It
  does not pin, does not queue, does not start at a later time, and cannot be
  used to bypass the host worker cap — a start that finds no free slot answers
  `503 capacity`, the same as a wake.
- *Rationale*: operators need to start and stop an app for a moment, and the
  platform already knows how to do both correctly; exposing those two existing
  paths as themselves keeps the persisted policy out of a momentary action.

### D55 — Lifecycle reasons name the initiator of the transition

- **Choice**: logging only. `app.worker_started`, `app.worker_stopped`,
  `app.start_failed`, `app.crashed`, `app.evicted`, `app.restarted` and
  `app.resource_limit_exceeded` carry `fields.reason`, a short stable token
  naming who initiated that transition, and the human-readable message names
  it too (a start reads `worker started on release <v> (<reason>)`, mirroring
  `worker stopped (<reason>)`). Event names are unchanged and the field is
  additive, so existing consumers keep working. Exactly one entry is logged
  per actual transition: a start that finds a worker already running, a stop
  of an already-stopped app, and a wake refused by cooldown/capacity before
  any launch log nothing as a start or stop. Nothing about lifecycle
  behaviour, timing, retries, redaction, retention or notifications changes.
- **Start reasons** (fixed by the caller that owns the transition):
  `request` (an incoming routed request woke the app), `request_recovery`
  (the same request respawned the worker after its first attempt could not
  connect), `cron_wake` (the reconciler's scheduled-job wake window, D36
  with scheduled sleep on), `cron_keep_awake` (the reconciler keeping a
  scheduled app awake, D36 with sleep off or the fallback), `always_on`
  (the always-on reconciler — this is also the reason a boot-time start
  carries, since the first reconcile pass is that same path, not a separate
  boot action), `start_now` (the transient start operation, D53), `restart`
  (the explicit restart operation), `activation` (an activation launching
  its target release), `rollback` (an activation relaunching the previous
  release after the target failed), `settings_restart` (a variable or
  runtime-setting change restarting a running worker, D11),
  `backup_restore` (the relaunch after a scheduled or pre-activation backup,
  D59) and `data_restore` (the validation start of a restored data pair before
  it is kept, D59).
- **Stop reasons** keep their existing values: `idle`, `scheduled`,
  `evicted`, `stop_now`, `restart`, `activation`, `backup`,
  `restore`, `deleted`,
  `shutdown`, `mode_disabled`, `not_routable`, `pocketbase_identity`,
  `superuser_provisioning`, `memory_limit`, `storage_limit`. Three
  refinements make the recorded initiator the true one: a
  settings-triggered restart now stops (and starts) as `settings_restart`
  instead of sharing `restart` with the explicit operation; an activation's
  rollback validation stop is `rollback` instead of `activation`; and an
  explicit restart's validation stop is `restart` instead of `activation`.
- **`scheduled` does not claim a job finished.** It means only: this worker
  was started for a due minute (`cron_wake`), that minute's window has
  ended, and no job marker is running — the conditions under which D36
  closes the worker. No specific job is attributed to a worker start or
  stop. A request that reaches the worker in the meantime makes
  it an ordinary worker, which then closes on `idle`, not `scheduled`.
- **Crashes stay crashes.** A worker that exits on its own logs
  `app.crashed` with `reason: crashed` and the existing `status`/`signal`/
  `uptime_seconds` cause fields, and is never rewritten as a graceful
  `app.worker_stopped`. A failed start logs `app.start_failed` with the
  same reason the successful start would have carried, plus its `stage`.
- **UI versus API is not distinguished.** The dashboard and an API client
  call the same management endpoints with the same host credential; nothing
  reliably separates them (a user-agent or referer guess would be forgeable
  noise), so both are the operator reasons above (`start_now`/`stop_now`,
  `restart`). If a future caller needs attribution, it must be added as an
  authenticated fact at that endpoint, not inferred.
- **Reason values are literals, never caller or worker text.** They are
  fixed tokens chosen by platform code (the `StartReason` enum; the stop
  tokens above), so they need no redaction and cannot smuggle secrets into
  the retained log. Two pre-existing exceptions keep their documented
  meaning: `app.egress_broker_failed`'s `reason` is the broker's
  non-secret failure text (D39) and `app.cron_wake_failed`'s `reason` is
  the start error (D36); neither is an initiator token.
- *Rationale*: "worker stopped (idle)" told an operator how a worker left
  but starts said nothing, so the log could not answer the first question
  anyone asks of it — why did this start, and why did that stop? Naming the
  initiator at the one place each transition is logged answers it without
  a second log system, and fixing the token at the owning caller keeps the
  answer true under races: whichever path actually starts or stops the
  worker is the one whose reason is recorded, once, for that generation.

### D118 — Worker startup time in the lifecycle log (extends D55)

- **Choice**: `app.worker_started` records how long the start took. The
  measure runs from the start of the launch (after the capacity slot is taken)
  to readiness, the same point the worker is stamped ready (D40). It is
  `fields.startup_ms` (integer milliseconds, additive) and the message reads
  `worker started on release <v> (<reason>) in <n> ms`. The clock is monotonic
  and is not persisted.
- **Scope**: logging only. Failed starts, restarts and stops carry no new
  field. Nothing about lifecycle behaviour, timing, retries, redaction,
  retention or notifications changes. Notification text may now include the
  duration because it reuses the message.
- **Contract**: the `GET /api/v1/apps/{id}/logs` description names the field
  (the paragraph previously ended mid-sentence and is completed here).

### D54 — No worker cap unless the operator configures one

- **Choice**: `max_active_workers` is unset by default. An absent stored
  setting means **no platform-imposed worker-count limit** (reported as
  `null` in `HostSettings` and `HostStatus`). An explicitly configured value (1–256) is
  persisted exactly as before and keeps the existing admission behaviour:
  idle eviction under D30, else `503 capacity`. Patching
  `max_active_workers` to `null` unsets the cap again. There is no
  environment variable for this setting; the host-settings API (and the
  dashboard page backed by it) is the only way to set or unset it, and the
  value applies live without a restart.
- **Unbounded is not unresourced**: with no cap, container and host
  resources (memory, CPU, PID limits, per-app reactive limits) are what
  constrain how many workers can run. Conversely, a configured cap that
  stays saturated can make a scheduled wake miss its minute under D36;
  missed runs are not replayed. Cron cadence, the scheduled-sleep
  defaults and eviction eligibility are unchanged. The `limits` table
  labels `max_active_workers` `hard` only while a cap is configured.
- *Rationale*: a cap the operator never asked for silently refusing the
  eleventh app is worse than a host that runs until its real resources say
  no; operators who want admission control can still set one explicitly.

### D124 — A suggested worker cap (amends D54)

- `GET /host/status` returns `suggested_max_active_workers`: the smaller of the container's
  memory limit and the machine's memory, less 512 MiB for the gateway, divided by 256 MiB, between
  1 and 256. The dashboard shows it beside **Max apps running**.
- It is advice. There is still no cap unless the operator sets one.
- `memory_total_bytes` reports that same memory figure; the dashboard uses it as the top of the
  memory limit slider.

### D16 — Deletion

`DELETE /api/v1/apps/{id}?confirm={id}`. `confirm` must equal the path ID
byte-for-byte, else `422 confirmation_mismatch`. Host keys only. Sequence:

1. Take the per-app lock; mark the row `deleting` (routes answer 404 from now
   on; the state survives a crash).
2. Stop and reap the worker.
3. Atomically rename `apps/<id>` to `apps/.deleted-<id>-<unix-ts>` and
   sync the parent directory so the cleanup survives a crash.
4. Remove the app's local backup archives. Delete keys, variables, release
   rows and the app row in one database transaction. If archive cleanup
   fails, report `backup_archives` among the remaining items even when
   the database transaction succeeds. The startup sweep retries cleanup.
5. Remove the renamed directory recursively.

A failure after step 1 returns `500 deletion_incomplete` listing what remains.
On start, the platform resumes any `deleting` row and removes leftover
`.deleted-*` directories, logging each. A disabled app is not a deleted app.

## Traffic, storage and resource limits

### D121 — Request, download and file limits sized for real traffic (amends D23, D30, D33, D89, D90, D91)

- **Request slots.** An app may have 128 ordinary requests in flight and the gateway 1,024
  (one eighth of its open-file limit when that is lower, at least 128). They were 16 and 128,
  carried over from the first proxy prototype and never measured: one page that loads twenty
  files at once could be refused. A request that finds no free slot waits up to 5 s for both,
  its app's slot first so a queue for one app never holds gateway slots, and is then
  `503 capacity`. Every app-host `503 capacity` carries `Retry-After: 5`.
- **GET and HEAD bodies** are bounded at 64 KiB instead of 8 MiB, because up to 1,024 can now be
  held at once.
- **Downloads.** `PLATFORM_EXEC_TIMEOUT` is the time an app has to start answering, and then the
  longest it may pause between two chunks. It used to bound the whole response, so any
  download longer than 30 s was cut off. A client that leaves data unread for 120 s, or that
  over the whole download keeps the gateway waiting for more than 120 s plus the size at
  32 KiB/s, is cut off, so a stalled client cannot hold a worker for ever. Time spent waiting for
  the app does not count against the client. A cut-off response ends with a connection error,
  never as if it were complete. Realtime streams have none of these bounds, as before.
- **Files.** `RLIMIT_FSIZE` is 64 GiB instead of 2 GiB. A `data.db` that reached the old cap
  killed its healthy worker on the next write. The storage allowance stays the budget.
- **Descriptors.** A worker may have 1,024 open files instead of 512: 128 requests, 128 realtime
  streams and PocketBase's own SQLite connections no longer fit in 512.

### D89 — App traffic: realtime streams free their request slots; request bodies stream (amends D23, D30)

- **Streams.** A response that turns out to be a stream (`text/event-stream`, PocketBase realtime)
  gives its request slots back as soon as its headers arrive and takes a stream slot instead: 128 per
  app, and for the gateway `min(512, (nofile - 256) / 2)`, at least 16 (D91). With none free it is
  `503 capacity`. It still counts as in flight for idle shutdown. Request slots are D121's.
- **Request bodies.** A declared `Content-Length` above `request_body_max_bytes` (D90) is
  `413 payload_too_large` before a worker is woken. GET and HEAD bodies are read first, within 30 s,
  because only a bodyless GET or HEAD is ever retried. Every other body is forwarded as it
  arrives: past the limit it is cut off with `413`, after 30 s without data with
  `408 request_timeout`, and it is due by 120 s plus its size at 32 KiB/s (D91).
- **Response deadline.** `PLATFORM_EXEC_TIMEOUT` starts once the body has been sent, so a long
  upload does not eat into the app's time to answer. What it bounds after that is D121's.

### D90 — The largest app request body is a host setting (amends D89, D23)

- **Setting.** `request_body_max_bytes` in host settings (`GET/PATCH /api/v1/host/settings`,
  and the dashboard Host page as MiB). Default 128 MiB (134217728 bytes); accepted range
  1 MiB to 1 GiB, `422 validation_failed` outside it. Stored as a `host_settings` row; an
  absent row means the default, so an existing install needs no migration. It applies live:
  `reload_routes` mirrors it into the gateway, as with the storage floor (D32).
- **Scope.** Every app request body except GET and HEAD. A declared `Content-Length` over the
  limit is `413 payload_too_large` before a worker is woken; a streamed body that passes it is
  cut off and answered `413`. A body that stalls for 30 s is `408` (D89).
- **GET and HEAD.** Their bodies are held in memory, so they keep a fixed 64 KiB bound whatever
  the setting says (D121). Real GET requests have no body.

### D145 — App WebSockets (amends D68, D91 and D121)

The only supported upgrade is an HTTP/1.1 WebSocket GET on an app host.
The gateway checks the version 13 handshake and the worker's accept value,
then relays bytes with bounded buffers. The app authenticates the connection,
checks Origin and negotiates protocols and extensions. Management accepts no
upgrades. No new permission, listener or app setting is needed.

A successful handshake exchanges request slots for the same app and host
stream slots as SSE. The existing `sse_streams` field counts both. Worker
shutdown ends the connection, including when a peer has stopped reading.

### D32 — Storage accounting, allowance and the free-space floor

- `storage_bytes` for an app: `data` = `pb_data/` + `tmp/` (the worker's
  writable areas), `releases` = `releases/`, `logs` = `logs/`; sum of regular
  file sizes, symlinks not followed. App lists and detail reads use the latest complete
  measurement. The gateway loads it from SQLite on startup and staggers fresh
  scans. Apps with an allowance are sampled every 60 seconds for enforcement.
  Unlimited apps are sampled hourly. Deployment, restore, app import and release
  deletion queue a refresh on the next sampling tick. Changing an allowance
  measures usage immediately. Upload checks still measure current usage.
- `PLATFORM_STORAGE_ALLOWANCE`: whole bytes (≥ 1 MiB) or `unlimited`
  (default). It bounds `data + releases + logs`.
  - **Hard where the platform writes:** a release upload is refused with
    `507 storage_allowance_exceeded` when the current total plus the
    archive and declared extracted size exceeds it (details give the numbers).
  - **Reactive where the app writes:** the sampler logs
    `app.storage_allowance_exceeded` (warn, at most once per 10 min) and the
    app's `resources.storage_over_allowance` is true. Nothing is terminated
    and wakes are not blocked (blocking would stop the owner from cleaning
    up). A *running* worker over its allowance is terminated (D37); a
    dormant app is still only flagged.
  - Activation writes nothing new and is not blocked by the allowance.
- `storage_floor_bytes` (host setting, default 256 MiB, 0 allowed) replaces
  the fixed constant. Uploads need `free ≥ floor + archive + declared
  extracted size + 4 KiB per entry` (staging and decompression headroom);
  activation needs `free ≥ floor`. `507 insufficient_storage` otherwise.
  Reserve estimates across the host during release extraction, portable
  copies, ZIP creation and unpacking. Streaming import reserves each write.
  Concurrent admission can be conservative while earlier writes finish.
  Outside writers and live app writes remain reactive. Refuse release
  uploads with `500 internal` if configured usage cannot be measured.
  Four host-wide release uploads may buffer and process bodies, then
  `503 capacity` applies until a slot frees.
  Wakes are not blocked by the floor. `GET /host/status` reports free, total
  and the floor.

### D33 — Hard versus reactive limits, and `RLIMIT_FSIZE`

| Limit | Kind | Notes |
| --- | --- | --- |
| `max_active_workers` | hard (admission) | eviction, else `503 capacity` |
| per-app 128 / global 1,024 concurrent requests (D121) | hard (admission) | waits up to 5 s, then `503 capacity` |
| `PLATFORM_EXEC_TIMEOUT` | hard at the gateway | until the answer starts, then between chunks (D121); does not stop app code |
| open files 1,024 (D121) | hard (kernel `RLIMIT_NOFILE`) | per process |
| threads 256 (D131) | hard (kernel `RLIMIT_NPROC`) | per app uid |
| single file 64 GiB (D121) | hard (kernel `RLIMIT_FSIZE`) | backstop, not a quota |
| storage allowance | hard for uploads; **reactive** for app writes | D32 |
| free-space floor | hard for upload/activation; **reactive** warning otherwise | D32 |
| memory | **reactive** (D37) | `PLATFORM_MEMORY_LIMIT`: sampled RSS → terminate + cooldown; kernel `RLIMIT_DATA` backstop |
| OOM preference | kernel `oom_score_adj` 800 | biases victim selection toward workers |
| CPU | observed only | `cpu_percent`, a 30 s moving average (D155); no limit; `GOMAXPROCS=2` |

- `RLIMIT_FSIZE` is 64 GiB (D121). It only stops a runaway single file: a worker that
  passes it is killed with SIGXFSZ. The per-app allowance is the budget.
- Sampling framework: one loop (the reconciler tick) samples RSS and CPU of
  running workers from `/proc/<pid>` (the launcher `exec`s PocketBase).
  The target intervals are 2 s for RSS/CPU and 60 s for storage. A *hard* limit
  rejects at admission; a *reactive* limit only logs, flags and (D37)
  terminates, always behind the D30 cooldown. Nothing here is called a
  quota.
- No metrics history: only the latest sample is kept. `cpu_percent` is the latest
  smoothed value, not a stored series (D155).

### D155 — The reported CPU is a moving average (amends D33)

- `cpu_percent` is the worker's CPU use as a time-weighted moving average over the
  recent samples (half-life 30 s, `CPU_AVERAGE_HALF_LIFE`), never a single 2 s
  window: an app that handles a request every few seconds shows a steady number
  instead of flickering between idle and busy. Each sample's weight follows from
  its own elapsed time, so a late tick is not over-weighted.
- The first sample after a start is the reported value until a second one exists
  (a worker only just started has no average yet); a worker that stops clears the
  average, so the next start begins fresh. The value is still the latest sample
  only: nothing is persisted (D33).
- 100 percent is still one logical core. The dashboard says the reading is an
  average over about 30 s in the CPU column hint and the resources gauge note.

### D37 — Resource controls in ordinary Docker

- **Checked and unavailable without privileges:** cgroup v2 is mounted
  read-only in an ordinary container (no delegation), so no per-worker hard
  memory, CPU or I/O limit; no disk quota (needs project quotas or
  `CAP_SYS_ADMIN`). `RLIMIT_CPU` kills rather than throttles and is not used.
  Nothing here is called a quota.
- **Memory (`PLATFORM_MEMORY_LIMIT`,** bytes from 64 MiB to 1 TiB or
  `unlimited`, default; host keys; a change restarts a running worker
  once):
  - reactive: RSS sampling targets 2 s. When a breach is detected and the
    worker is available for enforcement, it is killed
    (`app.resource_limit_exceeded`, `resource: memory`) and the D30
    cooldown starts. A wake is allowed after the cooldown; always-on waits
    for it too; nothing is disabled.
  - kernel backstop: `RLIMIT_DATA` at the limit + 256 MiB caps the worker's
    data segment and relevant writable private allocations. RSS and total
    container memory can still exceed the configured threshold. Go reports a
    refused allocation as `out of memory` and exits. That exit is logged as the same event and
    always counts toward the cooldown.
  - `GOMEMLIMIT` is set to 90 % of the limit so Go's collector works to stay
    below it (a target, not enforcement).
- **OOM preference:** every worker sets `oom_score_adj` to 800, which biases
  kernel OOM victim selection toward workers. A worker's OOM death follows
  D30 (one immediate retry for an unstable signal death, then cooldown).
- **Storage:** the allowance (D32) stays hard at upload. A *running* worker
  whose sampled storage exceeds it is terminated
  (`resource: storage`) behind the cooldown; a dormant app is only flagged,
  so the owner can still wake it to clean up. Storage enforcement samples
  target 60 s on their own timer, with staggered checks in the reconciler;
  display refreshes (`GET /apps/{id}`) and upload-preflight observations
  refresh the reported value but never defer that timer.
  The free-space floor is checked before an upload writes anything (the body is held in memory,
  ≤ 64 MiB, and extraction is admitted with declared sizes and headroom) and
  before activation; import applies the same check.
- **CPU:** observed only (`cpu_percent`, a moving average per D155); `GOMAXPROCS=2` bounds Go's
  parallelism. Disclosed as unsupported.
- D49 requires ABI 6 or newer whenever the Landlock layer is selected.

### D91 — Production-readiness audit fixes (amends D30, D31, D59, D89)

Found by the 2026-12-15 audit of `c6a83ae`; each item closes one finding.

- **Open-file limit and realtime streams (amends D89).** The gateway raises its soft
  `RLIMIT_NOFILE` to the hard limit at startup (a container inherits the daemon's soft limit,
  often 1024), and streams take the slots D89 describes. Before, nothing bounded streams, and about 500 anonymous
  `GET /api/realtime` connections could exhaust the gateway's descriptors and stop every app
  and the management API.
- **Streamed bodies (amends D89).** Besides the 30 s idle bound, a streamed request body is due
  by 120 s plus its size at 32 KiB/s; past that it is cut off with `408 request_timeout`. A
  trickle of one byte every 29 s no longer holds request slots for ever.
- **Eviction (amends D30).** A worker whose only in-flight requests are realtime streams counts as
  idle for eviction 60 s after its last ordinary request (an ordinary request in flight still
  protects it). Evicting ends its streams; clients reconnect. Before, one stream per app pinned
  the whole `max_active_workers` cap. Idle shutdown is unchanged: an app with an open stream
  never idle-stops.
- **Trees deeper than `PATH_MAX`.** Storage measurement and tree removal walk by directory
  descriptor, one open at a time (`src/fdtree.rs`), so a tree app code nested past `PATH_MAX`
  is still counted and still removed. A storage measurement that fails is logged, not silent.
- **Startup sweeps.** A leftover that cannot be removed (`.deleted-*`, staging, release debris,
  backup strays) is logged and skipped instead of aborting startup for every app.
- **Backups (amends D59).** `app.backup_failed` (kind `backup_failed`, D134) reports a
  backup that failed and a scheduled backup that was skipped; fields are `trigger`, `outcome`
  (`failed` or `skipped`) and `release`. A schedule run that skipped any app records `skipped`,
  not `ok`.
- **Archive database check.** `PRAGMA integrity_check` of a restored or imported `data.db` runs
  in a child as an app identity (the app's own for a restore; the reserved last identity,
  `SCRATCH_ID` 59999, never given to an app, for an import) through the launcher's `native-log`
  mode, not in the gateway. Without per-app identities the gateway checks it itself.
- **Cookies (amends D29).** App responses lose the `Domain` attribute of every `Set-Cookie`:
  all app hostnames share one base domain, so a `Domain` cookie would reach sibling apps. Apps
  that need a cookie shared across hostnames must not rely on it.

### D131 — Each app is held to 256 threads (extends D33)

- **Before:** the container's `pids_limit` (512) was the only bound on threads. One app that kept
  opening blocking threads could use them all, and then no other app, nor the gateway, could start one.
- **Now:** the launcher sets `RLIMIT_NPROC` to 256 for every process it starts. The kernel counts
  threads by uid, and each app has its own (D49), so the count is the app's. The Compose
  `pids_limit` default is 2,048.
- **Two installations on one machine.** The kernel counts a uid across all containers, so apps with
  the same uid in two installations share one limit, and one can stop the other. A new installation
  therefore starts its uids at a random point in the first 10,000 of the range. An installation from
  before this keeps its uids, which start at 30000: run two of those on separate machines.
- **The number:** an app serves at most 128 requests at once (D121). With all 128 blocked in a
  system call at the same moment, a stock worker uses about 140 threads.
- **At the limit** Go cannot start a thread and stops the worker. That is an ordinary crash: the
  D30 cooldown applies and other apps keep serving.

## Scheduled jobs

### D36 — Scheduled jobs and sleep policy

PocketBase owns execution. Default to keeping an on-demand worker with
known jobs awake so cold-start latency cannot routinely cost a run. The
host can opt into best-effort sleep between runs (`scheduled_jobs_may_sleep`).
This takes effect on reconciliation without rewriting app mode. Workers
without jobs can sleep normally. Disabled apps stay disabled.

When sleep is allowed, wake before the next known due minute. A wake solely
for a job can end after the job and due window have finished. Ordinary
requests restore normal idle behaviour. Capacity, cooldown and explicit
stops still apply. D140 covers changing registrations, D141 timezone fallback
and D40 the report-only monitor. Discovery cannot infer dynamically assembled
timezone changes or custom ticker intervals. Use always-on for critical jobs.
Missed executions are never replayed.

### D140 — Scheduled-job discovery follows the current registrations; workers read tzdata (amends D36)

- **Current jobs, not startup jobs.** The discovered jobs, the status and the
  planned wake come from what the worker has registered now. A removed or
  replaced startup job is forgotten, so it causes no wake.
- **A runtime job holds the app only while registered.** A job (id and
  expression) that was not in this worker's first report keeps the app awake,
  because the platform cannot know a cold start would register it and will not
  lose it. Removing it releases the app; a later worker that registers it at
  startup plans wakes for it. Nothing about an earlier worker is sticky. An app
  that adds or changes a schedule at runtime and keeps it therefore stays awake
  until its next start (a restart is enough when it registers at boot).
- **Every app job is run-marked**, including ones added or replaced after
  startup, so a job that is running keeps its worker.
- **A last look before an idle stop.** The gateway requests the worker's
  `/api/health` (1 s limit), which publishes the current registrations, then
  judges the policy again.
- **Named timezones.** The Landlock policy grants workers read-only access to
  `/usr/share/zoneinfo` (the image's public tzdata) and nothing else new, for
  stock and custom binaries alike. A release that moves the cron ticker to
  another zone is covered by D141.
- **Limits.** A job registered only by a request is gone after any restart, as
  under stock PocketBase; register needed jobs in `onBootstrap` from stored
  data. A job registered by a timer or goroutine in the instant after the
  last look can be missed, as can the removal of a job by one request in the
  microseconds while another is wrapping that same newly added job (the job
  would be re-added until removed again). No catch-up of missed runs, and a
  run cut off by a stop or restart is not replayed by the platform.

### D141 — A cron timezone is never slept through (amends D36, D140)

- **The zone cannot be read.** PocketBase has
  `$app.cron().setTimezone(new Timezone(name))` and no way to read the zone
  back, so the platform, which plans wakes in UTC, cannot follow it.
- **Kept awake instead.** A release whose `pb_hooks` or `pb_migrations`
  contain the text `setTimezone` is `always-on-fallback`, with the reason,
  while it has app jobs, under both values of `scheduled_jobs_may_sleep`.
  PocketBase then runs the jobs in its own zone, daylight saving included.
  With no app job it is `none` and sleeps as usual. Releases without the text
  are planned in UTC as before. Schedules an older gateway stored are judged
  again at startup.
- **Deliberately coarse.** It is a text search, not parsing: a comment, or
  `setTimezone` with `UTC`, keeps the app awake too, and an unreadable
  directory counts as a match. Leave the call out to let a UTC app sleep.
- **Not detected.** A method name assembled at run time, or code evaluated
  from data. Use `always-on` for that. `setInterval` on the cron scheduler is
  not detected either (D36 bounds).
- **Daylight saving is PocketBase's.** Its ticker matches the local wall
  clock of each real minute, so a time skipped in spring does not run that
  day and a time repeated in autumn runs twice. Nothing is replayed.

### D40 — Scheduled-wake monitor

Report readiness separately from evidence of execution. The latest due
minute, readiness lead time, late or missed wake and observed job runs are
reported in `resources.scheduled_jobs.last_wake` and logs. The monitor
cannot start or stop an app, pin it awake or replay work (D36).

## Isolation and outbound network

### D49 — Portable application isolation

A worker and its provisioning step use a persistent app UID and matching
GID, without supplementary groups or usable capabilities. Schema 7 assigns
existing apps in creation order (ID breaks ties). The unique counter
allocates 30000–59999 before provisioning and never recycles a reservation,
including after failure or deletion. Exhaustion or a malformed stored counter
stops new allocations. Creation and import check for known ID and hostname
conflicts before reserving an identity and check again at publication.
Back up the entire stopped data tree before upgrading. See
[production](isolation.md#isolation) for recovery.

The gateway starts as root and switches to 10001 before creating runtime
threads. CHOWN transfers data, DAC_OVERRIDE permits backup and removal,
KILL stops workers and SETUID/SETGID assign identities. SETPCAP and FOWNER
end at bootstrap. Retaining FOWNER would confer unnecessary permission
to change other users' modes. The supervisor takes ownership before
normalizing a directory and hands it back last. Traversal uses no-follow
directory handles. App roots are group-searchable by that app alone.
Releases and composed hooks remain gateway-owned.

Seccomp and the bind broker are required in every mode. Each broker thread
takes its worker's filesystem UID and GID for proc access instead of adding
SYS_PTRACE. For explicit binds it supplies a new TCP socket bound to the
assigned IPv4 loopback address and port. D35 governs outbound connects.
Provisioning cannot bind, listen or connect. D39 readiness includes the
broker even with egress off. Losing it after readiness prevents further
brokered operations. Only outbound-enabled workers report degraded egress.

A shared UID with optional Landlock would lose file isolation on hosts
without Landlock. Per-app containers require an external runtime. Chroot
would require SYS_CHROOT and provisioning binaries, devices, CA roots and
resolver configuration inside each jail. Its added concealment of image
and process metadata does not justify that complexity for trusted app code.
A per-worker mount namespace would close the shared `/dev/shm` tmpfs, but
`mount` needs CAP_SYS_ADMIN in the launcher after bootstrap, where every
capability has been shed; the platform uses no `/dev/shm` path itself, so
the exposure is documented instead of paid for with that capability (D52
records why the cheaper alternative of rewriting the mode from the bootstrap
was rejected).
See [I7 and residual exposure](threat-model.md) and the mode matrix in
[production](isolation.md#isolation). Those layers were
inspected directly on a host without Landlock, where they carried isolation
alone and no cross-app breach was found; the exposure that remains there is
unchanged. See [deep inspection without
Landlock](threat-model.md#deep-inspection-without-landlock). Landlock is still
the layer that hides what UID separation cannot.

### D38 — Capability matrix

Served as `capabilities` and `limits` in `GET /api/v1/host/status`.

| Capability | Mode | Enforcement | Constraints | Failure behaviour |
| --- | --- | --- | --- | --- |
| Egress `off` | hard | seccomp denies connect and permits TCP sockets only | none | every connect `EACCES` |
| Egress `on` (default for new apps, D109) | public-only (fallback) | seccomp user-notification broker in the gateway; gateway-made connects injected with `ADDFD` | kernel ≥ 5.14 (ADDFD send), 5.19 (wait-killable); Docker default seccomp allows `seccomp`/`ioctl`; gateway is the worker's parent (Yama ptrace scope ≤ 1) | setup failure → start fails (exit 125); broker ready signal required within the start deadline (D39); gateway gone → worker gone |
| Cron wake (host setting `scheduled_jobs_may_sleep`, default off) | kept-awake (default) / best effort (setting on) | discovery from the running worker; setting off: known schedules kept awake; setting on: reconciler wake window | UTC; startup registrations; PocketBase ≥ hook API of 0.40.6 | dynamic/changed jobs → always-on fallback in both states; unknown discovery is not pinned (use explicit always-on); start failure logged; no catch-up, no replay; D40 report-only late/missed monitor |
| Memory limit | reactive | RSS sample target 2 s → kill + cooldown; `RLIMIT_DATA` backstop; `GOMEMLIMIT` | no cgroup delegation | breach → terminate, cooldown, wake later |
| OOM preference | kernel bias | `oom_score_adj` 800 | victim selection is kernel-controlled | favours killing a worker |
| Storage allowance | hard at upload, reactive otherwise | sample target 60 s → kill running worker + cooldown | no quotas | breach → terminate, flag |
| CPU | unsupported | observed; `GOMAXPROCS=2` | no cgroup delegation | — |
| Isolation (D49) | auto, standard or strict | app identities, seccomp and broker | strict requires Landlock ABI ≥ 6 | required setup failure refuses startup |

Tested kernel: Linux `6.12.118+deb13-amd64` (Landlock ABI 6), Docker 29.10.1
default seccomp profile, read-only root filesystem, no-new-privileges
and the D49 Compose capabilities.

### D52 — `/dev/shm` stays shared without Landlock; the bootstrap rewrite was rejected

- **Choice**: the platform does not change `/dev/shm`. It is one directory in
  the container, mounted by the runtime as a root-owned tmpfs at mode `1777`,
  and every app identity can create and read entries in it. The exposure is
  documented as a residual risk ([threat model](threat-model.md#residual-exposure),
  [production](isolation.md#devshm-isolation)) and app code must keep
  secrets and inter-app signals out of it. Landlock, when active, already
  denies workers `/dev/shm` by omission.
- **Rejected alternative**: rewriting it to `0700` from the root bootstrap
  that already initializes `./data`. It was implemented, tested and then
  withdrawn: the platform cannot establish, from inside the container with
  the supported runtime contract, that the directory it would rewrite is the
  runtime's own private one rather than a host directory shared with other
  containers. Docker's `/dev/shm` is a separate tmpfs mount from `/dev` (a
  different device number), so "same filesystem as the container's `/dev`" —
  the only check available through a directory handle — rejects the normal
  case; and the checks that do accept it (a tmpfs, a mount, "a runtime made
  it") also accept a `volumes: /dev/shm:/dev/shm` bind, because a bind shares
  its source's device number and a host tmpfs is a tmpfs as well. Accepting
  `1777` as-is is equally unavailable: that mode is the exposure, not a
  protection to preserve. There is therefore no rule that is both verifiable
  here and correct, and guessing one would either weaken the mount (a
  chmod on a directory another container can also see) or refuse to start on
  ordinary Docker entirely.
- **Cost of not doing it**: without Landlock, predictable names in `/dev/shm`
  remain a cross-app signalling channel, and a root-owned file left there by
  another app is world-readable. It is not fixed by adding CAP_SYS_ADMIN, a
  mount namespace, `privileged`, or a `--shm-size` mount, all of which change
  the runtime contract for one mitigation (D49). Hosts that need it closed
  should run `isolation: strict`, or `auto` on a host whose Landlock probe
  succeeds.
- **Unchanged**: no `/dev/shm` state blocks startup, and the bootstrap touches
  only `./data`. The container capability set, the capabilities kept after the
  drop and the egress policy are untouched. *(D68 adds one operator-side
  setting without changing any of this: the shipped Compose files mount
  `/dev/shm` as their own root-owned `0700` tmpfs. The platform itself still
  never rewrites it.)*
- *Rationale*: a fail-closed check that fails on every ordinary host is not a
  control, it is an outage; documenting an exposure nobody can silently rely
  on is more honest than shipping either version of the rewrite.

### D68 — Penetration-test remediation (2026-12-13): fixes, sandbox metadata limits and the trust model

The 2026-12-13 report confirmed the existing controls (app-data isolation,
management authorisation, secret protection, sandbox enforcement); none of them
changed. This record fixes the contained findings and states, with evidence,
what the sandbox can and cannot hide.

**Fixed**

- **Absolute-form targets.** Every listener refuses absolute-form targets and
  CONNECT before parsing `Host`. Upgrade handling follows D145. Previously a bad, missing or mismatched `Host` on an absolute-form
  request answered `bad_host`; every such request is now `400 bad_request`
  regardless of the header, so a second authority can never reach routing.
- **ZIP comment.** See D7. The reader locates its end record by scanning
  backwards for a signature, so a comment carrying a second record could show
  the validator a different archive than another reader. The end record is now
  pinned to the canonical position and the comment may not contain a record
  signature. Releases and backup archives share the check. Extraction safety
  stays independent and is not weakened.
- **Internal paths.** Platform-built start and activation failure messages,
  launcher stderr and worker output excerpts pass through one path filter before
  they reach `errors[].message` or the retained app log. Absolute paths of two
  or more segments lose their directories and keep the last segment; URLs and
  prose are untouched. The container's stderr keeps the full text for the
  operator. The filter is textual: a path written without a leading `/` or
  inside a longer token is not recognised.
- **Launcher-owned names.** Already refused for every caller (D11). A drift test
  now also fails if the launcher ever `setenv`s a name that is not reserved.
- **LAN egress is structurally subordinate.** The worker options derive
  `(egress, lan)` from one function in which `lan` can never be true without
  `egress` (it already was not effective: with egress off the launcher refuses
  `connect` itself). Every stored value pair is tested.

**Landlock capability (verified, not assumed).** On the evidence host (kernel
6.12.118) the Landlock ABI is 6. `landlock_create_ruleset` accepts filesystem
rights in bits 0-15 (the highest is `IOCTL_DEV`) and rejects bit 16 and above
with `EINVAL`; network rights are bind and connect only; scopes are abstract
UNIX sockets and signals only. There is **no right for `stat`, `readlink` or
path traversal**: Landlock can refuse to open, list or modify, not to
look up. The launcher already handles every filesystem right the kernel offers
and both scopes. A future ABI is not assumed to add one.

**Measured exposure** (`launcher/native-check.c` `meta_*`, one worker run as an
app identity beside a sibling and the supervisor; test lane
`tests/e2e/test_launcher.py`):

| Probe | Landlock on | Landlock off (`E2E_NO_LANDLOCK=1`) |
| --- | --- | --- |
| list `/proc`, other pids | none visible | 2 foreign pids |
| `/proc/<pid>/{cmdline,status,stat,comm,cgroup,limits}` of another UID | refused | readable |
| `/proc/<pid>/{environ,mem}`, `cwd`, `exe`, `root`, `fd/*` of another UID | refused | refused |
| `/proc/net/tcp` | refused | readable |
| list or create in `/dev/shm` | refused | allowed (1777 tmpfs) unless the Compose tmpfs below is used |
| create in `/tmp` | refused | refused with `read_only: true` |
| list the data root or `apps/` | refused | refused |
| `stat` of the platform database by exact name | **visible** | **visible** |
| `stat` or traverse a sibling's directory | refused | refused |

**Decisions on what remains**

- *`/proc`*: a hidden `/proc` needs a `hidepid` remount or a PID namespace per
  worker, i.e. `CAP_SYS_ADMIN` or new namespace infrastructure; both are
  outside the approved envelope (D49). Without Landlock another app's command
  line (data path, port, flags), status and `/proc/net/tcp` stay readable. The
  command line names no secret (the launcher passes none in argv). Accepted and
  documented.
- *Metadata by exact name*: the data root and `apps/` are `0711` because every
  worker must traverse them to reach its own tree. They are never listable, but
  a worker that guesses a name can `stat` it (existence, size, mtime of
  `platform.db`; existence of an app directory). Closing it needs either an
  ancestor path no worker can walk (fd-passed trees and rewritten arguments) or
  a Landlock lookup right that does not exist. App IDs are also the public host
  labels, so existence of an app ID is not a secret. Accepted.
- *Shared temp*: `/tmp` and `/var/tmp` are on the read-only root in the shipped
  Compose files; `HOME` and `TMPDIR` of every worker are its own `0700`
  `tmp/worker`. `/dev/shm` is closed by the shipped Compose files with a
  root-owned `0700` tmpfs (`mode=0700,noexec,nosuid,nodev`), an operator-side
  setting that adds no capability. See D52 for why the platform does not rewrite
  it itself. A deployment that does not use the shipped files, or that removes
  `read_only`, is back to the D52 position.

**Deployment trust model.** Apps on one platform are mutually *isolated* (data,
secrets, network, signals) but not mutually *invisible*. Without Landlock, treat
co-hosted apps as able to learn each other's process list, ports and
command-line shape. Where that is not acceptable, run `isolation: strict` on a
kernel with Landlock ABI 6 or newer, and put apps that must not learn of each
other in separate platform instances.

**Regression and egress validation.** Egress combinations (`PLATFORM_EGRESS` ×
`PLATFORM_LAN_EGRESS`, default/off/on/invalid, host key and app key) are covered
at three levels: the setting resolver, the broker policy (every destination
class) and the live e2e lane (`test_lan_egress_is_subordinate_and_keeps_protected_destinations_closed`
and the egress and launcher fail-closed cases). Host-key authorisation, the
dashboard CSRF rule for every write operation in the contract, and a
route-by-route multi-app key matrix have their own tests.

### D35 — Egress: the agreed public-only fallback toggle

- **Protected egress was not attempted beyond the time box.** Blocking
  sibling apps and the management API *by destination* needs hostname-level
  filtering of connections to public addresses (siblings are reachable
  through the operator's public proxy), which stock PocketBase and an
  unprivileged single container cannot provide without a proxy or a fork.
  The spec's fallback applies.
- `PLATFORM_EGRESS` is `on` for new apps: the host's application defaults (D109) are
  copied into each app when it is created, and they start with public egress on. A host
  can change that default, or set `off`/`on` per app; host keys only (D5). An app with
  no stored value, created before D109, has it `off`. A change
  restarts a running worker once (D11). Dormant apps stay dormant. D80
  preserves this setting unless explicitly overridden.
- **Off** denies connect with EACCES via seccomp and permits only TCP
  stream sockets. Active Landlock also denies connect.
- **On.** The launcher adds connect to the mandatory bind notification
  filter (D49), sends the listener to the gateway over an
  inherited UNIX socket (fd 3) and only then applies the main filter, which
  additionally allows UDP sockets but denies `sendto` with an address,
  `sendmsg` and `sendmmsg` (every way to name a destination other than
  `connect`). The gateway's broker thread, one per worker, reads the
  destination from `/proc/<pid>/mem`, the socket protocol from the
  `system.sockprotoname` attribute and the descriptor flags from
  `/proc/<pid>/fdinfo`, re-checks that the notification is still live, and
  decides:
  - **TCP** to a public unicast address (IPv4, IPv6, IPv4-mapped): allowed,
    any port.
  - **TCP or UDP** to a nameserver listed in the container's
    `/etc/resolv.conf`, port 53 only: allowed (Docker's embedded resolver
    is `127.0.0.11`).
  - Everything else: `EACCES`. Refused ranges: `0/8`, `10/8`,
    `100.64/10` (CGNAT, some metadata services), `127/8` (management API,
    sibling workers), `169.254/16` (link-local, cloud metadata), `172.16/12`,
    `192.0.0/24`, `192.0.2/24`, `192.88.99/24`, `192.168/16`, `198.18/15`,
    `198.51.100/24`, `203.0.113/24`, `224/4`, `240/4`; for IPv6 everything
    outside `2000::/3` (`::1`, ULA `fc00::/7` incl. `fd00:ec2::254`,
    link-local, multicast, NAT64, IPv4-compatible) and inside it
    `2001::/23` (incl. Teredo), `2001:db8::/32`, `2002::/16`, `3fff::/20`.
    Any other address family or an unreadable request is refused.
  - An allowed connect is performed **by the gateway** on its own socket
    (same family and type, non-blocking), which is injected over the
    worker's descriptor (`SECCOMP_IOCTL_NOTIF_ADDFD`, `SETFD`); the worker's
    call returns what its own would have (`EINPROGRESS` for Go's
    non-blocking sockets). The worker's own connect never executes, so a
    destination changed after the check is never used (no TOCTOU), and the
    filter never answers "continue".
  - The worker also gets read access to `/etc/resolv.conf` and the image's
    CA bundle (`/etc/ssl/certs/ca-certificates.crt`, copied into the
    runtime image) so DNS and HTTPS work.
- **Fail closed.** If the filter, the handoff or the broker thread cannot be
  set up, the launcher exits 125 or the gateway kills it: the start fails
  and the worker never runs with unbrokered network. If the gateway dies the
  worker dies (parent-death signal); a pending connect then fails.
- **Exposure with `on`.** TCP to destinations classified as public is allowed
  on any port, including the host's own public addresses. Ordinary access to
  siblings through their public hostnames is intentional. PocketBase auth,
  collection rules and dashboard policy apply, and management operations
  still require platform authentication. Configured resolvers can receive
  arbitrary bytes on port 53, the only UDP allowance. The broker checks the
  requested destination IP. Host routing, NAT and forwarding determine where
  an allowed connection ultimately goes. Private-network isolation under
  arbitrary host routing is outside this guarantee.
- **Validation scope.** The end-to-end tests run without a network. They prove the default,
  the policy for every destination class and a brokered connection to a local mock, not
  traffic to the real internet.
- Refused connections are logged as `app.egress_blocked` (warn, at most one
  entry a minute per app, with a count and the last destination).
- *Rationale:* this is the spec's decided fallback, enforced at the only
  unprivileged choke point a single ordinary container offers; no
  capability, namespace, sidecar, proxy or PocketBase change.

### D39 — Egress broker readiness and post-ready broker exit

- **All starts require the broker (D49).** The broker thread signals ready
  when it is running and about to poll the seccomp listener. A start is not
  ready — and is never routed — until PocketBase has answered `/api/health`
  *and* the broker has signaled ready. Both signals share the one D13 start
  deadline (20 s, covering the launcher handoff too); there is no second
  wait loop. A broker that exits before signaling, or that has not signaled
  by the deadline, fails the start with stage `readiness` and a non-secret
  reason (whether PocketBase answered or not); the partial worker is killed
  and reaped, and the existing D30 cooldown/backoff applies exactly as for
  any other failed start. Failing to spawn the broker thread fails the
  start at stage `start`, as a failed handoff already did.
- **After readiness with egress on.** If the broker exits while its worker is still
  running, the listener it owned is dropped, so later outbound connects
  fail closed (the filter never answers "continue" and the worker never
  gains unbrokered network, D35). The worker keeps serving inbound traffic
  and is **not** restarted for this; its served `state.health` is
  `degraded` while it runs (an in-memory value of the existing health
  field — the persisted health remains the last start attempt's result, so
  no schema change), and the exit is logged once as
  `app.egress_broker_failed` with a non-secret reason. The next ordinary
  stop/start (idle stop, restart, activation) spawns a fresh broker. A
  same-version activation PUT on a degraded app is still `unchanged`:
  restoring outbound is an explicit restart, not an automatic one.
- **A down destination is not a broker exit.** A refused or unreachable
  external destination is a per-connection result inside the broker
  (`EACCES`/`ENETUNREACH` …) and never degrades or restarts the app.
- **No blanket waits.** Readiness is a polled handle kept with the worker;
  nobody joins the broker (or any unrelated) thread. When a worker stops,
  its broker sees the listener hang up and exits on its own.

### D66 — Optional LAN egress: a per-app extension of the same broker

- **Problem.** D35's public-only egress cannot reach anything on a private
  network: RFC 1918, CGNAT and IPv6 unique-local destinations are refused, so
  an app that must call an internal API, a self-hosted service or a service
  behind a private reverse proxy cannot be hosted without putting that service
  on the public internet.
- **Choice: one more per-app toggle, not another networking mechanism.**
  `PLATFORM_LAN_EGRESS` (`off`, default, or `on`; host keys only, D5) is read
  when a worker starts and handed to the same seccomp connect broker as
  `PLATFORM_EGRESS` (D35). No new daemon, sidecar, proxy, capability or socket
  type is introduced: the launcher, the notification filter, the injected
  socket and the `/proc` inspection are unchanged. It is set independently per
  app and never at host level.
- **Subordinate to egress.** With `PLATFORM_EGRESS=off` the launcher refuses
  `connect(2)` in its own filter, so a LAN grant allows nothing; the broker
  additionally consults the LAN flag only for a brokered TCP connect. The
  matrix is therefore: off/off and off/on — no egress; on/off — public and the
  DNS resolvers; on/on — public, the DNS resolvers and permitted private
  destinations. Storing `on` while egress is `off` is accepted and reports as
  it is (the dashboard disables the control in that state); it grants nothing
  until egress is turned on.
- **What LAN adds.** TCP to RFC 1918 (`10/8`, `172.16/12`, `192.168/16`) and
  IPv6 unique-local (`fc00::/7`) addresses, any port, IPv4-mapped forms
  canonicalised first. The broker checks `is_private` on the same canonical
  destination address the worker asked for; nothing else changes.
- **What stays refused with both on.**
  - Loopback (`127/8`, `::1`, `::ffff:127/8`): the management API, the proxy's
    loopback listener and every other app's worker port.
  - Link-local (`169.254/16`, `fe80::/10`), including the IPv4 cloud metadata
    services `169.254.169.254` and `169.254.170.2`, and multicast.
  - Cloud metadata on a private address: AWS's IPv6 endpoint `fd00:ec2::/64`
    is unique-local, so it is refused by name rather than by range.
  - CGNAT `100.64/10` (Alibaba's `100.100.100.200` metadata included),
    `192.0.0/24`, documentation and benchmarking ranges, `240/4`, and every
    non-`2000::/3` or special-purpose IPv6 form D35 already lists.
  - **This container's own interface addresses.** The proxy, the management
    API and every worker port listen inside this one container, so its own
    addresses are collected once at startup (`getifaddrs`) and refused as LAN
    destinations on any port. A worker can therefore reach other hosts and
    sibling containers on the private network, but can never reach the
    platform's own endpoints by address. This is a destination rule, not a
    port allowlist: no destination list, port filter, custom DNS, service
    discovery or network group exists (and none may be added to this
    decision).
  - The DNS exception is unchanged and not broadened: only the resolvers in
    `/etc/resolv.conf`, only port 53, TCP or UDP, whether or not LAN is on.
- **Decided at connect time, on the resolved address.** Because the broker
  decides on the `sockaddr` the worker's own resolution produced, a name that
  rebinds after the check cannot reach a refused destination: the check is on
  the address actually being connected to, and the worker's call never
  executes. An IPv4-mapped IPv6 destination is canonicalised before every
  check, exactly as D35 does.
- **Revocation is immediate for later connects and safe for existing ones.**
  A change to `PLATFORM_LAN_EGRESS` is a runtime setting (D11) like egress: a
  running worker restarts once through the activation path, so established
  connections are dropped, the broker thread is replaced with the new policy
  and every later connect is judged by it. A dormant app stays dormant and
  picks the value up at its next start. The value is a platform variable in
  the platform DB, so it survives worker and platform restarts.
- **Authorisation.** Host keys and the host-only dashboard may write it; an
  app key or app-set key writing any `PLATFORM_*` name is `403
  reserved_variable` (D5), so an app can never grant itself LAN access.
  Changing it is logged like every variable change (`host.app_updated`, D120, with
  the changed names) and refused destinations keep the existing
  `app.egress_blocked` log entry, whose message now names the private-network
  allowance when it is on.
- **Import.** D80 preserves LAN egress unless explicitly overridden.
- **Dashboard.** The app's platform-settings card gains **Allow LAN egress**
  beside *Outbound network*, with the helper text "Allows this application to
  connect to private network services. Enable only for trusted
  applications.", a hover note that enabling it raises the app's trust level,
  and a disabled control (with the reason) while *Outbound network* is off.
- **Capability matrix.** `GET /host/status` reports `capabilities.lan_egress`
  as `opt-in-per-app` with the same destination detail, instead of folding it
  into the `egress` entry (D38 keeps each capability honest).
- **Validation scope.** The e2e sandbox runs with `--network none`, so it can
  prove the *policy boundary* for private destinations (allowed: the kernel
  answers "network is unreachable"; refused: `EACCES`) but cannot open a real
  connection to a private host. The broker's own connect path is proven by the
  existing mock-resolver success case and by the unit test that completes a
  real connect on a broker socket. Native validation on a real private network
  remains to be recorded by the operator.

## Logs

### D31 — Logs: what is retained and counted (I14)

- **Retained:** every line a worker writes to stdout or stderr (PocketBase's
  own console output and app-hook `console.log`), and the platform's
  lifecycle entries for the app (starts, readiness, failures, stops with
  reason, restarts, evictions, cooldowns, activation outcomes,
  `logs_cleared`, output drops). PocketBase's native request-log database (`_logs` in
  `pb_data`) is not copied or modified: it stays under `storage_bytes.data`, is
  managed by PocketBase, and is readable through D74.
- **Storage:** `apps/<id>/logs/seg-<n>.jsonl`, one JSON object per line
  (`n` microseconds since epoch, strictly increasing per app; `s`
  `app|lifecycle`; `l` `debug|info|warn|error` or null; `m` message; `f`
  fields). Segments close at `min(1 MiB, log_max_bytes/4)`. These bytes are
  `storage_bytes.logs` and count toward the allowance.
- **Bounds:** per app, `log_max_bytes` (default 20 MiB, min 1 MiB) and
  `log_max_age_days` (default 14, 1–3650), host settings applying to every
  app. The oldest whole segments are deleted so the directory never exceeds
  `log_max_bytes`; segments whose newest entry is older than the age are
  deleted, and queries never return entries past the age. A line is cut at
  8 KiB (`… [truncated]`).
- **Level** is read from a leading `DEBUG|INFO|WARN|WARNING|ERROR` token or
  a JSON `level` field; otherwise null (unknown). `level=` in a query means
  *at least* that severity; entries with unknown level are returned only when
  no level filter is given.
- **Redaction at ingest** (before a byte is written): installer tokens
  (`pbinstall/…`), every secret variable value of the app known when the
  worker started (`[secret]`), and platform key tokens. Secret matching
  ignores ASCII case, so an echo in capitals is masked. It is literal matching
  and nothing more: a partial or truncated value, a value split across two
  lines or by the 8 KiB line cut, and a re-encoded (base64, URL, hex,
  JSON-escaped) or encrypted form are not matched. Secrets set after a line
  was written are not retroactively removed (clear the logs); there is no
  read-time pass and no retained history of earlier values. The worker already
  holds its own values in its environment, so redaction protects other log
  readers and the retained bytes from accidental disclosure — it cannot stop a
  release that deliberately transforms or splits the values it is given. For
  those cases the only reliable control is not logging the value.
- **A slow reader or slow disk never blocks a worker.** Pipe readers push
  to a bounded queue with `try_send` and a per-worker token bucket (1 MiB/s,
  2 MiB burst). The first rate-limit drop is reported immediately, further
  drops are reported at most once per second during ongoing output, and a
  closing pipe reports any remainder. The writer coalesces pending reports
  per app and writes `output_dropped` warning entries with line and byte
  counts. If the main queue is full, up to 256 reports can wait out of band.
  A stalled writer can exhaust both bounds. A single writer thread owns the
  files. A query can wait briefly for a report to settle (≈250 ms) once the
  queue drains. Retained lines include PocketBase's own console timestamps.
- **Query:** `GET /logs` newest first, `since` (inclusive), `until`
  (exclusive), `level`, `source`, `limit` (1–1000, default 200), `cursor`
  (opaque; `next_cursor` is null at the end). **Clear:** `DELETE /logs`
  removes all segments, then appends one `logs_cleared` lifecycle entry
  (key ID). Return `204` only after acknowledgement. Removal, write or acknowledgement failure gives `500 internal` and may leave a partial clear. App keys use both, for their own app only (D24).
- Excerpts in `errors[].message` (D27) remain and are produced from the same
  redaction, with the same reach and the same limits.

### D34 — Internal event types (recorded only; delivery is D41)

Stable `type` strings, carried as `fields.event` in lifecycle log entries and
defined once in `src/events.rs`: `app.worker_started`, `app.worker_stopped`
(both `reason`, D55), `app.start_failed`, `app.crashed`, `app.evicted`,
`app.restarted`, `app.mode_changed`, `app.cooldown_started`,
`app.activated`, `app.activation_failed`, `app.logs_cleared`,
`app.output_dropped`, `app.storage_allowance_exceeded`,
`host.storage_floor_crossed`, `app.resource_limit_exceeded`
(D37; `fields.resource` is `memory` or `storage`), `app.cron_wake_failed`
(D36; timed wakes and, with scheduled sleep off, kept-awake starts),
`app.egress_blocked` (D35, at most one entry a minute with a count) and `app.egress_broker_failed` (D39, once per broker exit, with a
non-secret `reason`), plus from the D40 wake monitor `app.cron_wake_late`
and `app.cron_wake_missed` (at most one each per due minute), and `app.backup_failed` (D91: a backup that failed or, when scheduled, was skipped). Emitting
writes the lifecycle entry;
the alerts among them (D134) are raised by the same call, which they must never block (I16).

### D74 — Read-only PocketBase logs

Only hosts can read the native PocketBase log. Request metadata can
contain private URLs and headers. Access remains available for stopped
apps. Keep the read separate from the platform log (D31) and enforce
the app identity boundary even for a read-only database (D82).

### D82 — A native-log read runs as the app, never as the gateway (amends D74)

**Choice.** Everything D74 established about PocketBase's own log — host-only,
read-only, bounded, redacted, no lifecycle side effects, the same page shape — stands
unchanged. What changes is *who* runs the query: the read is executed under the app's
own uid/gid through the platform's existing launcher (`launcher/launcher.c`, a
`native-log` mode), the same pre-exec identity switch every worker and provisioning
step already goes through, instead of opening the database in the gateway's process.

- **Why.** Opening a SQLite WAL database creates its `-wal` and `-shm` side files if
  they are missing, owned by whoever opened it. A worker's exit removes them, but a
  read made in the instant between the app's last close and that cleanup opened the
  database **as the gateway** (which holds `DAC_OVERRIDE`) and could leave a
  gateway-owned pair behind. The app's next write then failed with
  `SQLITE_CANTOPEN`, so the next scheduled wake never ran. Reproduced on ARM64; the
  failure is silent, so the rule is not narrowed to one platform.
- **The fix, not a workaround.** The read's identity is the app's, so every file its
  open creates is the app's own, exactly as the worker's own opens are. Nothing is
  pre-created, chowned, deleted or repaired, no `immutable` mode is used on a live
  database, and the scheduler, the worker-close path and the backup machinery are
  untouched. Reading while stopped, dormant, disabled or crashed is unchanged, and a
  read still never starts, wakes or stops a worker.
- **What was wrong before, exactly.** The `mode=ro` read of `auxiliary.db`, and the
  retention note's read of `data.db`, both opened the app's databases in the gateway's
  process. Verified with the new e2e test run against the old code: reading the log of a
  dormant app left `data.db-shm`/`data.db-wal` owned by uid 10001 (the gateway) in the
  app's `pb_data`.
- **The child.** The gateway runs `launcher native-log GATEWAY DATA_DIR LANDLOCK` as the
  app's uid/gid (the same pre-exec switch as every worker start); the launcher verifies the
  identity with `verify_identity()`, applies the worker's hardening (`no_new_privs`, file
  and fd limits, private session and working directory) and, when the gateway's mode uses
  it, the Landlock policy — here only `pb_data` read/write (SQLite creates the side files
  as the app), the gateway binary and the loader's libraries — plus the provisioning
  seccomp filter, so there is no TCP, no other app's files and no platform data. It then
  execs the gateway's own `native-log-read PB_DATA`, which refuses (exit 125) unless it is
  an app identity with `no_new_privs` set, so it cannot be started usefully any other way
  or escalate. No capabilities are needed or kept.
- **One short-lived read, nothing kept.** The child reads the page and the retention
  metadata in one run with the unchanged Rust reader (regular-file/`nlink == 1`/`NOFOLLOW`
  checks, read-only, `query_only`, `DEFENSIVE`, `trusted_schema` off, 16 MiB value limit,
  5 s interrupt) and prints one bounded JSON answer; the query arrives on stdin as JSON of
  the existing `Query`, bound as values, so nothing app-controlled can become SQL. The
  gateway redacts, cuts and shapes the answer and discards it: no worker wake, cache,
  extra database or polling.
- **Unchanged bounds and output.** Raw field bounds (32 KiB message, 64 KiB `data`,
  64-byte `id`/`created`), redaction, the 8 KiB text cut, the 1 MiB page cap, the
  four-read concurrency cap and a 10 s kill deadline. The child stops adding rows at 4 MiB
  of answer (the page then ends with a cursor); the gateway reads at most 16 MiB. Invalid
  UTF-8 becomes U+FFFD, as before.
- **Failure.** An app without an identity yet (only before its first start assigns one)
  answers `503 app_unavailable`; a launcher refusal is the same. A missing database is
  still an empty page; a hostile, locked or slow one is still `503`.
- **Retention note.** `retention.oldest` and `retention.max_days` come from the same
  child run; `max_days` is still `null` when PocketBase's settings cannot be read, so the
  contract is unchanged.

### D120 — The host log (extends D31, D55)

- **Choice**: host-level events are retained in a **host log** and mirrored to the container's
  stdout. It is a second D31 store (same segment format, redaction, newest-first paging and
  bounds) holding one pseudo-app, kept under `<data>/host-log/` outside `apps/`. It uses the same
  `log_max_bytes` / `log_max_age_days` host settings as an app's log (no new setting), counted
  separately from every app's storage. Entries are `source: lifecycle` and carry `fields.event`.
- **API**: `GET /api/v1/host/logs` (same filters, paging and 5 s bound as the app log) and
  `DELETE /api/v1/host/logs` (leaves one `host.logs_cleared` entry). Host key or dashboard
  session only; an app-scoped key gets 403. The dashboard shows it as the top-bar **Logs** page.
- **stdout mirror**: every entry is also written as one JSON object per line,
  `{"time","level","event","message","fields"}`, so `docker logs` and any Docker logging driver
  (`json-file`, `syslog`, `journald`, ...) receives it. The platform sends no syslog protocol
  itself; `compose.yaml` documents selecting the `syslog` driver. A closed stdout is
  ignored and never blocks a producer.
- **Excluded from host events** (the first-run console banner is separate, D139): credentials, tokens, key material, cookies or CSRF tokens. Key and session
  ids, key names, app ids and setting *names* are logged.
- **Events**:
  - Process: `host.started` (version, isolation, listener), `host.stopping` (signal received),
    `host.stopped` (workers stopped), `host.storage_floor_crossed` (D41, free space fell below
    the floor).
  - Storage: `host.storage_scan` records the app, trigger, duration in milliseconds,
    regular file count, bytes and any error. Failed scans and scans over one second
    use warning level.
  - Sign-in: `host.login_succeeded` (key id and name), `host.login_failed` (**at most one per
    minute**, with `suppressed` counting the rest), `host.logout`.
  - Keys: `host.key_created`, `host.key_rotated`, `host.key_claimed` (D159),
    `host.key_revoked` (metadata only).
  - Settings and apps: `host.settings_changed` (changed field names and the key id),
    `host.app_created`, `host.app_updated` (D134: hostnames added, removed or made primary, and
    the names of changed variables, never values), `host.app_deleted`, `host.app_logs_cleared`
    (app id and key id),
    `host.logs_cleared` (the host log itself).
  - App lifecycle, mirrored from the D34 app events with the same `fields` (including D55's
    `reason`, D118's `startup_ms`) plus `app_id`, and the message prefixed `<app id>: `:
    `host.app_started`, `host.app_stopped`, `host.app_start_failed`, `host.app_crashed`,
    `host.app_evicted`, `host.app_restarted`, `host.app_mode_changed`, `host.app_activated`,
    `host.app_activation_failed`, `host.app_resource_limit_exceeded`,
    `host.app_storage_allowance_exceeded`, `host.app_cron_wake_failed`,
    `host.app_cron_wake_missed`, `host.app_backup_failed`. Public previews (D154) are their own
    host-level entries: `host.preview_started`, `host.preview_stopped` (`fields.reason`,
    D156) and `host.preview_failed`.
  - Not mirrored (too frequent, and still in the app's own log): cooldowns, dropped output,
    late cron wakes, egress blocks and egress-broker failures, app log clears (reported as
    `host.app_logs_cleared` instead).
- **Scope**: logging only. App logs, D34 event names, notification delivery, retention and
  lifecycle behaviour are unchanged. An entry is lost, not queued, when the writer queue is full.
  Startup `eprintln!` lines and the `*_ready` lines stay on stderr/stdout as before.

## Notifications and mail

### D134 — A fixed list of alerts, one short message, three simple channels (supersedes D56, D57, D73; amends D41, D48, D120, D125)

- **Choice: what is sent is fixed.** There is no event selection. Every channel receives every alert:

  | Event | Title |
  | --- | --- |
  | `app.crashed` | App crashed |
  | `app.start_failed` (not one that belongs to a deploy) | App failed to start |
  | `app.activation_failed` | Deployment failed |
  | `app.resource_limit_exceeded` | Memory limit reached |
  | `app.storage_allowance_exceeded` | Storage limit reached |
  | `host.storage_floor_crossed` | Low disk space |
  | `app.backup_failed` | Backup failed, or Backup skipped |
  | `app.cron_wake_missed` | Scheduled job missed |
  | `app.cron_wake_failed` | Scheduled job at risk |

  A deploy stopped by its own backup raises the backup alert only. Everything else is only logged:
  routine starts, stops and deploys, late wakes, and changes to apps and keys.
- **One message everywhere**: a title (`Deployment failed: notes`), one sentence, and the time in UTC.
  The webhook receives JSON with `event`, `app`, `time`, `title`, `message` and `text` (all of it as
  plain text, which chat webhooks display). Telegram receives the title in bold with every value
  HTML-escaped. There are no templates or presets.
- **Three channels.** Webhook: a URL and optional headers. Telegram: a bot token and a chat ID. Email:
  recipients only (1 to 10), sent from the host mail address through its account (D108). Setting
  recipients while host mail is not set up is `422 validation_failed`.
- **App updates are logged** (D120: `host.app_updated`), with the names of what changed and never
  values. Before, only a notification carried them.
- **Upgrade.** A stored webhook keeps its URL and headers, and Telegram its token and chat. Older
  selections and a custom Telegram `api_base` are ignored. Two things cannot carry over, and the
  read lists them in `retired` until that channel is saved or removed: `smtp`, the alerts' own mail
  server (email alerts are off until recipients are entered), and `webhook_format`, a body template
  or the ntfy preset. The dashboard shows both as warnings; startup also reports the first on stderr.
- *Why*: nobody should have to choose between nineteen event kinds to hear that an app is down, and an
  alert someone forgot to select is worse than one too many. Email had two sets of server settings.

### D41 — Notifications: sealed host settings and bounded delivery

What is sent, the message and the channels are D134's. This record keeps the settings and the bounds.
The original record is in the [archive](decision-archive.md#d41--notifications-sealed-host-settings-event-mapping-bounded-delivery).

- **Settings.** One typed resource at `/api/v1/host/notifications` (D21: separate from host
  settings), host scope only, with a test endpoint per channel. It is stored as one sealed row
  (`notification_settings`) under the platform encryption key (D12) with AAD
  `host-notifications-v1`; the row counts in `secrets_exist`, so the key is never regenerated over
  it. Reads show credentials as `null`. PATCH merges in one transaction: an absent key keeps its
  value, a `null` channel removes it, an absent or `null` credential keeps the stored one (so a
  read body can be sent back unchanged), and `webhook.headers` is replaced as a whole (`{}` clears
  it). The merged result is validated as one unit before commit.
- **Connectivity is the gateway's own**, separate from app egress: no proxy from the environment,
  redirects never followed, only 2xx counts as delivered. A webhook URL must be `https`, or `http`
  to a loopback host; userinfo and fragments are refused. Destination addresses are not filtered,
  the platform's own loopback listener included: the caller already holds host authority, and
  nothing secret is served there.
- **Per-app toggle.** `PLATFORM_NOTIFY` is `on` (default) or `off`, host keys only (D11). It needs no
  restart and never reaches the worker. `off` silences that app; alerts about the host still go
  out. It travels in archives like other platform settings; the channels never do.
- **Bounds (I16).** Producers `try_send` into a queue of 256 in memory (full: drop and count). One
  consumer applies the toggle and the cooldown, then at most 4 deliveries run at once. A webhook or
  Telegram attempt has 5 s to connect and 10 s in all; an email attempt has 30 s, so that host
  mail's own reason is reported. The same alert (channel, title) is sent at most once in 600 s,
  counted from the attempt even if it fails. There is no persistent queue: a restart drops what is
  queued. The test endpoint skips the queue, cooldown and toggle, and makes one attempt.
- **Failures are logged, never notified.** stderr gets the channel, event and a sanitised reason; an
  app's alert also leaves a `notification.delivery_failed` lifecycle entry, which is not a D34
  event and so cannot raise another alert. The reason is the platform's own words and numeric
  codes, never transport error text, which can hold the Telegram token.

### D48 — Notification delivery: bounded retries and honest counters

The original record is in the [archive](decision-archive.md#d48--notification-delivery-reliability-bounded-retry-honest-counters-standards-compliant-mail).

- **Retries.** At most three attempts per channel (after 1 s and 4 s), and only for a failed
  connection, HTTP or Telegram 429 and 5xx, or a temporary mail failure as host mail classifies it
  (D108). A refusal or a timeout is never retried. One of the 4 delivery slots is held for the whole
  chain, so a retry adds no concurrency.
- **A retry can repeat a message.** A webhook may have acted before it answered with an error, and a
  mail connection can be lost after the server took the message. Every attempt of one email has the
  same `Message-ID`, so the receiving server can drop a repeat.
- **Counters.** `GET /api/v1/host/notifications` also returns `delivery`: `queued`,
  `queue_capacity`, `concurrency`, `max_attempts_per_channel`, `delivered`, `dropped`, `failed`,
  `retried` and `retry_succeeded`. They hold no message, address or URL, are kept in memory and start
  again with the gateway. A drop had no attempt; a failure had at least one and no confirmed
  success.

### D125 — One SMTP client (amends D41, D48)

- Notification email is sent by host mail (D108, D134) with `lettre`, the client its relay uses. The
  platform has no SMTP, STARTTLS or header-encoding code of its own.
- Certificates are checked against the container's system store. A private CA works through
  `SSL_CERT_FILE`.

### D108 — Opt-in managed mail relay (extends D35, D42, D66)

Off until a host operator saves one authenticated TLS upstream account and one
From address (`PATCH /api/v1/host/mail`; implicit TLS on port 465, otherwise
STARTTLS). The password is sealed, write-only and never appears in a response,
log or app export. A test email to an operator-entered recipient sends through
the same upstream path.

The relay is the `mailin` SMTP state machine on `127.0.0.1:2525` inside the
gateway, opened only once an account exists. There is no queue, retry,
inbound mail or published port. A message is acknowledged only after the
upstream accepts it; an unreachable or deferring upstream is a `451` the app's
stock PocketBase reports to its user, a rejection a `554`. Each message's
envelope sender is the host From address and its header is rebuilt as
`From: <sender name> <host From>`; any `From`, `Sender`, `Return-Path` and
`Resent-*` headers the app wrote are dropped, so an app cannot choose its identity.

Mail is per app and either taken over or off. `PUT /api/v1/apps/{id}/mail`
(host callers only) with `use_host_mail: true` writes the stock PocketBase
settings through the app's managed identity (D42): SMTP to the relay with a
fresh per-app random credential (only its hash is kept), sender address the
host From, sender name the chosen name or the app id. The app's previous SMTP
settings are replaced, not kept. No hook or fork. `false`, or deleting the
app, removes the credential at once and then disables the app's PocketBase
SMTP. Apps that have not opted in are untouched.

The socket broker (D35) opens TCP to exactly `127.0.0.1:2525` for an opted-in
app, with egress off or on, and nothing else; the grant is a live flag, so
revoking it applies to the running worker. LAN and Internet egress (D66) are
not widened. The relay rejects any credential that is not the app's own.
`SSL_CERT_FILE` names a private CA for the upstream. Errors:
`409 mail_not_configured`, `503 mail_upstream_failed`, `502 mail_upstream_failed`.

A failure that never reached an SMTP reply (name lookup, refused or reset
connection, no STARTTLS, no route) is `503 mail_upstream_failed` whose message
names the likely cause and port, and the full error chain is written to the
host log (stderr); credentials are never logged.

## Backup, restore and import

### D83 — Backup policy belongs to the host (amends D59 and D80)

Automatic backups are configured in one place, the host's Backups page. Per-app backup
settings, inheritance and overrides no longer exist. The backup engine, the archive
format and restore are unchanged (D80, D81).

- **Three types.** Manual, Scheduled and Deploy. Deploy is the stored trigger
  `pre_activation`, kept so older archives, their paths and their metadata stay valid.
  Every backup row carries optional free-text `notes` (at most 500 characters), editable
  at any time and stored only in the platform database, so an edit never rewrites the
  archive. A scheduled backup stores its originating `schedule_id` and starts with the
  schedule's name as its notes; a deploy backup starts with the version transition
  (`v1 → v2`); a manual one starts with whatever the caller gave, if anything.
- **Schedules.** A named schedule has a cron expression (the existing PocketBase grammar
  of `src/cron.rs`, read in the host timezone defined by D144), an app selector (all apps, including apps
  created later; only the listed apps; or all but the listed apps), Variables and Data
  switches (both on by default; the core is always in), a count kept per app and an
  enabled flag. The dashboard's calendar editor only writes the cron expression.
- **Clock and persistence.** Each schedule stores a cursor, the last moment it ran or was
  created or re-enabled or re-timed. A schedule is due when the first cron match after
  its cursor has arrived, so a restart neither forgets nor repeats a run, a run missed
  while the gateway was down happens once, and a re-enabled schedule never fires a
  backlog. Due schedules run one after another under one lock (Run Now takes the same
  lock and answers `409 backup_in_progress` instead of waiting). Within a run each app
  goes through the unchanged offline capture (operation lock, maintenance, bounded request
  drain, lifecycle logs). A busy app is a logged skip, a failure is recorded and the
  next app still runs; the schedule keeps `last_run_at`, `last_result` (`ok`, `failed`
  when any app failed, `skipped` when any app was skipped and none failed) and a one-line detail.
- **Deploy policy.** One host policy: enabled, an app selector, a count per app. Default
  enabled, every app, three kept. Before an app that already has a release is activated,
  the pair about to be replaced is captured with core, variables and data. The first
  deployment is skipped. A failed backup blocks activation exactly as the required
  pre-activation backup did.
- **Retention.** Counted per app, after the replacement archive is complete and verified:
  Scheduled per schedule and app, Deploy per app, Manual never. Deleting or disabling a
  schedule keeps what it made. Scheduled archives that predate schedules have no
  schedule ID and are therefore never pruned by one; pre-activation archives count as
  Deploy.
- **Permissions.** Host keys alone read or change schedules and the deploy policy, run
  Run Now, and manage any app's backups and restores (D127 removed the app-key
  Administer grant this bullet once named). Import as a new app uses the existing
  create duty (D64) and the same restrictions as app creation (D142). No new
  permission or role exists.
- **Migration.** Per-app settings are dropped and the deploy policy is seeded with its
  defaults; old interval schedules are not converted. Existing archives stay. Archive
  metadata that still carries `backup_settings` is accepted and ignored, new archives do
  not write it, and neither a restore nor an import ever changes a host policy.

### D144 — A host timezone setting (amends D59, D83)

- **Setting.** `timezone` on `PATCH /api/v1/host/settings`: an IANA name, or null (default) for
  the server's zone (`TZ`, else UTC). The zone database is built into the binary.
- **Used by.** Backup schedule crons and previews, and every time the dashboard shows or takes.
  `GET /api/v1/info` reports it to authenticated callers. API timestamps stay UTC.
- **Change.** Each schedule restarts from now, so moving zones never starts a backup early.
- **Not used by.** PocketBase app cron jobs, which use the app’s own clock (D141).

### D59 — Local ZIP backups and staged same-app restore

Offline capture keeps the release and native files consistent. Local ZIPs
are private and portable. Data and secrets in a downloaded ZIP are plaintext.
Never include host credentials. D80 defines contents and D83 owns retention.

Stage and validate a confirmed restore before replacing the live data.
Keep the old tree and configuration until readiness and commit. Preserve
rollback material on recovery failure (D130). Rebuild missing release code
from the archive (D81). See [capture and restore](state-machine.md#backups-and-restores-d59-d106)
and [operator instructions](../backups.md).

### D80 — Lossless application ZIP (supersedes D17 and amends D6, D18, D42, D59, D66 and D70)

Manual, scheduled and pre-activation backups use one stopped-worker capture.
The host-only GET download streams the stored ZIP unchanged. Protect it as a
credential. No passphrase is required. Files are private (0600 in 0700 directories),
verified before atomic publication and rotated under D83. New archives
are format 3 (D112); format 2 can still be restored and imported. A format 1 archive
can only be downloaded, because it may lack credentials.

- Always carry the active release tree, release note, runtime version, app
  configuration (backup policy belongs to the host, D83). Hostnames come from the destination (D51).
  Explicit `security` overrides for `admin_ui`, `egress` and `lan_egress` take
  precedence. Otherwise a restore and a host's import apply the archived settings,
  including network grants. An app-set key's import does not (D142).
- Data and Variables default on for capture. Restore and import default to all
  available parts. Variables carries ordinary and secret values in `variables.json`.
  Data carries the complete unchanged `pb_data/` and, for apps with a managed
  identity, `identity.json` with its credential, pending rotation, settings key
  and app delegation policy. No provisioning or database rewriting occurs on
  that path. Destination storage seals identity and secret variables under
  the local master key and app ID.
- Restore retains unselected parts. Import starts with no omitted variables
  and provisions a fresh database and managed identity only when Data is omitted.
  Imports receive fresh local runtime resources. Management keys, host permissions,
  infrastructure credentials, routing, backup history and external object storage
  stay outside the ZIP. App-level storage and mail credentials travel with Data.
- Validate paths, limits, compatibility and per-file SHA-256 from `backup.json`
  before publication. These checks detect corruption. They cannot authenticate
  the sender. Only import trusted archives. Clones retain authentication state.
  Restore also verifies the stored release and rolls back the data tree and
  saved app state together on failure or interruption.

### D81 — A restore rebuilds its release from the archive (amends D59 and D80)

An archive always carries the release tree, its note, the manifest and every file's
digest, so a verified archive is self-contained. Restore therefore no longer refuses
when the app's own copy of that release is gone: if the stored release row is missing,
its tree is missing, or the tree no longer hashes to the row's `content_hash`, the
release is rebuilt from the archive with the same extraction, per-file digest check,
D8 content hash, manifest parsing, icon rule and sealing an import already uses. When
the row survives, the rebuilt tree must hash to the recorded `content_hash`, or the
restore is refused as a mismatched pair. When the row is gone, the verified archive is
the only evidence and supplies the row it was missing.

Publication is a rename of the sealed staging tree into `releases/<version>`, then the
row, so the app has either the whole verified tree or none, and a crash between the two
leaves removable debris rather than a row without a tree. The recovery is part of the
restore transaction: a restore that is rolled back takes the tree and the row it
created back with it, except that the release the app is left running is never removed.
The restore result reports `release_recovered` and the lifecycle log records the same
fact.

Archives of another app or an unsupported runtime version (D84), and format 1 archives,
stay refused.

*Rationale:* an archive that cannot restore the code it captured is not a backup; the
existing verification chain already proves the tree is exactly the captured release.

### D133 — Large backups, and a size check before the app stops (amends D59, D84, D112)

- **Before:** one archive held at most 3 GiB, 20,000 entries and 1 GiB per file. A larger app could
  not be backed up, so it could not be deployed either, and the deploy found out only after it
  had stopped the app.
- **Archives this platform writes** are bounded by free disk space, the 600 s time limit and
  200,000 entries. The entry count bounds memory: the gateway keeps the file index in memory while
  it writes or checks an archive, under 2 KiB an entry. Metadata may reach 64 MiB. A single file may
  reach 64 GiB, the largest an app can write (D121).
- **ZIP64.** The writer uses it for a file or an archive of 4 GiB or more, and above 65,535
  entries. The reader accepts it only from the backup store and from Restic (also when a new host recovers
  an app from there), on one disk, with
  one end record whose numbers agree with the ordinary one.
- **Uploaded archives keep the old bounds** (D80, D93), and a ZIP64 upload is refused. They are
  other people's files, and the upload itself is bounded.
- **Check first.** Before it stops the app, a backup, a runtime upgrade or a deploy lists the files
  and compares them with the bounds and the free space. A deploy answers
  `422 deploy_backup_impossible`, writes no attempt and leaves the app running. The backup itself
  checks again, because the app may write in between.
- **Restore flushes the filesystem once** after extracting, not once per file, so that many small
  files fit the time limit.

### D106 — Host backup destination and independent recovery (extends D59, D80, D83)

Local ZIP remains the default. Host-only settings select the standard Restic
REST backend. The gateway seals the URL and credentials together, retains
them on switching to ZIP unless explicitly cleared, and binds history to
the repository ID. Existing rows and uploaded archives are local.

Both destinations use the same capture, import and restore rules. Manual and
scheduled uploads run from a private staged directory after service resumes.
A required snapshot gates promotion. A failed backup emits the existing
failure event without switching destinations. Automatic rotation forgets
only exact recorded snapshots beyond the count for that app, trigger,
schedule and repository. Repository maintenance remains separate.

Host-only discovery reads tagged snapshots directly. Recovery as a new app
requires no original history, host key or platform database. A downloaded
ZIP is a sensitive plaintext copy. See [production](../backups.md).

### D112 — Portable snapshot identity and blocking deploy backups (supersedes D107, extends D80, D93 and D106)

Migration 26 assigns an immutable UUID to each app. Names remain routing and
API keys. Format 3 ZIPs and Restic snapshots bind the capture to that UUID.
The host groups repository snapshots by UUID and compares the tags to the
archive before recovery. The originating management URL is display metadata.
Import creates an independent application with a fresh UUID and empty
history even if the original name is available. In-place restore keeps the
UUID. Existing format 2 local ZIPs remain manually recoverable under D93.
Only recorded snapshots for the current UUID, repository, trigger and
applicable schedule may rotate. Deleting an app leaves remote history intact.

A required deploy backup must publish before activation. Policy lookup,
capture or destination failure blocks promotion. No background deployment
queue or fallback is supported. Manual and scheduled uploads still follow
service resumption. The earlier Restic format and queue were never deployed.

### D113 — One backup identity block in the archive and in Restic tags (extends D80, D106 and D112)

One capture states its identity once, in the archive's `backup.json`, and the
same values are written as Restic snapshot tags when the destination is Remote
Restic: `app-backup-v3` (one token for `format_version`), then `app-uuid=`,
`app=`, `trigger=`, `release=`, `pocketbase=`, `captured_at=`, `variables=` and
`data=`. Tags are `key=value` with no commas or whitespace, rendered from the
archive's metadata by the same builder that writes the file, so a local ZIP, a
staged Restic tree and the repository snapshot of one capture cannot drift.

Reading stays tolerant of earlier captures: a snapshot that carries the old
bare trigger tag is still read, and a unified tag the snapshot does not carry
is not a disagreement. A tag it does carry that disagrees with the archive's
metadata (or with the history row an operation is acting on), a key stated
twice, or a tag value outside the tag alphabet is a refusal: such a snapshot is
not recovered, imported or forgotten. `trigger=` is part of the listing filter
surface; discovery still filters on the `app-backup-v3` and `app-uuid=` tags.

Display-only or archive-only fields are deliberately outside the block: `notes`
lives in the history table only and editing never rewrites an archive (D83);
host state (`platform_settings`) is never captured; `release_notes` and the
per-file digest map have no tag counterpart; `size_bytes` and the file count are
derived. The management URL remains Restic's own `hostname` display metadata
(D112).

### D18 — Import collisions (amended by D80)

`POST /api/v1/imports` accepts multipart parts `archive` (application/zip)
and `options` (application/json, D80). The ID defaults
to the exported ID. The destination derives its own generated name and adds
only the custom names supplied in `hostnames` (D51). Archived names are
never claimed implicitly. An existing ID returns `409 app_exists`. A name
owned by another app or reserved for management returns `409 hostname_taken`.
Import never overwrites or merges apps.

The imported app arrives **`undeployed`** with its release stored but not
active, and its exported mode preserved. The caller then runs the normal
`PUT /apps/{id}/active`, so imported code is validated by the one activation
path. D80 governs configuration, identity and credential transport. Issue
new keys separately. Discover schedules at first activation under D36.
File digest mismatches return `422 integrity_failed`.

The host floor applies before and during archive staging and extraction
(D32), with 4 KiB per entry or directory of headroom before extraction.
The configured app allowance applies to the staged app tree before publish
(`507 storage_allowance_exceeded`), excluding the temporary input ZIP.
A host's import inherits no host policy beyond re-validating the archived settings on the
destination. An app-set key's import takes the host's app defaults instead (D142).

### D142 — An app-creating key's import takes the host's defaults (amends D18, D80, D83 and D110)

- **The gap.** `POST /api/v1/imports` applied an archive's `PLATFORM_*` settings for every
  caller, so a key with only Create apps could obtain LAN egress, a public native dashboard
  or other host-only settings it can set neither at creation nor through the variables API.
- **Host import and Restic recovery** keep the archived settings (explicit `security`
  overrides still win), so moving an app between hosts needs no reconfiguration.
- **App-set key import** reads one archived setting, `PLATFORM_MODE`, which such a key may
  also choose at creation. No other archived `PLATFORM_*` value is read, including ones added
  in future. The app gets the host's current application defaults through the same code as
  `POST /api/v1/apps`; the storage check uses the default allowance. `hostnames`, `security`
  and `superuser` stay `403 forbidden_scope`, and custom releases stay refused (D135).
- **Managed access** follows the host default too. With Data, where the archive's recorded
  choice differs, the D111 resumable change creates or removes the managed account after the
  import (`managed_access_pending` shows it).
- **Unchanged.** Releases, `pb_data`, ordinary variables and secrets are imported as before.
  Apps imported before this change keep their settings; a host should review any that an
  app-set key imported.

### D93 — Import on an app's page attaches the archive to that app (amends D80)

- **Tied to the app.** The Backups card's Import on an app's page no longer opens the new-app
  form (no new ID, hostnames or superuser, no name clash). `POST /api/v1/apps/{id}/backups/import`
  takes one `archive` part, verifies it as a stored backup is verified (D80, D84) and records it
  as a backup of **that** app, with the type its metadata names and notes `Imported from <file>`.
  It needs host authority, like every other backup call (D127).
- **Same app only.** An archive whose metadata names another app is `422 validation_failed`; the
  message points to `POST /imports`, which keeps creating new apps and never overwrites (D18).
  The same name is the point, so it is never a conflict.
- **No restore, no lock.** Nothing is replaced and no worker is touched; the entry is restored
  with the existing Restore dialog (D59), which keeps its confirmation and part choice. Importing
  the same file twice records two entries. A scheduled or deploy-type archive rotates with its
  type (D83). No migration.

## Superseded

### D17 — Export passphrase and format (superseded by D80)

Superseded. There is one archive format for backup, restore and import (D80); there is no
export endpoint, passphrase, `export.json` or `variables.age`.
The original record is in the [archive](decision-archive.md#d17--export-passphrase-and-format-superseded-by-d80).

### D56 — Granular opt-in notifications reuse the D41 selector, transports and bounds (superseded by D134)

Superseded. The list of alerts is fixed (D134).
The original record is in the [archive](decision-archive.md#d56--granular-opt-in-notifications-reuse-the-d41-selector-transports-and-bounds).

### D57 — Each connector selects its own events; the old global list stays as a fallback (superseded by D134)

Superseded. Every channel receives every alert (D134); `events` is refused as an unknown field.
The original record is in the [archive](decision-archive.md#d57--each-connector-selects-its-own-events-the-old-global-list-stays-as-a-fallback).

### D69 — Former app administration grant (superseded by D127)

Superseded by D127. Schema 27 removed the grant. Accounts, settings and
native superuser management require host authority. See the [original decision](decision-archive.md#d69--administer-this-app-is-the-full-app-grant-with-native-superuser-management).

### D73 — Telegram messages are formatted; the other channels keep the plain body (superseded by D134)

Superseded. Every channel sends the same words (D134).
The original record is in the [archive](decision-archive.md#d73--telegram-messages-are-formatted-the-other-channels-keep-the-plain-body).

### D94 — Trusted add-ons and the private PDF Reader channel (superseded by D103)

Superseded. The platform runs no add-ons (D103).
The original record is in the [archive](decision-archive.md#d94--trusted-add-ons-and-the-private-pdf-reader-channel-superseded-by-d103).

### D107 — Fast deploy with ZIP fallback (superseded by D112)

Superseded. A required deploy backup always finishes before activation (D112); there is no
`fast_deploy`.
The original record is in the [archive](decision-archive.md#d107--fast-deploy-with-zip-fallback-superseded-by-d112).

### D146 — Former archive locations (superseded by D148)

Superseded by D148. The [version records](pocketbase-versions/README.md)
retain the original validation results. The current lock determines support.

### D147 — Initial 0.41.1 catalogue entry (superseded by D148)

Superseded by D148. The [version records](pocketbase-versions/README.md)
retain the original validation results. The current lock determines support.
