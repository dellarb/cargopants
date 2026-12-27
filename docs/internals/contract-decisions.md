# Contract decisions

The current rules, by topic. Each one settles something the [specification](v1-spec.md) left open:
the **choice**, then the *rationale*. IDs (`D1`…) are permanent; the specification, the
[OpenAPI contract](../../contract/openapi.yaml), the [state machine](state-machine.md), the
[permission matrix](../reference/permissions.md) and the code refer to them.

A record that changed keeps its ID and states today's rule. Where a record was replaced or
rewritten as a whole, its original text is in the [decision archive](decision-archive.md). When
two records seem to disagree, the higher number wins; please report it.

To add one, take the next free number (after D134), put it under its topic, and correct every
record it changes in the same commit.

## Topics

- [Conventions and naming](#conventions-and-naming): [D22](#d22--error-shape-and-status-codes), [D23](#d23--timeouts), [D24](#d24--log-clearing), [D50](#d50--one-test-runner-layered-output-read-from-disk), [D62](#d62--discovery-names-the-bundled-pocketbase-and-where-to-read-about-it), [D115](#d115--product-name-extends-d4-d74-d75), [D116](#d116--bare-operator-environment-variable-names-supersedes-the-d115-prefix), [D117](#d117--brand-assets-in-the-dashboard-and-docs-extends-d10-d115)
- [Hostnames and client addresses](#hostnames-and-client-addresses): [D1](#d1--app-ids-and-hostname-rules), [D2](#d2--app-base-changes), [D19](#d19--management-host-ports-and-unknown-hosts), [D28](#d28--reverse-proxies-and-the-client-address-i12), [D43](#d43--the-client-address-stock-pocketbase-is-given-i12), [D51](#d51--generated-and-custom-hostnames-one-movable-primary), [D72](#d72--the-worker-is-told-its-primary-public-url), [D88](#d88--unknown-hosts-can-redirect-to-a-fixed-url-amends-d19-d21), [D92](#d92--deploy-keys-manage-an-apps-external-custom-hostnames-amends-d51-d64), [D132](#d132--compose-trusts-the-proxy-on-its-own-host-amends-d28)
- [Keys, permissions and sessions](#keys-permissions-and-sessions): [D127](#d127--trusted-app-keys), [D3](#d3--first-key-and-the-lockout-rule), [D4](#d4--keys-format-storage-expiry-and-management-authority), [D5](#d5--scope-enforcement), [D10](#d10--dashboard-sessions-csrf-and-tls), [D128](#d128--plain-http-cookie-default-a-hardened-compose-sets-cookie_securetrue), [D45](#d45--a-configured-management-key-applied-on-every-start), [D60](#d60--one-credential-for-an-explicit-set-of-apps-each-with-its-own-permissions), [D61](#d61--discovery-reports-a-single-app-keys-effective-permissions), [D63](#d63--a-dead-key-row-can-be-deleted-and-the-dashboard-keeps-stubs-out-of-the-way), [D64](#d64--app-set-keys-may-be-issued-app-management-duties), [D65](#d65--one-keys-token-can-be-rotated-in-place-and-a-revoke-can-rotate), [D67](#d67--a-live-keys-settings-can-be-edited-in-place-without-a-new-token), [D69](#d69--administer-this-app-is-the-full-app-grant-with-native-superuser-management), [D77](#d77--a-key-can-be-switched-off-and-on-without-revoking-it), [D79](#d79--apps-can-be-enabled-and-disabled-by-a-deploy-key-builds-on-d30-d53), [D85](#d85--upload-releases-is-its-own-app-permission-amends-d60-d61-d64-d69), [D122](#d122--one-first-key-one-compose-file-amends-d3-d45)
- [PocketBase administration and users](#pocketbase-administration-and-users): [D6](#d6--initial-superuser-mechanism-no-argvlog-exposure), [D29](#d29--native-dashboard-policy-platform_admin_ui-i13), [D42](#d42--delegated-pocketbase-administration), [D46](#d46--account-administration-with-a-schema-defined-user-model), [D70](#d70--every-app-has-its-own-managed-identity-by-default), [D71](#d71--host-human-account-creation-is-authorized-on-its-own), [D75](#d75--the-managed-identitys-email-names-the-platform), [D76](#d76--a-hosts-dashboard-session-opens-any-apps-native-admin-amends-d29-d19-i1-i13), [D78](#d78--a-blocked-native-admin-request-answers-a-generic-403-forbidden-amends-d29-d76), [D104](#d104--regular-users-in-the-app-users-tab-extends-d46), [D105](#d105--one-click-stock-admin-extends-d76-d72-d29), [D110](#d110--managed-pocketbase-access-per-app-extends-d42-d71-d76-d80-d105-d108-d109), [D111](#d111--resumable-managed-access-changes-extends-d110-d108-d13), [D114](#d114--one-managed-sign-in-per-burst-and-a-visible-rate-limit-extends-d42), [D119](#d119--one-click-admin-signs-in-as-the-managed-superuser-amends-d105)
- [Releases and PocketBase versions](#releases-and-pocketbase-versions): [D126](#d126--partial-release-uploads), [D7](#d7--archive-layout-normalisation-path-safety-and-limits), [D8](#d8--deterministic-content-hash), [D9](#d9--manifest-and-compatibility-normalisation), [D20](#d20--upload-idempotence), [D26](#d26--release-storage-publication-and-recovery), [D58](#d58--release-notes-are-optional-write-once-plain-text-in-a-request-header), [D84](#d84--per-app-pocketbase-runtimes-amends-d9-d59-d80), [D86](#d86--count-only-pending-staged-releases-re-activating-an-older-release-is-rollback-amends-d85), [D87](#d87--release-upload-accepts-zip-targz-and-tar-amends-d7), [D123](#d123--a-runtime-upgrade-can-keep-the-active-release-amends-d84), [D136](#d136--deploy-may-upgrade-its-own-apps-runtime-amends-d84), [D137](#d137--stock-runtimes-are-downloaded-when-needed-amends-d84), [D138](#d138--runtimes-come-from-the-mirror-first-upstream-as-fallback-amends-d137), [D143](#d143--app-keys-can-download-release-code-and-releases-may-carry-source-amends-d7-d85-d126), [D146](#d146--older-pocketbase-lines-in-the-catalogue-and-where-their-archives-live-amends-d84-d137-d138), [D147](#d147--pocketbase-0411-joins-the-catalogue-amends-d84-d146)
- [Variables and settings](#variables-and-settings): [D11](#d11--variables-reserved-settings-and-update-failure), [D12](#d12--encryption-key), [D21](#d21--host-settings-not-free-form-host-variables), [D25](#d25--worker-environment-and-private-temp-directory), [D44](#d44--a-worker-is-told-its-own-directories), [D47](#d47--stock-directory-layout-as-seen-by-hooks), [D109](#d109--host-level-application-defaults)
- [Activation and lifecycle](#activation-and-lifecycle): [D13](#d13--activation-budget-serialisation-idempotence-and-disconnects), [D14](#d14--failure-outcomes), [D15](#d15--first-activation-of-a-disabled-or-empty-app), [D16](#d16--deletion), [D129](#d129--a-failed-deploy-never-disables-the-app-amends-d13-d14-d15), [D130](#d130--unfinished-operations-recover-in-place-and-one-app-never-blocks-startup-extends-d13-d16-d49-d59-d91), [D27](#d27--activation-details), [D30](#d30--lifecycle-durability-mode-changes-restart-eviction-cooldown), [D53](#d53--route-level-start-and-stop-are-transient-runtime-actions), [D54](#d54--no-worker-cap-unless-the-operator-configures-one), [D55](#d55--lifecycle-reasons-name-the-initiator-of-the-transition), [D118](#d118--worker-startup-time-in-the-lifecycle-log-extends-d55), [D124](#d124--a-suggested-worker-cap-amends-d54)
- [Traffic, storage and resource limits](#traffic-storage-and-resource-limits): [D32](#d32--storage-accounting-allowance-and-the-free-space-floor), [D33](#d33--hard-versus-reactive-limits-and-rlimit_fsize), [D37](#d37--resource-controls-in-ordinary-docker), [D89](#d89--app-traffic-realtime-streams-free-their-request-slots-request-bodies-stream-amends-d23-d30), [D90](#d90--the-largest-app-request-body-is-a-host-setting-amends-d89-d23), [D91](#d91--production-readiness-audit-fixes-amends-d30-d31-d59-d89), [D121](#d121--request-download-and-file-limits-sized-for-real-traffic-amends-d23-d30-d33-d89-d90-d91), [D131](#d131--each-app-is-held-to-256-threads-extends-d33)
- [Scheduled jobs](#scheduled-jobs): [D36](#d36--scheduled-jobs-kept-awake-by-default-sleep-allowed-by-a-host-setting), [D40](#d40--scheduled-wake-monitor-report-only), [D140](#d140--scheduled-job-discovery-follows-the-current-registrations-workers-read-tzdata-amends-d36), [D141](#d141--a-cron-timezone-is-never-slept-through-amends-d36-d140)
- [Isolation and outbound network](#isolation-and-outbound-network): [D35](#d35--egress-the-agreed-public-only-fallback-toggle), [D38](#d38--capability-matrix), [D39](#d39--egress-broker-readiness-and-post-ready-broker-exit), [D49](#d49--portable-application-isolation), [D52](#d52--devshm-stays-shared-without-landlock-the-bootstrap-rewrite-was-rejected), [D66](#d66--optional-lan-egress-a-per-app-extension-of-the-same-broker), [D68](#d68--penetration-test-remediation-2026-12-13-fixes-sandbox-metadata-limits-and-the-trust-model)
- [Logs](#logs): [D31](#d31--logs-what-is-retained-and-counted-i14), [D34](#d34--internal-event-types-recorded-only-delivery-is-d41), [D74](#d74--pocketbases-own-log-is-readable-host-only-and-read-only), [D82](#d82--a-native-log-read-runs-as-the-app-never-as-the-gateway-amends-d74), [D120](#d120--the-host-log-extends-d31-d55)
- [Notifications and mail](#notifications-and-mail): [D41](#d41--notifications-sealed-host-settings-and-bounded-delivery), [D48](#d48--notification-delivery-bounded-retries-and-honest-counters), [D108](#d108--opt-in-managed-mail-relay-extends-d35-d42-d66), [D125](#d125--one-smtp-client-amends-d41-d48), [D134](#d134--a-fixed-list-of-alerts-one-short-message-three-simple-channels-supersedes-d56-d57-d73-amends-d41-d48-d120-d125)
- [Backup, restore and import](#backup-restore-and-import): [D18](#d18--import-collisions-amended-by-d80), [D59](#d59--local-zip-backups-with-a-deliberate-staged-same-app-restore), [D80](#d80--lossless-application-zip-supersedes-d17-and-amends-d6-d18-d42-d59-d66-and-d70), [D81](#d81--a-restore-rebuilds-its-release-from-the-archive-amends-d59-and-d80), [D83](#d83--backup-policy-belongs-to-the-host-amends-d59-and-d80), [D93](#d93--import-on-an-apps-page-attaches-the-archive-to-that-app-amends-d80), [D106](#d106--host-backup-destination-and-independent-recovery-extends-d59-d80-d83), [D112](#d112--portable-snapshot-identity-and-blocking-deploy-backups-supersedes-d107-extends-d80-d93-and-d106), [D113](#d113--one-backup-identity-block-in-the-archive-and-in-restic-tags-extends-d80-d106-and-d112), [D133](#d133--large-backups-and-a-size-check-before-the-app-stops-amends-d59-d84-d112), [D142](#d142--an-app-creating-keys-import-takes-the-hosts-defaults-amends-d18-d80-d83-and-d110)
- [Superseded](#superseded): [D17](#d17--export-passphrase-and-format-superseded-by-d80), [D56](#d56--granular-opt-in-notifications-reuse-the-d41-selector-transports-and-bounds-superseded-by-d134), [D57](#d57--each-connector-selects-its-own-events-the-old-global-list-stays-as-a-fallback-superseded-by-d134), [D73](#d73--telegram-messages-are-formatted-the-other-channels-keep-the-plain-body-superseded-by-d134), [D94](#d94--trusted-add-ons-and-the-private-pdf-reader-channel-superseded-by-d103), [D103](#d103--remove-the-bundled-extension-runtime-supersedes-the-extension-decisions), [D107](#d107--fast-deploy-with-zip-fallback-superseded-by-d112)

## Conventions and naming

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

App keys can read and clear their own app's logs, as the spec allows ("status
and logs"). Clearing records one lifecycle entry (`logs_cleared`, key ID,
time) that cannot itself be cleared by the same call.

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

### D115 — Product name (extends D4, D74, D75)

The product is called **Cargo Pants**, and that name is final. Names derived from it are listed in
[naming](../reference/naming.md); every name fixed by the spec stays (`PLATFORM_*`, `platform.db`,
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
`COOKIE_SECURE` (`src/config.rs::OPERATOR_VARS`, docs/reference/naming.md). The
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
- **Who may change**: host callers only. The former `PLATFORM_HOSTNAME`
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
  `/openapi.json` and `/SKILL.md`, is proxied to that app's PocketBase (the one
  exception, D76, is the gateway's own redemption path `/_/grant/<code>` inside the
  already reserved `/_`).
- Unknown hosts get `404 unknown_host` with no app inventory hints and never
  wake anything, unless a host setting names a fixed redirect URL for that kind of
  host (D88). Missing/duplicate/malformed `Host` → `400`.
- Both listeners reject absolute-form targets, CONNECT and protocol upgrades
  before the `Host` header is read or any host dispatch (`400 bad_request`),
  whatever the header says or omits (D68).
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
  [reverse-proxy.md](../reference/reverse-proxy.md)).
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
  ([upgrade instructions](../reference/operations.md#isolation)). Restoring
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
  uses, and the supported deployments (reverse-proxy.md) put TLS in front of every public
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
(`docs/reference/reverse-proxy.md`); nothing in this decision depends on a particular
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

### D3 — First key and the lockout rule

- **First key.** `MANAGEMENT_KEY` supplies the first host key and is applied on every start (D45,
  D122). Until a host key exists the management API answers `503 not_bootstrapped`, except for
  discovery.
- **Lockout rule.** The platform refuses to revoke the last live host key that has no expiry
  (`409 last_host_key`), or to edit that key into anything else, a demotion or an expiry, with the
  same code (D67). A host key with an expiry never satisfies this rule.
- **Lost keys** are not solved by an API. The operator-held credentials are the recovery path:
  `MANAGEMENT_KEY` for authentication and the private encryption-key backup (D12).

*Rationale:* one numeric invariant ("≥ 1 live non-expiring host key") needs no second auth system
and makes lockout through the API impossible.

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

### D4 — Keys: format, storage, expiry and management authority

- Generated token: `<KEY_TOKEN_PREFIX>_` + 43 chars base64url (32 random
  bytes from the OS CSPRNG). Shown only in the create response. D115: tokens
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
transaction as the write. See [permissions.md](../reference/permissions.md).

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
future non-system base collections, bypassing application rules. Use exact IDs and
the supported visible scalar fields from discovery. Deletes remove whole records.
D42 field safety, paging, validation and caller rechecks remain. Schema checks run
on the worker, so authorized requests may wake it even for an invalid collection.
The policy endpoint is retired. Historical policy metadata in archives grants nothing.

### D128 — Plain-HTTP cookie default; a hardened compose sets COOKIE_SECURE=true

- **Choice: `COOKIE_SECURE` defaults to `false`.** The dashboard session cookie
  is then `cargopants_session` and the native-admin grant cookie
  `cargopants_admin_grant`, with `HttpOnly`, `SameSite`, `Path=/` and no
  `Secure`. `COOKIE_SECURE=true` gives the `__Host-` names with `Secure`, and
  the CSRF Origin check then accepts only `https://<management host>`. The
  default accepts `http://<management host>` for the same reason: a browser at
  `http://` never sends a `Secure` cookie and a plain login would otherwise
  answer `401` on every request.
- **Rationale.** The gateway speaks plain HTTP and refuses forwarding headers
  (D28), so the only trustworthy scheme signal is the operator's setting. A
  container run out of the box on a laptop — no proxy, no certificate — must
  work; the hardened path is the one that states it.
- **Where the secure flag lives.** `compose.yaml` sets `COOKIE_SECURE: "true"`
  beside its loopback-only port and resource limits: copying the repository's
  Compose file is the supported hardened install. The README quick start sets
  nothing (plain HTTP on `8080:8080`), and the [install guide](../install.md)
  copies `compose.yaml` and puts the HTTPS proxy in front. `docs/reference/production.md`
  and `docs/reference/reverse-proxy.md` say the same.
- **No other change.** Cookie names, lifetimes, CSRF derivation and the grant
  flow (D76) are unchanged; the grant cookie follows the same setting.
- **Tests.** The default-plain and opt-in-secure cases are both asserted in
  `tests/sessions.rs`, `tests/admin_grants.rs`, the dashboard/grant e2e groups
  and the browser `http` (defaults) and `https` (`COOKIE_SECURE=true`) lanes.

### D139 — A first run with nothing to configure (amends D3, D45, D128)

- **Hostname.** `MANAGEMENT_HOST` defaults to `manage.localhost`. Browsers resolve every
  `.localhost` name to the machine they run on, so the dashboard and each `<id>.manage.localhost`
  work with no DNS and no hosts file. A server sets its own name.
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
  key with Upload and Deploy on that one app. Its prompt includes the key, unlike **Copy agent
  instructions** under Keys, because the operator asked for exactly that hand-over.
- **First upload.** With no live release the upload form offers **Deploy it straight away**, on by
  default. Later uploads default to staging, as before.
- **Visitor pages.** A browser that reaches an undeployed app or an unknown hostname gets a small
  page; other clients keep the JSON error. Statuses are unchanged. The page names neither the product
  nor the management host.
- **Agent guide.** `/SKILL.md` is the normal deploy only. The rest moved to `/SKILL-reference.md`.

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
- **What creation may set.** The ID and optionally `mode`. Custom `hostnames`
  and a `superuser` are `403 forbidden_scope` for a key caller; host settings,
  hostnames, import/export, backups/restores and key issuance and revocation
  stay host-only. A single-app key never has these duties.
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

### D10 — Dashboard sessions, CSRF and TLS

- `POST /api/v1/sessions {"key": "<host key>"}` exchanges a **host** key for a
  session; app keys get `403 forbidden_scope`. The key travels in the JSON
  body, never a URL.
- Session token: 32 random bytes; only its hash is stored. Cookie:
  `HttpOnly; SameSite=Strict; Path=/`, plus `Secure` and the `__Host-` name
  when `COOKIE_SECURE=true` (default is `false`, D128). Absolute lifetime 8 h, idle
  timeout 30 min, no refresh beyond the absolute lifetime.
- The response carries a `csrf_token`. Every cookie-authenticated request
  other than `GET`/`HEAD` must send it in `X-CSRF-Token` and, if an `Origin`
  header is present, it must equal the management origin; otherwise
  `403 csrf_failed`. Bearer-authenticated requests are not cookie-based and
  need no CSRF token. If both are present, the bearer key wins and the
  cookie is ignored.
- A session dies on gateway restart, when it expires, on `DELETE /api/v1/sessions/current`, or
  when its key is revoked or expires.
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

**Implementation notes (within the text above, none changes it):**

- *Reverse proxies.* Nothing in session handling reads `X-Forwarded-*` or the
  trusted-proxy list. HTTPS-ness is the `COOKIE_SECURE` setting
  (default false, D128; true behind an HTTPS proxy), and the cookie is
  host-only (no `Domain`; the `__Host-` prefix enforces it when Secure), so it
  is never sent to app hostnames. An ordinary TLS proxy that forwards `Host`
  works once `COOKIE_SECURE=true` is set.
- *Origin rule.* A present `Origin` must be `https://<management host>`
  (`http://` when `COOKIE_SECURE=false`, the default); the port is not compared,
  because cookies are not port-scoped and the public port belongs to the
  proxy. `Origin: null` fails. An absent `Origin` is allowed (non-browser
  clients) but the CSRF token is still required.
- *CSRF token.* Derived from the session token with a domain-separated
  SHA-256, so nothing extra is stored and a reloaded page recovers it from
  `GET /api/v1/info` (`caller.via: session`, `caller.csrf_token`,
  `caller.session_expires_at`; additive fields). It is useless without the
  HttpOnly cookie.
- *Lifetimes.* The gateway tracks interactive activity in memory, starting from
  the stored login timestamp. Session cleanup and delegated admin grants use the
  same 30-minute idle clock. Startup deletes prior sessions and their grants. A session also dies when its key is revoked (row deleted) or
  expires (checked per request). An unknown, ended or malformed cookie gets
  `401 session_expired` plus a `Set-Cookie` that clears it; static documents
  ignore credentials.
- *Logout.* `DELETE /api/v1/sessions/current` needs the session cookie and
  CSRF token; a bearer-only caller gets `401 unauthorized` (it has no
  session to end).

## PocketBase administration and users

### D6 — Initial superuser mechanism (no argv/log exposure)

**Mechanism: a platform-owned bootstrap hook, run by a one-shot sandboxed
`pocketbase migrate up`, reading credentials from a FIFO in the app's private
temp directory.**

1. `POST /apps` accepts optional `superuser: {email, password}` (password 8–71
   characters, PocketBase's own minimum is 8; bcrypt limits the maximum).
   If omitted, the platform provisions a distinct randomly generated managed
   identity and commits its encrypted credentials with the app row (D42).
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
accepts an optional human superuser and provisions a new managed identity.

*Rationale:* stock `superuser upsert` takes the password in argv. A hook run
by stock PocketBase under the sandbox needs no fork, no blanket bypass and no
network listener. Provisioning before creation commits ensures an
uninitialised superuser route never exists.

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
  dashboard sessions; every app-scoped key, including Administer, answers `403`
  `forbidden_scope`), no proxy or automatic sign-in is added, and the app's
  `PLATFORM_ADMIN_UI` policy is reported by the dashboard but never changed by it.

### D75 — The managed identity's email names the platform

**Choice.** A generated managed PocketBase identity (D42, D70) uses the email
address `<PROCESS_TITLE>-managed-<32 lowercase hex chars>@<MANAGED_IDENTITY_DOMAIN>`.
Before this it was `managed-<32 hex>@platform.invalid`, which said nothing about who
created the account when an operator or agent meets the row in a native `_superusers`
list. D115: the prefix follows `PROCESS_TITLE`, not the neutral gateway executable
name (`BINARY_NAME`).

- **Derived, never spelled.** The local-part prefix is `PROCESS_TITLE` and the domain is
  the fixed-spec constant `MANAGED_IDENTITY_DOMAIN`, both in the naming module
  (`docs/reference/naming.md`), so a rename of the product carries the prefix and no file but
  the naming table spells the title.
- **Generated identities only.** The format is decided when an identity is created:
  a new app, an import without Data (D80), the lazy first identity for an app that predates default
  provisioning, and a rotation of an app that has none. Existing identities keep their
  stored email exactly as sealed: a rotation changes only the password, and nothing
  reads or parses the email's format, so no migration, re-provisioning or restart is
  performed and no stored credential is rewritten.
- **Unchanged properties.** The suffix stays 32 random hex characters, so identities
  remain random and distinct and a collision still fails closed. The email is visible
  to administrators (D69) and remains reserved: no human account may take it, in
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
  accounts, settings and superuser endpoints (D42, D69, D104), policy/rotate, host mail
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

### D104 — Regular users in the app Users tab (extends D46)

Host and Administer this app callers can discover non-system auth collections,
manage visible scalar account fields, delete a record and revoke sessions.
Like D69 these admin operations wake the enabled app without requiring a
collection policy. The narrower Manage users interface retains its policy,
permissions and field restrictions. Discovery returns names, IDs and editable
field descriptors only. PocketBase enforces native constraints. A PATCH with
only `{"@revokeTokens":true}` rotates the token key internally. A PATCH
carrying `password` is the password reset: PocketBase hashes it and rotates the
token key with it, so the old password and every existing session stop working
(observed on 0.43.1: a refresh with the old token answers 401). The Users tab's
Reset password dialog writes it, or generates one and shows it once. The prefix
cannot collide with an allowed custom field. Passwords remain write-only.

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
- **Grant cookie.** `ADMIN_GRANT_COOKIE_*` (`docs/reference/naming.md`): `HttpOnly`, no `Domain` (one
  hostname), `Path=/`, `Secure` and the `__Host-` prefix exactly when the session cookie has
  them, **`SameSite=Lax`** (not `Strict`: the exchange is a top-level navigation that starts
  on the management host and ends on the app host through a redirect, and browsers withhold
  `Strict` cookies from every request of such a chain). The value is a second random token;
  only its hash is stored.
- **Lifetime.** 30 minutes from redemption, never past the issuing session's absolute
  expiry, and only while that session is neither expired nor idle (D10: 30 minutes without a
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

### D105 — One-click stock admin (extends D76, D72, D29)

**Choice.** **Open PocketBase Admin** lands on the stock dashboard already signed in, through
PocketBase's own sign-in, as the app's managed superuser (D119, which also defines the eligible
apps). There is no setting or toggle. Any other app gets D76 exactly as before. The shipped
dashboard is stock and untouched; its normal login stays available.

- **Who can start it.** Exactly who can open the admin under D76: a host dashboard session
  mints a code (CSRF + `Origin`), the code redeems once within 60 seconds for that app, and the
  grant cookie (30 minutes, never past the session) gates every `/_` path. Nothing widens it.
- **The handoff.** Redeeming the code for an eligible app also issues a **ticket** held in
  gateway memory: bound to the app and to that grant cookie's hash, valid 30 seconds, consumed
  by its first use. It sends the browser to `/_/handoff/start`, which sits inside the reserved
  `/_` (the D29 gate and the D76 grant apply). The gateway then consumes the ticket, checks the
  app's PocketBase version is one the handoff was tested against (`TESTED_VERSIONS`; 0.43.1 and 0.43.3),
  opens the managed credential and posts it to the worker's own
  `/api/collections/_superusers/auth-with-password` over the worker loopback. The answer is
  PocketBase's ordinary one: its password and **MFA** policy decide, and it issues its ordinary
  **refreshable** `auth` token and record. The gateway returns a small page (`no-store`,
  `no-referrer`, `nosniff`, a nonce-only CSP) that writes that session into the stock bundle's
  own auth-store entry and goes to `/_/`. From there the bundle's native `auth-refresh`
  renews it. Writing that entry is the one integration point and is bundle-version-specific,
  which is why the version is gated. No MFA step, password policy or token rule is bypassed or
  imitated.
- **Fallback.** Anything else — an ineligible app, an untested PocketBase
  version, MFA required, the sign-in refused, a spent, expired, wrong-app or missing ticket, the
  worker not answering — is `303` to the stock `/_/` sign-in. Nothing is revealed about why.
- **The stored named credential.** The platform still keeps the latest superuser credential a host
  supplied (`create app` with `superuser`, or `POST /api/v1/apps/{id}/superusers`), one per app,
  sealed with the platform key and bound to the app. Nothing reads it since D119. It is never
  returned, logged, exported or put in a worker's environment, and is deleted with the app, when
  managed access is removed (D110), or when a native superuser of the app is edited or deleted
  through the platform API (D69).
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
  can open the native admin (D76) and read, create and change superusers (D69).
- **Also fixed here.** The gateway used to forward a request with no body (the stock dashboard's
  `auth-refresh`) as an empty chunked stream, which PocketBase answers `400`. It is now forwarded
  as a known-empty body; nonempty and streamed bodies, GET/HEAD handling and the rule that a
  write is never replayed are unchanged (D89).

### D119 — One-click admin signs in as the managed superuser (amends D105)

D105's one-click sign-in used a sealed named superuser, so apps without one (including every
app that predates it) got the stock login. It now uses the app's platform-managed superuser
(D42, D110). Nothing else about D105 changes: the D76 grant, the single-use 30-second ticket,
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

### D126 — Partial release uploads

Send a plain tar with a fresh manifest and changes. Set `X-Release-Base` to
`<version> <content_hash> [folder ...]` from the same app. Each listed native
folder is replaced in full, including removal of omitted files. Elsewhere only
exact file paths are overwritten. The server checks the base under the publication
lock, validates the combined tree and stores a standalone immutable release.
Omit the header for an ordinary complete upload. D8 applies to the result.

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
  mismatch; a version with an archived location in the lock (D146) tries that last. If every
  location fails, nothing is installed (D137).
- The mirror is not trusted: both sources' bytes pass the same pinned SHA-256, extraction and
  cache path. A second source adds availability, never a second accepted digest.
- Upstream stays the origin of new releases: their checksums are read from it before they are
  published to the mirror.
- Publishing is an explicit operator step (`scripts/publish-runtimes.sh`) with the operator's own
  credential; none is stored. A published release is never replaced.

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
backup and restore are in [credentials.md](../reference/credentials.md).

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
  the bundled version (D9), from the standard layout (`pb_hooks`,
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
     bundled version (D9).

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

### D15 — First activation of a disabled or empty app

- **Empty (undeployed) app**: normal activation without a revert target.
- **Disabled app**: the release is started privately for validation (no
  route, no traffic), then stopped. On success the release becomes active and
  the mode stays `disabled` until `POST /enable` (D79) or `PLATFORM_MODE`.
  Failure is reported like any other.
- Validation always starts a worker, even for dormant on-demand apps; the
  validated worker is then stopped for on-demand apps (it will wake on the
  next request) and kept for always-on apps.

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
- **`POST /apps/{id}/restart`** (host only): `409 operation_in_progress`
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
| CPU | observed only | sampled `cpu_percent`, no limit; `GOMAXPROCS=2` |

- `RLIMIT_FSIZE` is 64 GiB (D121). It only stops a runaway single file: a worker that
  passes it is killed with SIGXFSZ. The per-app allowance is the budget.
- Sampling framework: one loop (the reconciler tick) samples RSS and CPU of
  running workers from `/proc/<pid>` (the launcher `exec`s PocketBase).
  The target intervals are 2 s for RSS/CPU and 60 s for storage. A *hard* limit
  rejects at admission; a *reactive* limit only logs, flags and (D37)
  terminates, always behind the D30 cooldown. Nothing here is called a
  quota.
- No metrics history: only the latest sample is kept.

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
- **CPU:** observed only (`cpu_percent`); `GOMAXPROCS=2` bounds Go's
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
- **Backups (amends D59).** `app.backup_failed` (kind `backup_failed`, default off) reports a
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
[production](../reference/operations.md#isolation) for recovery.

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
[production](../reference/operations.md#isolation). Those layers were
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
  [production](../reference/operations.md#devshm-isolation)) and app code must keep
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
- **Never logged**: credentials, tokens, key material, cookies or CSRF tokens. Key and session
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
  - Keys: `host.key_created`, `host.key_rotated`, `host.key_revoked` (metadata only).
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
    `host.app_cron_wake_missed`, `host.app_backup_failed`.
  - Not mirrored (too frequent, and still in the app's own log): cooldowns, dropped output,
    late cron wakes, egress blocks and egress-broker failures, app log clears (reported as
    `host.app_logs_cleared` instead).
- **Scope**: logging only. App logs, D34 event names, notification delivery, retention and
  lifecycle behaviour are unchanged. An entry is lost, not queued, when the writer queue is full.
  Startup `eprintln!` lines and the `*_ready` lines stay on stderr/stdout as before.

## Notifications and mail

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

### D59 — Local ZIP backups with a deliberate, staged same-app restore

What a backup is, how one is taken and how a restore replaces an app. Contents and credentials are
D80's, policy and permissions D83's, the remote destination D106's, and identity D112's and D113's.

- **One archive per backup.** A complete copy of one app's active release and, by choice, its data
  and variables, taken together. Local archives are plain ZIP files under `<data>/backups`, full
  copies without deduplication, bounded by count.
- **Location.** `<data>/backups/<app id>/<trigger>/<backup id>.zip`, with the trigger `manual`,
  `scheduled` or `pre_activation` and a random 64-character hex ID. The directory is outside every
  app directory and outside every backup.
- **Taken from a stopped app.** The capture holds the app's operation lock in `maintenance`: new
  requests are refused, another deploy or restore gets `409 operation_in_progress`, ordinary
  requests drain for at most 5 s and the worker is stopped with its normal graceful signal. A drain
  that does not finish skips a scheduled backup and aborts an activation, with the app left as it
  was.
- **Never included.** The platform database, host keys and credentials, platform logs, `tmp`, other
  apps, inactive releases, the `backups` directory and external storage an app points at.
- **Published only when complete.** The archive is written to a private `.incoming-<id>.zip` (mode
  0600), flushed, reopened and checked with the rules restore applies, then renamed and the
  directory synced. An error removes the incoming file and records the failure; the previous
  archive is untouched. Startup removes stray incoming files, archives without a history row and
  archives of apps that no longer exist.
- **Bounds.** Free space, the time limit and the file count (D133). The free-space floor applies to
  every write. Rotation runs only after a verified archive is published, and deletes history rows before
  files.
- **Before a deploy.** When the deploy policy covers the app (D83), activation first captures the
  release and data it is about to replace, after the drain and stop. A failure aborts the activation
  (`activation_failed`, `stage: "snapshot"`) and restarts the previous release. A first deploy has
  nothing to capture.
- **Restore is deliberate.** `POST /api/v1/apps/{id}/restores` needs the exact ID of an archive
  recorded for that app and `confirm: true`; anything else is `404 backup_not_found`. The archive is
  extracted to a private staging directory and checked before any rename: format, app, release,
  runtime (D84), every file's digest, `PRAGMA integrity_check` on `data.db` (D91) and the release
  tree's content hash (D8, D81). Then `pb_data` is swapped and the active release is set to the
  archive's.
- **Readiness decides.** The restored pair must start and pass the readiness check. On success the
  app returns to its previous running, sleeping or disabled state. On failure or interruption the
  original data and release come back together: data is never rolled back without its code, and a
  failed activation never rolls back data. An interrupted restore is undone at startup.
- **Confidentiality.** Archives are **unencrypted** and as sensitive as `pb_data`: account records,
  password hashes and, with variables, plaintext secrets. They are mode 0600 in 0700 directories
  that workers cannot read. The operator must protect the data mount and every copy.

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
  of `src/cron.rs`, read in the host timezone: `TZ` through libc, UTC when none is
  configured, shown with every schedule), an app selector (all apps, including apps
  created later; only the listed apps; or all but the listed apps), Variables and Data
  switches (both on by default; the core is always in), a count kept per app and an
  enabled flag. The dashboard's calendar editor only writes the cron expression.
- **Clock and persistence.** Each schedule stores a cursor, the last moment it ran or was
  created or re-enabled or re-timed. A schedule is due when the first cron match after
  its cursor has arrived, so a restart neither forgets nor repeats a run, a run missed
  while the gateway was down happens once, and a re-enabled schedule never fires a
  backlog. Due schedules run one after another under one lock (Run Now takes the same
  lock and answers `409 backup_in_progress` instead of waiting). Within a run each app
  goes through the unchanged offline capture (operation lock, maintenance, quiet-window
  drain, lifecycle logs). A busy app is a logged skip, a failure is recorded and the
  next app still runs; the schedule keeps `last_run_at`, `last_result` (`ok`, `failed`
  when any app failed, `skipped` when every app was busy) and a one-line detail.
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
ZIP is a sensitive plaintext copy. See [production](../reference/production.md).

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

### D73 — Telegram messages are formatted; the other channels keep the plain body (superseded by D134)

Superseded. Every channel sends the same words (D134).
The original record is in the [archive](decision-archive.md#d73--telegram-messages-are-formatted-the-other-channels-keep-the-plain-body).

### D94 — Trusted add-ons and the private PDF Reader channel (superseded by D103)

Superseded. The platform runs no add-ons (D103).
The original record is in the [archive](decision-archive.md#d94--trusted-add-ons-and-the-private-pdf-reader-channel-superseded-by-d103).

### D103 — Remove the bundled extension runtime (supersedes the extension decisions)

The platform ships and runs no bundled extensions. The routes under `/api/v1/extensions` and
`/api/v1/apps/{id}/extensions` answer `404 not_found`. A manifest that carries `extensions` is
refused like any unknown field (`manifest_invalid`), and an archived `PLATFORM_ADDON_PDF_READER`
setting like any unknown `PLATFORM_` setting (`reserved_variable`). Schema step 22 drops the old
tables; steps 20 and 21 keep their numbers and SQL so older databases can still be upgraded.
The original record is in the [archive](decision-archive.md#d103--remove-the-bundled-extension-runtime-supersedes-the-extension-decisions).

### D107 — Fast deploy with ZIP fallback (superseded by D112)

Superseded. A required deploy backup always finishes before activation (D112); there is no
`fast_deploy`.
The original record is in the [archive](decision-archive.md#d107--fast-deploy-with-zip-fallback-superseded-by-d112).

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
UUID without granting execution. See [production](../reference/production.md#custom-pocketbase-releases).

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

- **The zone cannot be read.** PocketBase (0.42.3, 0.43.1, 0.43.3) has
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

### D144 — A host timezone setting (amends D59, D83)

- **Setting.** `timezone` on `PATCH /api/v1/host/settings`: an IANA name, or null (default) for
  the server's zone (`TZ`, else UTC). The zone database is built into the binary.
- **Used by.** Backup schedule crons and previews, and every time the dashboard shows or takes.
  `GET /api/v1/info` reports it to authenticated callers. API timestamps stay UTC.
- **Change.** Each schedule restarts from now, so moving zones never starts a backup early.
- **Not used by.** PocketBase app cron jobs, which the app owns and run in UTC.

### D145 — App WebSockets (amends D68, D91 and D121)

The only supported upgrade is an HTTP/1.1 WebSocket GET on an app host.
The gateway checks the version 13 handshake and the worker's accept value,
then relays bytes with bounded buffers. The app authenticates the connection,
checks Origin and negotiates protocols and extensions. Management accepts no
upgrades. No new permission, listener or app setting is needed.

A successful handshake exchanges request slots for the same app and host
stream slots as SSE. The existing `sse_streams` field counts both. Worker
shutdown ends the connection, including when a peer has stopped reading.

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
