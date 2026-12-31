# Changelog

The server is an unreleased candidate. **No final server release is tagged, published or deployed.**

Releases publish the image for linux/amd64 and linux/arm64 to
`ghcr.io/dellarb/cargopants`, with `latest` moving to each stable release (and to pre-releases until
the first stable release exists). The README quick start pulls `latest`; the product is in
development until the first release is tagged.

One release per tag `v<version>`: its GitHub release carries the image reference and the CLI
assets (six binaries, `install.sh`, `install.ps1`, licences and `SHA256SUMS`). A tag core must
match the versions in `Cargo.toml` and `cli/Cargo.toml`. The installers download from their own
release tag.

## Unreleased

- **The agent prompt no longer contains your key.** It carries a one-time claim code, valid for
  15 minutes, that the agent exchanges for a second key saved to a private file. Rotate an
  existing app key to use this (D159).

## v0.1.0-beta.4

- **A deploy prints an address that opens.** On the LAN quick start the CLI printed the app's
  internal `.localhost` name; it now prints the temporary LAN address the dashboard links to,
  with its scheme and port. Configured domains keep their `https://` address (D158).
- **Release versions show as `v1.2.3`.** A version stored with its own `v` is no longer shown as
  `vv1.2.3`, and a long version stays on one line; the stored version is unchanged.
- **The upload dialog keeps Upload in view and shows what a ZIP contains.** Choosing a ZIP shows
  its version, PocketBase version and folders instead of hiding them, and the dialog's buttons
  stay on screen at laptop size and on a phone.
- **Plainer sign-in and first-run text.** The sign-in note and the trial banner say where the key
  is and what a trial can do, keeping the `BASE_DOMAIN`, HTTPS and Compose hints.
- **The key dialog explains its columns.** Each permission column has a short gloss, and the
  key wizard's new-app button says it makes an app.
- **Storage without an allowance reads as composition.** The Resources storage bar is labelled
  "Storage used" and its note says there is no limit, instead of looking like a nearly full disk.

- **ZIP uploads show the required layout.** The upload dialog includes a short packaging guide
  and a sample ZIP you can download from the server.

- **Public previews run apart from the app.** The Cloudflare connector used the shared app's own
  system user, outside that app's sandbox. It now has a user of its own, so on a host without
  Landlock app code cannot interfere with it. To avoid this on beta.3, set
  `DISABLE_CLOUDFLARE_PREVIEW=true` (D154).
- **Restoring a disabled app ends its preview.** Restoring a backup taken while the app was disabled
  left its public link open. It now closes, as it does when you disable the app.
- **Permanent hosting advice is complete.** The README and the startup notice now say that a real
  install needs HTTPS-only sign-in cookies, which the supplied `compose.yaml` sets (D128).
- **The CLI works with the LAN quick start.** `cargopants link`, `push`, `deploy` and `pull` accept a
  plain-HTTP private LAN address such as `http://192.168.1.20:8080` and warn that the key and code
  travel unencrypted on that network; other addresses still need HTTPS (D157).
- **Previews are recorded in the host log.** Starting and ending a public preview now writes an
  entry with the app id and time (D156).

## v0.1.0-beta.3

- **Temporary Cloudflare previews.** On an app's page in the dashboard, a host admin can choose
  **Share preview** to give a deployed app a public HTTPS link through a Cloudflare Quick Tunnel;
  **Stop sharing** closes it. The link is bound to that one app and ends with the tunnel. See
  [public previews](docs/addresses.md#public-previews).
- **Steadier CPU reading.** The dashboard's app CPU column and gauge now report a 30-second moving
  average instead of the last 2 seconds, so an app that handles a request every few seconds no
  longer flickers between idle and busy. 100% still means one logical core (D155).
- **Clearer first run on a LAN.** Each app row and its detail page have an **Open app** button and
  the full clickable address; a sleeping on-demand app reads **ready**; the dashboard says
  **management key**; the setup banner on an unset address is a warning. The README quick start is
  a numbered set of steps that states the network exposure.
- **App ID field accepts pastes.** The New app ID field now removes invalid characters from a
  paste, dictation or autofill and says what it removed, instead of rejecting the whole insertion.
- **Installer URLs name this release.** `install.sh` and `install.ps1` below install this tag;
  GitHub's `releases/latest` never serves a pre-release (D153).

## CLI 0.1.0

- Prebuilt `cargopants` client for Linux, macOS and Windows (x64 and ARM64) with checksum-pinned
  one-line installers, attached to each release tag with the server image. Install with
  `https://github.com/dellarb/cargopants/releases/download/v0.1.0-beta.3/install.sh` or `install.ps1`
  (D153).
  See [the command-line guide](docs/cli.md).

## V1 candidate (decisions D1–D151)

- **Easier first run.** Apps have an **Open app** button and a full clickable address. A sleeping
  on-demand app reads **ready**. The dashboard says **management key**, and the LAN notice and README
  quick start are shorter and clearer.
- **No default container CPU or memory cap.** The supplied `compose.yaml` no longer sets `mem_limit`,
  `memswap_limit` or `cpus`, so it runs on a 1-vCPU host. Cargo Pants' own limits still apply; operators
  who want a cap can add the [optional Compose limits](docs/limits.md#optional-container-resource-limits).
- **One address setting (D151).** `BASE_DOMAIN=mydomain.com` puts apps at `app1.mydomain.com` and the dashboard at
  `cargopants.mydomain.com`, so one wildcard covers everything. `MANAGEMENT_HOST` is now optional. Installs that
  already set it don't change. With neither set, the local address is now `cargopants.localhost` instead of
  `manage.localhost`.
- **Plainer docs.** Each page now covers one job, without decision numbers. New pages explain
  [which addresses your apps get](docs/addresses.md) and list [every setting](docs/settings.md).
  `docs/reference/` is gone: guides are in `docs/`, engineering detail in `docs/internals/`.
- **Clearer agent guide.** Both guides now show this server's management URL, and cover
  first deploys, `curl`, data access and a sample migration.
- **Bundled SQLite updated** to 3.54 or later (`rusqlite` 0.41) for RUSTSEC-2026-0459: a crafted
  database and write-ahead log could make the gateway read back its own memory.
- **The image carries its licences.** The project licence, third-party notices and Rust crate
  licence texts are in `/usr/share/doc/`.
- **Deleting an app deletes its own keys (D149).** A key that reached only that app, and
  cannot create apps, is removed with it; the dashboard names it in the confirmation.
- **WebSockets (D145).** The HTTP/1 listener now hands upgraded app connections to the proxy so data can flow after the handshake.
- **PocketBase runtime security floor (D148).** The catalogue is now 0.41.1 (minimum),
  0.42.3, 0.43.1 and 0.43.3 (the default for new apps). 0.39.11 and 0.40.6 were tested
  and withdrew because their prebuilt binaries are on older Go toolchains and
  `golang.org/x/net` versions with published advisories; the dashboard, API and installer
  no longer offer them, and a host whose app is still pinned to one refuses to start until
  that app is upgraded on its current host. Each version's record lists its test evidence
  and the remaining advisories (0.42.3 and 0.41.1 carry two CPU-only Go `net/http`
  findings; 0.43.1 and 0.43.3 carry none of them). The per-version archived download
  location is gone: every supported release downloads from the public mirror first, the
  official site second, and each zip is checked against the pinned SHA-256 before it is
  cached (no binary ships in the image; a cached runtime works offline).
- **The gateway speaks HTTP/1 only (D148).** Both listeners accept HTTP/1, and the forward
  hop to an app's PocketBase worker is HTTP/1.1; HTTP/2 is no longer compiled in. A client
  that negotiates HTTP/2 with the HTTPS edge (stock Caddy) is served by the edge, which
  forwards HTTP/1.1. Forwarded addresses and headers behave as before.

- **Custom Go apps are easier to package.** `examples/custom-runtime/` has a one-file adapter for an
  existing PocketBase app, a packaging script that preflights the build the way activation does, and
  a guide to setting up the first administrator. A rejected runtime now says which check failed.
- **Host timezone (D144).** A new host setting picks the zone backup schedules run in and the
  dashboard shows times in. Unset keeps the server's zone, as before.
- **A smaller gateway.** The binary is built for size and links one TLS library instead of two, which
  lowers idle memory. Host mail and notifications now use the same TLS library as webhooks. It does
  not support mail servers whose certificate uses a P-521 key.
- **Memory is given back after large uploads and backups.** The gateway could stay tens of megabytes
  larger while idle.
- **Faster small responses on reused connections.** Each request on a kept-alive connection, as
  reverse proxies use, no longer waits about 40 ms.
- **Hand an app to a cold agent (D143).** A key with Upload code or Deploy & manage can download
  the current or any earlier release. Releases may include a `source/` folder for the frontend
  source. Upload-only keys issued before this can now read their app's code.
- **Security: importing can no longer grant host-only settings (D142).** A key with only Create
  apps could import an archive that turned on LAN egress, the public PocketBase dashboard or other
  host settings. Such imports now get the host's app defaults. Host imports are unchanged. Review
  apps that an app-set key imported earlier.
- **Cron timezones are no longer slept through (D141).** An app that calls
  `$app.cron().setTimezone()` is kept awake while it has jobs; before, it could be woken at the UTC
  time and miss them.
- **Cron jobs added and removed at runtime (D140).** An app is kept awake only while a runtime job is
  registered, then sleeps again. Removed or changed startup jobs no longer cause a stale wake, and
  named timezones such as `Australia/Perth` load inside the sandbox.
- **A first run with nothing to configure (D139).** `docker compose up` works with no hostname and no
  key: the dashboard is at `http://manage.localhost:8080` and a generated sign-in key is printed once
  in the log. Existing installs keep their hostname and keys.
- **A friendlier start (D139).** An empty dashboard offers a one-click sample, your own app or an
  agent key. **New app** asks for a name, then what goes in it. The first upload can deploy straight
  away. Browsers see a proper page for an empty app or an unknown address.
- **App links keep the port** on a plain-HTTP install. They pointed at port 80 before.
- **Shorter docs and agent guide (D139).** The guides are now Install, Deploy, Back up and upgrade, and
  Troubleshooting; the rest is under `docs/internals`. `/SKILL.md` covers a normal
  deploy, and `/SKILL-reference.md` has the detail.

- **The image no longer contains PocketBase (D137).** Each supported version is downloaded
  from the project's public mirror when first needed, verified against its pinned SHA-256 and cached in
  the data directory. The server needs outbound HTTPS once per version, and the data mount must
  permit execution. A failed download answers `503 runtime_unavailable` and changes nothing. If the mirror
  fails, the same file comes from the official site, checked the same way (D138).

- **Deploy keys can upgrade their app's PocketBase (D136).** `POST /apps/{id}/runtime-upgrade`
  no longer needs a host key. Restoring the checkpoint still does.

- **PocketBase 0.43.3 (D84).** The newest supported runtime, and the default for new apps, is
  0.43.3; it includes the upstream files-handling security fix from 0.43.2. 0.42.3 and 0.43.1
  stay supported and existing apps keep their pins; 0.43.2 is not shipped (an upstream
  regression fixed in 0.43.3). Add a future runtime with `scripts/add-pocketbase.sh <version>`
  and its record in [docs/internals/pocketbase-versions](docs/internals/pocketbase-versions/README.md).

- **One wildcard for every app.** `examples/Caddyfile.wildcard` and a new
  [guide](docs/proxy.md#one-wildcard-for-every-app) give each new app HTTPS at
  `<app id>.<your domain>` with no change to DNS or the proxy.

- **Corrections to the guides.** The agent guide now says where to read an app's own PocketBase
  version, that a Deploy key may start and stop its app, and packs a release with any of the three
  directories missing. **If you copied a GitHub Actions template:** copy it again. The old one refused
  to deploy to an app on an older PocketBase version than the platform's newest.

- **Simpler notifications (D134).** You now get one short, plain message for every real problem, on
  every channel you set up: a crash or failed start, a failed deployment, a limit reached, low disk
  space, a failed or skipped backup, or a missed scheduled job. There are no event lists, templates or
  presets. Email needs only recipients and uses the server's host mail account. Changes to an app's
  variables and hostnames now appear in the host log. **When upgrading:**
  - Email alerts stop until you set up **Host → Email** and enter the recipients again under
    **Notifications**. The old alert mail server settings are not used.
  - Webhook and Telegram details are kept, and now receive every alert, also ones you had not selected.
  - A webhook with a body template or the ntfy preset now receives standard JSON. For ntfy, add the
    three headers shown in [alerts](docs/monitoring.md#get-alerts).
  - A custom Telegram API address is no longer supported. The API fields `events`, `smtp`, `preset`,
    `body_template` and `api_base` are refused as unknown.

- **Backups of large apps (D133).** The 3 GiB total and 1 GiB per-file limits are gone for backups
  the platform makes; free disk space and a 10-minute limit remain, and the file limit rises from
  20,000 to 200,000. A deploy, backup or upgrade that cannot fit is refused before the app is
  stopped; a deploy answers `422 deploy_backup_impossible`.

- **Apps behind the HTTPS proxy see each visitor's own address (D132).** `compose.yaml` now sets
  `TRUSTED_PROXIES=gateway`, which trusts a reverse proxy on the same machine. Before, PocketBase's
  rate limits counted all visitors as one. **When upgrading:** if you publish the port beyond
  `127.0.0.1`, put `TRUSTED_PROXIES=` in `.env` first. A value you already have there is kept.

- **One app can no longer use up every thread (D131).** Each app is held to 256 threads, and the
  container's default thread limit rises from 512 to 2,048. **When upgrading:** remove
  `PLATFORM_PIDS_LIMIT` from `.env` if you set it to 512 or less. If two existing
  installations share one machine, their apps can share this limit: move one, or reinstall it.

- **Apps recover from an unfinished operation without a restart (D130).** An app whose deploy, backup
  or restore could not record its outcome leaves maintenance within seconds; an interrupted restore
  puts the previous data back first. A fault in one app no longer stops the gateway from starting.

- **A failed deploy no longer disables the app (D129).** When the new and the previous release both
  fail to start, the app keeps its mode and serves again with the next good deploy. Activation
  answers now carry the app's `url`. **When upgrading:** an app disabled by an earlier failed deploy
  stays disabled until you enable it.

- **Plain-HTTP cookie default, a hardened Compose (D128).** `COOKIE_SECURE` now defaults to
  `false`: a trial on a laptop signs in over plain HTTP with no proxy. `compose.yaml` sets
  `COOKIE_SECURE=true` (Secure-only cookies behind an HTTPS reverse proxy) and the README has a
  **Hardened install** section for a server.

- **Upload a PocketBase folder or individual files (D126).** Review the changes
  and edit the suggested version in Releases. Deploy separately when ready.

- **One key and one Compose file (D122).** `MANAGEMENT_KEY` replaces `BOOTSTRAP_KEY`, and
  `compose.yaml` replaces `compose.production.yaml`. **When upgrading:** rename `BOOTSTRAP_KEY` to
  `MANAGEMENT_KEY` and keep its value (your key keeps working either way), and use `compose.yaml`.
  Published images need no edits to it. `examples/Caddyfile` is a tested HTTPS proxy.
- **Upgrade PocketBase without a new upload (D123).** An upgrade keeps the app's current release
  unless you pick another.
- **Suggested app limit (D124).** The Host page shows how many awake apps fit the host's memory.
- **The image builds from a fresh clone.** The build needed a `build/` directory that is not in Git, so
  the README quick start failed on a machine that had never run the tests.
- **Final name.** The product is Cargo Pants. Technical names stay `cargopants`; keys issued under
  the earlier name keep working.
- **One trust statement.** The threat model says once what the platform assumes and promises. The
  docs now say correctly that new apps start with outbound network access on.
- **Shorter production guide.** Install, limits, backup, upgrade and rollback on one page; the detail
  is in the operations and backup references.
- **Releases wait for every test.** Publishing an image now needs the complete suite, including the
  slow tests and the install rehearsals. Every push runs all fast end-to-end groups.
- **Limits sized for real traffic (D121).** An app serves up to 128 requests at once (was 16) and
  the host 1,024 (was 128); beyond that a request waits up to 5 s before `503 capacity` with
  `Retry-After`. Downloads longer than `PLATFORM_EXEC_TIMEOUT` work as long as data keeps moving.
  A single file may be 64 GiB (was 2 GiB).
- **One email client (D125).** Notification email uses the same client as the mail relay, with the
  same retry rule. It now trusts the system's certificates, so a private CA works through
  `SSL_CERT_FILE`.
- **Dashboard.** Notices sit bottom left, can be closed and never cover a row's buttons. The
  schedule table fits at 1280 px.

- **Host log (D120).** A **Logs** page in the dashboard's top bar (and `GET`/`DELETE
  /api/v1/host/logs`) records host-level events: start and stop, sign-ins, key, app and settings
  changes, and every app's start, stop, crash and eviction with its reason. Each entry is also
  written to the container's stdout as a JSON line, so `docker logs` and any Docker logging driver
  (including `syslog`) receive it. No new setting; it uses the existing log size and retention.

- **One-click PocketBase admin uses the managed superuser (D119).** **Open PocketBase Admin** signs
  in as the app's platform-managed superuser, so an app no longer needs a separate named superuser;
  existing and new apps with healthy managed access get it. Same D76 grant, tested-version gate,
  PocketBase sign-in (MFA and password rules apply) and normal-login fallback. The attempt names the
  initiating key and session in the app log. No new setting.

- **Brand in the dashboard and docs (D117).** The dashboard shows the logo, favicon, touch icon and
  web manifest, and uses the brand palette in light and dark. The README and `docs/brand/` carry the
  full brand set.
- **Dashboard no longer trips PocketBase's sign-in rate limit (D114).** The managed superuser
  token is reused for up to five minutes instead of signing in on every operation, a PocketBase
  429 is reported as `rate_limited` with `Retry-After`, and the app log records why an
  operation was refused.

- **Portable backup identity (D112).** Browse Restic snapshots by application UUID
  and recover a copy with a fresh history on any host. Required deploy backups
  now always finish at the selected destination before activation.
- **Interrupted managed-access changes recover themselves (D111).** Creating or removing managed
  access records the desired state and a pending marker first and clears it last. The reconcile loop
  resumes pending apps only (also after a host restart), skips busy apps, retries with a bounded
  backoff, and reports `managed_access_pending` (`needs_attention` for identity conflicts and
  persistent failures). Removal stays fail-closed while cleanup is pending.

- **Managed PocketBase access per app (D110).** Host Settings → Application defaults has a
  Managed PocketBase access default (on), copied into each new app, which can be created with
  access off (stock PocketBase, no managed account). App Settings shows the state and, for a host,
  Create or Remove managed access; removal ends one-click admin, host mail and the account only
  and keeps human superusers, data and settings encryption. Users, data, settings and email
  controls stay visible and disabled while off, and the API answers `409 managed_access_disabled`.

- **Opt-in managed mail (D108).** Host Settings → Email saves one authenticated TLS upstream and
  one From address, with a test email. An app's Settings → Email can then switch to host mail:
  the stock PocketBase SMTP and sender settings point at a loopback-only relay inside the
  gateway with a per-app revocable credential, the app's own SMTP settings are replaced (and disabled on switching off), and the egress broker opens only that relay port. Off and invisible to apps
  until configured; no queue, retry or exposed SMTP port.

- **Gateway fix: bodyless POST/PUT/PATCH/DELETE reach PocketBase as an empty body.** A request
  with no body (the stock dashboard's `auth-refresh`) was re-framed as an empty chunked stream,
  which PocketBase's JSON handler refuses with 400, so the dashboard's session renewal failed
  through the gateway. It is now forwarded as a known-empty body (`Content-Length: 0`); nonempty
  and streamed bodies, GET/HEAD handling and the no-replay rule for writes are unchanged.

- **Agent onboarding: the first five minutes from a management URL and a scoped key.** `/SKILL.md`
  now opens with two short first-run paths (Deploy to an existing app; Create an app, then deploy
  when the key holds the Create apps duty), starting at `GET /api/v1/info` to read the key's
  effective scope and app IDs, then packaging a minimal release, uploading, activating only when
  `deploy` is held (an upload-only key stops at staging), and verifying the live app; host-admin
  examples stay below in the operator appendix. The sign-in page carries a quiet footnote naming
  the guide URL, the management URL and the two paths, and the key-creation wizard's "shown once"
  box adds a **Copy agent instructions** action with the exact management URL, guide URL and
  intended scope, never the token. No API or MCP change.

- **One-click PocketBase admin (D105, default for eligible apps; no flag).** **Open PocketBase
  Admin** lands in the stock dashboard already signed in as the app's named superuser: the
  gateway uses PocketBase's own password sign-in (so MFA and every stock rule apply), hands the
  browser the ordinary refreshable session, and the stock bundle renews it natively. Needs the
  D76 host grant plus a single-use, 30-second, app- and grant-bound ticket. An app is eligible
  with a stored named superuser (from `create app` or `POST /superusers`) on a tested PocketBase
  version; everything else, and MFA or any failure, uses the normal PocketBase login. The sealed
  password is deleted with the app, on native superuser edit/delete and when PocketBase refuses
  it. A session PocketBase already issued outlives dashboard sign-out until it expires (D105).

- **Bundled extension runtime removed (D103).** The platform no longer ships or runs the bundled
  trusted extension runtime introduced earlier (the catalogue, host enablement, per-app
  grants and declines, the private channel, the workspace invocation, release manifest
  `extensions` declarations and promotion approval are gone, as are the worker crates, the
  PDFium library, the Python document worker and the extension licences in the image
  (`/usr/local/libexec/extensions` no longer exists). The routes `GET /api/v1/extensions`,
  `PATCH /api/v1/extensions/{extension}`, `GET /api/v1/apps/{id}/extensions`,
  `PUT|DELETE /api/v1/apps/{id}/extensions/{extension}` and
  `PUT|DELETE /api/v1/apps/{id}/extensions/{extension}/decline` are removed (`404 not_found`);
  the app object loses `unsatisfied_extensions` and `pending_extensions`, a release loses
  `extensions`, and `PUT /active` takes only `version` again. The worker variables
  `PLATFORM_EXTENSION_URL` and `PLATFORM_APP_WORKSPACE_DIR` and the setting
  `EXTENSION_TIMEOUT_SECONDS` are gone, and the dashboard's Extensions page, app tab and
  release column are removed. Upgrade is automatic: migration 22 drops the extension tables
  (`extension_grants`, `extension_settings`, `extension_declines`,
  `legacy_release_extensions`) and the pre-extension `PLATFORM_ADDON_PDF_READER` setting;
  every other table and all app data (`pb_data`) are untouched. A manifest that still
  carries `extensions` or an archive carrying `PLATFORM_ADDON_PDF_READER` is refused like any
  other unknown field or setting. Stock
  PocketBase, egress, hostnames, backups, portability, notifications and keys are unchanged.

- Import on an app's page is tied to that app (D93). `POST /apps/{id}/backups/import` verifies an
  uploaded archive of this app and adds it to its backups; Restore applies it. No new app ID or
  hostnames, and the same name is not an error. An archive of another app is refused and pointed
  to the Apps page Import. No migration.

- Deploy keys manage an app's external custom hostnames (D92). `POST /apps/{id}/hostnames`,
  `DELETE /apps/{id}/hostnames/{hostname}` and `PUT /apps/{id}/primary-hostname` also accept
  app keys holding Deploy on the addressed app, including one that created the app through
  the `create_apps` duty; no new permission or setting. The effective app base and every
  subdomain of it (compared at DNS label boundaries) are off-limits to app keys with
  `403 forbidden_scope`; the generated `<app-id>.<base>` name always routes. Removing the
  primary external name resets the primary to the generated name in the same transaction.
  Host keys keep every right they had.

- Production-readiness audit fixes (D91). The gateway raises its open-file limit and bounds
  open realtime streams (`503 capacity` past the bound); a worker holding only streams can be
  evicted; a trickled upload times out (`408`); storage measurement and deletion cope with
  directory trees nested past `PATH_MAX`; one stuck leftover no longer stops startup; failed
  or skipped backups send the new `backup_failed` notification kind (a partly skipped schedule
  run records `skipped`); a restored or imported database is checked in an unprivileged child;
  and app `Set-Cookie` headers lose their `Domain` attribute. No migration.

- The largest app request body is a host setting (D90), `request_body_max_bytes`, default
  128 MiB (range 1 MiB to 1 GiB), live on the API and the dashboard Host page. It replaces the
  fixed 8 MiB bound from D89 for every method except GET and HEAD, which stay at 8 MiB. Existing
  installs get 128 MiB without a migration.

- App traffic holds up under realtime and uploads (D89). An open realtime (SSE) connection
  no longer keeps one of the app's 16 request slots, so open browser tabs can no longer make
  an app answer `503 capacity`. Request bodies other than GET/HEAD are streamed to the app
  instead of being held in memory: the bound is a host setting (D90), a slow upload may take as long as
  it keeps sending (at most 30 s between chunks), and the app's response deadline starts
  once the body is sent. No migration, no setting.

- Unknown hosts can redirect (D88). Two host settings, `unknown_app_redirect_url`
  (a name under the app base that no app serves, e.g. an unconfigured
  `app1.<base>`) and `unknown_host_redirect_url` (any other unserved host), each
  take a fixed absolute http(s) URL. Set, the gateway answers `302` with
  `no-store` and nothing from the request appended; null (the default) keeps
  `404 unknown_host`. Live, on `GET/PATCH /api/v1/host/settings` and the
  dashboard Host page; no migration.

- Release upload also accepts tar.gz and plain tar (D87). `POST /apps/{id}/releases`
  takes the same release tree as a ZIP, a gzipped tar or a tar, with identical layout,
  manifest, path-safety, duplicate and size rules and the same D8 content hash, so
  Linux-native packaging (`tar -czf`) needs no ZIP tool. Tar entry names may carry a
  `./` prefix; sparse entries and pax size overrides are refused. Platform-written
  backup/import archives stay ZIP.

- Manual release promotion (D85). **Upload Releases** is a new, independent app permission:
  it uploads an immutable release bundle and never runs it, so a CI key can stage a build
  without being able to deploy it. **Deploy** alone promotes (activates) a staged release,
  with the same backup, health check and rollback as before. A release that was never
  active shows as **Staged** with a **Promote** button. Either permission reads the app
  detail, release list and active version. Existing keys that held Deploy gain Upload
  Releases, Administer App includes it, and a created app grants its creator both. The
  dashboard now says DB Read, DB Edit and Administer App; the API names are unchanged.

- Per-app PocketBase runtimes (D84). The image bundles a checksum-verified catalogue
  (0.42.3 and 0.43.1) and every app is pinned to one exact version: chosen at creation (API
  `pocketbase`, dashboard select; default the newest; scoped app-creating keys too), carried
  by an imported archive, and never changed by an image upgrade. Existing apps are pinned to
  0.43.1, the version they ran. Every PocketBase invocation (workers, provisioning, managed
  identities, cron discovery) runs the app's pinned binary. Releases start only on their
  app's pin; upload also accepts a newer supported version (`runnable: false`) to prepare a
  host-only **Upgrade PocketBase** (`POST /apps/{id}/runtime-upgrade`), which takes a
  verified checkpoint, restores it onto the new runtime and release, and puts everything
  back if it does not start. Backups record their version, and restoring their data returns
  the app to it. An image that lacks a pinned version refuses to start.
  `GET /api/v1/info` adds `pocketbase_versions`; apps, releases, backups and restores report
  their versions.

- Backup policy is host-level (D83). A **Backups** page holds scheduled backups (a calendar
  editor writing cron, an app selector with all / include / exclude, variables and data,
  a count kept per app), the deploy backup policy (on by default, every app, three kept) and
  one history of every app's archives with filters and total storage. Per-app backup
  settings are gone, and an app's page keeps Create backup, Import and its own history
  beside a read-only list of the policies that apply. Backups have three types (Manual,
  Scheduled, Deploy), editable notes that never rewrite the archive, and a schedule ID;
  retention is per schedule and app, per app for Deploy, and never for Manual. An app key
  with Administer manages its own app's backups completely. Old interval schedules are not
  migrated; existing archives stay (pre-activation ones are Deploy). Removed:
  `PATCH /apps/{id}/backups` and the `trigger`, `settings`, `status` and `store` fields;
  added: `/backup-schedules`, `/backup-deploy`, `GET /backups`, `PATCH …/backups/{backup}`.

- Export and backup are one thing (D80). The Backups card is a table of archives with
  **Backup settings** (a dialog), **Create backup** and **Import** above it; each row has
  **Download**, **Restore** and **Delete**, and the separate Export card is gone. An archive
  always holds the active release and the app settings, plus two parts you choose per
  archive and per automatic trigger: the **variables** (plaintext, secrets included) and the
  **data** (`pb_data`), both on by default. There is no passphrase: archives are plain ZIPs
  that you protect yourself. Restore can take the data, the variables or both, and import
  reads the same archive as a new app. `POST /apps/{id}/export`, the passphrase import
  option and the old export format are removed, and the `age` dependency with them; new:
  `POST /apps/{id}/backups`, `GET …/backups/{backup}/download`, `DELETE …/backups/{backup}`,
  a `manual` trigger with `keep_manual`, and per-trigger `…_variables` / `…_data` settings.

- A request the native-admin gate blocks now gets the generic `403 forbidden` (D78) instead
  of a code that named the admin policy. The status and the gate's behaviour are unchanged.

- Keys can be disabled and re-enabled (D77): the keys table has an **Enabled** checkbox
  (on by default) and `PATCH /api/v1/keys/{id}` takes `enabled`. A disabled key answers
  `401 key_disabled` and its sessions end; the Docker-supplied host key is always enabled.

- A signed-in host can always open an app's native admin (D76): **Open PocketBase Admin**
  is offered for every app whatever `PLATFORM_ADMIN_UI` says, by minting a one-time code
  (`POST /api/v1/apps/{id}/admin-access`, dashboard session only) that sets a short
  host-only grant cookie on that app's hostname. The grant lasts 30 minutes, ends with the
  issuing session, opens only the gate in front of PocketBase's own sign-in, and changes no
  policy. Everyone else still gets `403 forbidden`.

- The scoped app-key wizard's step 2 is one grid with no prose beneath it: an app is in
  the key's set exactly when at least one of its five switches is ticked (the separate
  include checkbox is gone, so an entry can no longer be addressed with no grant), the
  fifth switch is named **Full Admin** in the wizard, and every heading explains its own
  reach as a tooltip. **New app** replaces the wizard window with a one-field pane and
  returns with the app listed under the full grant. Presentation only; the API, stored
  scope and `administer_app` are unchanged.

- The keys page leads with **App keys** and puts **Host Admin Keys** below them.
  Creating a host key is titled "New Host Admin Key" and opens with a red warning
  that it can make major changes affecting all applications, pointing to an app
  key for agents or application management instead. Presentation only; no API change.

- Every worker start is told its primary public URL in `PUBLIC_URL_PRIMARY`
  (`https://<primary hostname>`, D72), so an app no longer needs a hand-kept
  `PB_PUBLIC_URL`-style variable to build absolute links. It is platform-set only (the
  name is reserved in any spelling), follows the primary at the next start without
  restarting anything, and is left unset if no valid primary is found. Existing variables
  are untouched. The launcher takes one more argument for it.

- A host can create a separate human PocketBase superuser for one app from the app's
  Users tab ("Create superuser"), the one place in the dashboard that creates a
  superuser; the app header no longer carries a second create action. They choose the
  email and password, both are discarded once submitted, and only PocketBase's own hash
  keeps it. The platform's private managed account is never shown, never used for that
  sign-in and never changed. An email that already exists stays `409 superuser_exists`,
  never a silent reset (D71).
- That action is authorized on its own (D71). Verified drift of the app's managed
  identity — its native record no longer matches the stored credential — is logged
  with the repair (rotate) and no longer refuses the request; the stored identity is
  left untouched, and every other managed failure still answers
  `409 managed_identity_conflict`.

- Telegram notifications are formatted for readability (D73): an emoji title
  with the plain-language kind and app, the producer's sentence, and one detail
  line instead of the plain-text dump with raw JSON fields. If Telegram rejects
  the formatted message, delivery resends once as plain text. Webhook and SMTP
  bodies are unchanged.

- Two fixes from the independent authorization review. An in-place key edit can no
  longer demote or expire the last live non-expiring host key: it is refused with the
  same `409 last_host_key` revocation gives (D3, D67), checked in the update's own
  transaction, while every permitted edit and host recovery is unchanged. A managed
  identity whose sealed row was stored but whose native step then failed is repaired
  by the next lazy provisioning, which re-runs PocketBase's idempotent `ensure` with
  the stored credentials instead of skipping it; a pending rotation is left alone
  (D70).

- Host settings read as a plain table: one row per variable, its value (with its
  unit) and one sentence of detail. "App base" is now "Base domain", "Max active
  workers" "Max apps running", "Storage floor" "Min host storage free", "Per-app
  retained logs" "Log max size per app", and the scheduled-sleep toggle "Sleep
  apps with scheduled jobs"; the API names (`base_domain`, …) no longer appear in
  the UI. A stored value that is not a whole MiB still says so before saving.
  The columns are now sized by CSS instead of inline styles, which the dashboard's
  CSP refused (the widths never applied and each render logged a console error);
  the same fix covers the keys tables' column widths and the backup form's number
  inputs.

- Every app has its own managed PocketBase identity by default (D70): new apps
  (with or without a human superuser, including scoped creation) and every import get
  a fresh one, with no delegated access until a host enrolls the app. Existing apps
  get theirs lazily on host superuser recovery, enrollment or rotation.

- Administer this app is the full app grant (D69): `administer_app` now holds
  Deploy, Read, Edit and Users, app settings and custom accounts, and manages the
  app's native PocketBase superusers through `/pocketbase/superusers` (list, create,
  read, update, delete; managed identity hidden and protected; audited without
  values). It is per app and never grants host access, keys, or app creation or
  deletion. Breaking: the old narrow bit is cleared by migration 12 on every stored
  key; re-issue or edit keys that need it. `GET /api/v1/info` reports the effective
  grants. The key wizard is one compact row per app with an Admin box that selects
  the ordinary grants.

- Penetration-test remediation, 2026-12-13 (D68): absolute-form, CONNECT and
  upgrade requests are refused before the `Host` header is read; a ZIP comment
  can no longer carry a second end record past archive validation (the end
  record is pinned to the canonical position, in releases and backups alike);
  start and activation failure responses and the retained log no longer carry
  the platform's filesystem paths; a drift test fails if the launcher sets an
  environment name that is not reserved; LAN egress is structurally
  subordinate to egress. The shipped Compose files mount `/dev/shm` as a
  root-owned `0700` tmpfs (no added capability). The sandbox's metadata
  exposure is measured and documented, with the deployment trust model.

- Edit a key's settings in place (D67): `PATCH /api/v1/keys/{key_id}` changes a
  live key's name, expiry and whole scope — including moving between host, one-app
  and app-set shapes and changing the app duties and cap — without issuing a new
  token, so clients already holding the key keep working and simply get the new
  permissions. The configured management key (`409 supplied_key`) and revoked or
  expired rows (`409 key_not_revoked`) are refused, and the D64 cap still counts
  every app the key reaches. The keys page gains an **Edit** button that opens the
  same two-step wizard, pre-filled from the row and saving with **Finish and save**.
- Optional LAN egress (D66): a per-app `PLATFORM_LAN_EGRESS` (`off`, default,
  or `on`; host keys only) lets the existing egress broker also admit RFC 1918
  and IPv6 unique-local destinations, and only while `PLATFORM_EGRESS` is on
  too — it never enables networking by itself. Loopback, link-local, cloud
  metadata, CGNAT, reserved ranges, the DNS-resolver exception's scope and the
  platform's own container addresses stay refused, and the check is made at
  connect time on the address the worker resolved (IPv4-mapped forms
  canonicalised). Changing it restarts a running app once, so established
  connections drop and every later connect uses the new policy; it is never
  restored from an import. The app's platform-settings card gains an
  **Allow LAN egress** control (disabled while *Outbound network* is off) and
  `GET /host/status` reports `capabilities.lan_egress`.

- Wake monitor (D40) fix: a still-pending tracked due minute now re-arms to the
  discovery's current due when the schedule changes (a first-discovered yearly
  schedule no longer pins `last_wake.due_at` after the job becomes every
  minute). `lead_seconds` is unchanged in meaning (due minus the live ready
  stamp); for a long-lived worker it is its age at that due minute. Still
  report-only; no contract change.
- Key rotation (D65): `POST /api/v1/keys/{key_id}/rotate` replaces one key's
  token in place — id, name, scope, permissions and expiry are unchanged and
  the new token is shown once — and `DELETE /api/v1/keys/{key_id}` accepts
  `{"rotate": true}` to rotate in the same step as a revocation. The previous
  token stops authenticating immediately and its sessions end. Any key shape
  can be rotated, by a host key or session only; the configured management key
  stays variable-driven (`409 supplied_key`). The keys page gains a Rotate
  control beside Revoke.

- App-operator keys (D64): an app-set key can carry optional
  `scope.app_management` duties. `create_apps` (with a positive `max_apps` or
  `unlimited`) lets it create apps, each granted Deploy only, under one atomic
  cap that counts every app the key reaches; `delete_apps` lets it delete apps
  in its own set with the usual confirmation. The fixed 32-app ceiling is gone
  and a creating key may start with no apps. Deploy on an app now also allows
  start, stop and restart of that app. Hostnames, superusers, host settings,
  key issuance, import/export, backups and PocketBase delegation stay
  host-only. The dashboard issues app-set keys through a two-step wizard.

- Key cleanup (D63): `DELETE /api/v1/keys/{key_id}?purge=true` permanently
  deletes a revoked or expired key row, so an audit stub can be removed once it
  is no longer wanted. It is refused for a live key (`409 key_not_revoked`) and
  for the configured management key (`409 supplied_key`), so revocation stays
  its own immediate step (D3, D4, D45). The keys page now lists revoked and
  expired rows in a collapsed "Revoked and expired keys" panel at the bottom
  instead of mixing them into the working table, and each row there offers
  Delete. `GET /api/v1/keys` is unchanged and still lists every row.

- Agent onboarding (D61, D62): `GET /api/v1/info` now returns
  `caller.effective_permissions` for a single-app key, so a legacy key (no
  `scope.permissions`) can see it holds `deploy` only before it tries the
  PocketBase administration routes, and `pocketbase_reference`, official
  upstream links for exactly the bundled PocketBase derived from the runtime
  pin (canonical upstream, exact release tag, changelog and the general docs,
  labelled as such). The agent guide is reordered to open with the three calls
  an agent makes (operator bootstrap moved to an appendix) and gains: the
  auth-bootstrap rule, the legacy Deploy bundle defined, how to obtain the
  pinned PocketBase and its `types.d.ts`, what runtime behaviour to expect
  when deploying an existing stock app (no built-in `created` on base
  collections, handler scope), where an app's own errors appear, how to reach an
  app for UAT without public DNS, the log `limit` parameter and a note that
  `data_may_have_changed` cannot be undone by an app key.

- Multi-app keys (D60): one credential can now be scoped to an explicit set of
  app identities, each with its own subset of the existing five app permissions
  (`POST /api/v1/keys` with `{"scope":{"type":"apps","apps":[...]}}`), so an
  operator can issue, for example, deploy on one app, read records on another
  and nothing on a third. There is no role engine, no wildcard, no rule that
  includes apps created later and no host power: issuance and revocation stay
  host-only through the existing endpoints. App identity is pinned by the
  immutable app ID, never by a name or hostname. On every route with an app ID
  only the addressed app's own entry counts — an app outside the set answers
  `404 app_not_found` exactly like a missing one, an entry without the route's
  permission answers `403 forbidden_scope`, and permissions never combine
  across apps. `GET /api/v1/apps` and `/api/v1/info` report the same set, and
  the existing revalidation boundaries (variables, release upload/delete,
  activation, delegated PocketBase calls) now ask for that app's entry inside
  the transaction. Deleting an app removes it from every set in the same
  transaction, so a later app reusing the ID inherits nothing. Host keys,
  bootstrap/management keys and single-app keys keep their stored form,
  tokens and behaviour unchanged; the schema change is a lossless upgrade that
  is verified before foreign keys come back on. The dashboard keys page gains
  the third scope (a checkbox and per-app permissions per app), shows the set
  in the list and revokes through the existing control.

- Local backups and same-app restore (D59): each app can opt into local ZIP
  backups of its active release pair (`pb_data` with its consistent databases
  and local uploads, plus the active release tree), taken together while the
  worker is stopped under the existing operation lock and `maintenance`
  lifecycle. A scheduled interval (1–10080 minutes, measured from the last
  attempt) and a required pre-activation backup are separate and both off by
  default; retention is count-based per app **and** trigger (defaults 3 and 1,
  bounded 1–100) and only rotates after a new archive is written, verified and
  published by rename. Archives live at
  `backups/<app>/<trigger>/<id>.zip` on the existing data mount, mode 0600 in
  0700 directories owned by the runtime user; they are full, unencrypted ZIP
  copies (no deduplication) and are not downloadable. The host free-space floor
  and a documented archive bound (3 GiB / 20 000 entries / 1 GiB per file) are
  enforced before writing. A failed or incomplete backup publishes nothing,
  records `failed` and keeps the last good archive; a busy app is a logged
  scheduled skip. A required pre-activation backup that cannot complete aborts
  the activation with the previous release and data intact. Restore is manual,
  host-only and confirmed with the exact 64-character backup ID of that app;
  the archive is staged and validated (digests, app/release binding, bundled
  PocketBase version, `PRAGMA integrity_check`, release tree hash) before
  `pb_data` is swapped, the original is kept until the restored pair passes
  readiness, and any failure or interruption puts the whole pair back. Host
  state, secrets, variables and routing are never changed. Three management
  operations (`GET`/`PATCH /api/v1/apps/{id}/backups`, `POST
  /api/v1/apps/{id}/restores`) and a dashboard **Backups** card with the
  triggers, retention, history and a restore dialog; no new notification kind.

- Optional release notes (D58): a release can carry a short, human-readable
  note ("what changed") separate from the manifest's app description. Send it
  as `X-Release-Notes` on the existing ZIP upload — the body, auth, scopes,
  the D8 content hash and `409 version_conflict` are untouched, so no caller
  has to reshape a request. The note is 1-1000 characters of plain text, is
  written once with the release and can never be edited afterwards (an
  identical re-upload returns the stored note, never the retried one). Each
  `Release` now always carries `release_notes` (`null` when there is none,
  including every release published earlier; no existing row is rewritten).
  The dashboard adds an optional note field to the upload form with a live
  character count, and shows the note as plain text beside the version in the
  release list, truncating long notes with an inline expander. Nothing is
  rendered as Markdown or HTML and nothing is evaluated. Exports carry the
  active release's note in `export.json` (`release_notes`); notes of inactive
  versions are not part of a portable archive.

- Per-connector event subscriptions (D57): each webhook/ntfy, Telegram and
  SMTP connector now chooses its own subset of the same event kinds and
  delivers only those, so one destination no longer forces another's
  selection. The dashboard groups the exact kinds for selection (Problems,
  Host & capacity, Worker lifecycle, Schedules, Apps & releases, Keys &
  access) with all/none group shortcuts and an accessible mixed state for a
  partial choice; groups are UI-only and only the flat list is stored. An
  explicitly empty selection delivers nothing. Existing setups keep
  working losslessly: a connector with no list of its own inherits the
  legacy host-wide selection, which also stays a writable field for
  existing API clients. Connector types, the per-app opt-out, cooldowns,
  bounded best-effort delivery, payload schemas, secret masking and the
  test button are unchanged.

- Granular opt-in notifications (D56): the existing host notification
  selector gains default-off kinds for worker start/stop/restart (with
  the D55 reason), routine scheduled wakes (separate from
  late/missed/failed, never also a plain worker-start message, and never
  proof a PocketBase job ran), app created/updated/deployed/deleted, and
  platform-key created/revoked. Existing subscriptions, channels,
  cooldowns and the per-app toggle are unchanged; payloads are stable,
  compact and allowlisted, and no-ops notify nothing. There is no
  key-rotated kind, because no first-class platform-key rotation exists.

- Worker lifecycle log entries now name why a worker started, not only why
  it stopped (D55, logging only): `app.worker_started` and
  `app.start_failed` carry `fields.reason` (`request`, `cron_wake`,
  `cron_keep_awake`, `always_on`, `start_now`, `restart`, `activation`,
  `rollback`, `settings_restart`, `export_restore`, …) and the message says
  it in parentheses, like stops already did. `app.crashed` carries
  `reason: crashed` with its existing cause fields and is never logged as a
  graceful stop. No lifecycle behaviour changed.

- Starting and stopping an app from the dashboard is now a transient runtime
  action (D53): `POST /api/v1/apps/{id}/start` and `/stop` start and stop the
  running worker and change no setting. Start is the ordinary wake with no
  request behind it, so an on-demand app still idles out on its own timeout and
  the next request wakes a stopped app exactly as before. Previously the row
  button wrote `PLATFORM_MODE`, so Start pinned the app to `always-on` for good
  and Stop disabled it. A `disabled` app still never starts, and Stop on an
  `always-on` app suspends recovery until a successful launch, mode change
  or platform restart. Jobs may be missed while stopped.

- Without Landlock, `/dev/shm` remains one shared, writable directory for
  every app (D52). The platform does not rewrite its mode: it cannot tell the
  runtime's own private tmpfs from a host directory shared with another
  container through the supported runtime contract, and the rewrite would
  either weaken a shared mount or refuse to start on ordinary Docker. Nothing
  mounted at `/dev/shm` blocks startup; keep secrets and inter-app signals out
  of it. See `docs/internals/isolation.md#devshm-isolation`.

- Scheduled-job sleep is a host setting (D36/D21): `scheduled_jobs_may_sleep`
  on `GET/PATCH /api/v1/host/settings` and the dashboard Host page replaces
  the former operator env gate. Off (the default) keeps a known-scheduled
  on-demand app awake; on lets it sleep between runs and plans a wake before
  the due minute. It applies live without a restart, survives restarts with
  the platform DB, and never reaches workers. The env variable is removed
  (an unknown operator variable still fails startup loudly; D116 makes the operator names bare).

- A scheduled wake's worker now closes when its job is done (D36): once the
  due window has ended and no run marker remains, the reconciler stops it at
  once (reason `scheduled`) instead of leaving it up for a full
  `PLATFORM_IDLE_TIMEOUT`. A job that runs past the window holds the worker on
  its marker; a request reaching the worker in the meantime makes it an
  ordinary worker, whose idle timeout is unchanged. Nothing changes with
  `scheduled_jobs_may_sleep` off, where the app is kept awake anyway.

- Contract, sandboxed per-app PocketBase workers behind a hostname
  gateway, immutable release upload and transactional activation, per-app
  variables with write-only secrets, proxy trust and native-admin policy,
  bounded logs, resource limits, egress broker, scheduled-job handling,
  passphrase-protected export/import.
- Host notifications (D41) (webhook/ntfy, Telegram, SMTP) from sealed
  settings with bounded delivery.
- Management dashboard with browser sessions and CSRF.
- Dashboard UI refinement: page headers with primary actions, a labelled host
  summary strip, one-line app list with clickable rows and labelled status
  chips, underline tabs, grouped settings, single-reading local timestamps
  with the zone named, and a real mobile layout (two-row top bar, stacked
  table records, bottom-sheet dialogs). No API or behaviour change.
- Notifications card: delivery health (D48 counters) opens from a button in the
  card head as a dialog instead of an unstyleable `<details>` expander.
- ARM64 (optional): ARM64 packaging is code-ready; **ARM64 support is not
  claimed**.
- Delegated PocketBase administration (optional, **default off**, D42):
  per-app opt-in; no app is enrolled and no key has these switches unless
  a host configures it. Unreleased pending an independent review and operator
  go; the native dashboard handoff is not provided.
- LAN first run (D152). With nothing configured, open the server's private IP: the dashboard works there
  and links apps at temporary `sslip.io` addresses. Every start logs the management address.
- Automatic app hostnames (D51). The app ID is the routing name:
  every app routes `<app-id>.<app base>` (the management hostname is the base
  unless an app base is set) plus optional custom FQDNs, all at once, with one
  movable primary (API and dashboard: add, remove, Make primary). First saved
  wins across apps, the management hostname is reserved, and creation, import,
  hostname and app-base changes apply all or nothing and name the owner of any
  conflict to the operator. `PLATFORM_HOSTNAME` and `#` templates are gone.
  Schema 8 migrates existing hostnames in place; an older binary refuses the
  new schema, so rollback is the pre-upgrade backup.
- Closeout: the static scan fails honestly on missing inputs or findings; a slow delegated call no longer holds the worker lock against
  ordinary app traffic (calls for one app stay serialized); the dashboard warns
  against authenticated plain SMTP (behaviour and defaults unchanged); release
  Compose UAT asserts the upload/rollback responses; the dashboard client-IP
  allow-list has browser coverage.
- Stock layout (D47): a worker's hooks run from a stock-shaped root, so
  `__hooks + "/../pb_public"` (and `../pb_migrations`, `../pb_data`) resolve as
  under stock PocketBase; an unmodified stock bundle that serves its SPA shell
  that way no longer answers 404. No sandbox, flag or scheduled-job change.
- Account administration (D46): an app key with the explicitly enabled
  Administer this app switch can create and update ordinary accounts in a
  non-system auth collection, including its own schema-defined scalar fields
  (for example a required role), validated by stock PocketBase. Manage users,
  deploy-only keys and the default (off) are unchanged.
- Notification reliability (D48): background delivery retries a channel at
  most twice more (1 s, 4 s backoff, unchanged 10 s per-attempt timeout and
  4-way concurrency) for refused connections, HTTP/Telegram 429 or 5xx, SMTP
  4xx. Permanent rejections and uncertain acceptances (timeouts, a connection
  lost around end-of-data) are never retried. Webhooks can process a request
  before sending an error response, so retries can duplicate effects.
  The settings read reports `delivery` counters (delivered, dropped, failed, retried,
  recovered — never payloads, addresses or URLs) and the dashboard shows them.
  SMTP messages now carry an RFC 5322 `Date`, a `Message-ID` that is stable
  across retries of one delivery, and a UTF-8 body with an RFC 2047 Subject
  when non-ASCII; CR/LF refusal, dot-stuffing, the DATA bound, the TLS modes
  and the trust configuration are unchanged. The test endpoint stays
  single-attempt.
- Release uploads now share four buffering slots. Excess uploads return
  `503 capacity`. Archive transfers reserve space across apps, incomplete
  allowance measurements refuse release uploads, and export preserves
  release-relative path limits. Workers shut down concurrently.
- Log clears report incomplete operations. Deleting an app closes its log
  files before reuse. Background notification filtering stays bounded.
  Zero-attempt drops are counted separately from attempted failures.
- Portable isolation (D49) assigns every app a persistent UID/GID.
  Workers use seccomp and brokered sockets in all modes. Landlock adds a
  second layer by default when available. The gateway initializes empty
  storage and serves as 10001 with five supervisor capabilities.
  **Upgrade image and Compose together.** Schema 7 and data ownership
  changes require an offline backup for rollback. See the
  [upgrade guide](docs/internals/isolation.md#isolation).
- Operator credentials (D45): a standalone management key
  (`MANAGEMENT_KEY`) configured from the environment and re-applied on
  every start replaces only the key row it owns. Encryption-key handling keeps
  the existing format and data compatibility, treats a non-empty supplied key
  as authoritative, an empty one as absent, publishes a generated key
  atomically and refuses missing or wrong keys over existing encrypted data
  without regenerating or rewriting anything. No recovery command or endpoint;
  operator handling, backup and replacement are in `docs/keys.md`.
- Pen-test follow-up (2026-12-12). Log redaction matches a secret value
  ignoring ASCII case, so an echo in capitals is masked (D31 now states
  exactly what literal matching cannot cover: partial, split, re-encoded and
  encrypted forms, and why no matcher can). `PB_TRUSTED_PROXY_HEADERS` and
  `PB_CLIENT_ADDRESS` join the launcher-controlled names: refused for every
  caller, never passed to a worker, with a unit test that fails if the
  platform list and the launcher's own list diverge. A notification
  destination on the platform's loopback port stays accepted operator
  behaviour (D41); no destination filtering was added.

- Documentation only: `examples/github-actions/` adds two inert, copyable
  GitHub Actions templates for deploying a normal PocketBase app with an
  app key — on a `v*` release tag (recommended for live) or on every green
  push to `main` — using the existing `GET /api/v1/info`, release upload,
  activation and `/active` verification endpoints. They test the exact
  trigger commit with the app's own command, build the supported bundle
  layout, serialize per app without cancelling an in-flight activation, and
  explain code rollback versus data restore. No workflow runs in this
  repository, no platform behaviour changed.
