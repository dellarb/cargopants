# Permission matrix

Every API operation and who may call it. For a plain guide to keys, see [Keys](../keys.md).

Authoritative caller × operation table. `scripts/contract_checks.py` checks
it row-for-row against `x-scopes` and `x-phase` in
[`../contract/openapi.yaml`](../../contract/openapi.yaml): every operation
appears exactly once and the columns match.

Upload capacity, disk reservations and log-clear error reporting apply to
every authorised caller. Delivery counts (D48) and worker isolation status (D49) are host-only.

Callers:

- **anon**: no credentials (management host only).
- **host**: a host key (bearer) or a dashboard session made from one. A
  session is host scope; cookie-authenticated writes also need the CSRF
  token (D10).
- **app**: an app key. It is scoped either to **one app** or to an **explicit
  set of apps**, each app with its own subset of the three app permissions
  (D60, D85). On a route with an app ID, only the addressed app's own entry counts:
  an app outside the key's scope gets `404 app_not_found` (indistinguishable
  from a missing app), and an app in scope without the route's permission gets
  `403 forbidden_scope`. Duties never add up across apps. Any `host`-only route
  gets `403 forbidden_scope` (D5).

**Upload code** (`upload_releases`) stages complete or partial bundles.
**Deploy & manage** (`deploy`) activates, rolls back and deletes inactive releases,
controls app availability, variables, logs, external names and PocketBase runtime upgrades. Either reads release views
and downloads release code (D143).
Deployed code has database access independently of these API grants.
**Data access** (`data_access`, D127) discovers ordinary base collections and reads,
creates, updates and deletes records across them, bypassing application rules.
It is full access to the app's own database — current and future collections,
no per-table, per-field or per-user scope. Trusted app operators holding it can
change the app's own permission, role, grant and audit records in its base
collections: that can indirectly change app behaviour or user permissions, and
app audit records are not tamper-proof against such a key. It grants no Cargo
Pants code-edit, build, deploy, app deletion or management-key privilege; those
stay with the separate permissions above and host authority. An app that needs
limited record access should expose its own scoped API and not hand out a Data
access key. Users, superusers, settings, backups and restores require host
authority.

`✓` allowed, `–` refused. Phase = implementing phase. The app permission column names the independent
required key switch. App-key discovery is independent of switches.

| Method | Path | anon | host | app | Phase | Notes | App permission |
| --- | --- | --- | --- | --- | --- | --- | --- |
| GET | /api/v1/info | ✓ | ✓ | ✓ | 1 | anon gets no config/inventory; authenticated adds `caller` | |
| GET | /openapi.json | ✓ | – | – | 1 | static contract; credentials ignored | |
| GET | /SKILL.md | ✓ | – | – | 1 | static guide; credentials ignored | |
| GET | /SKILL-reference.md | ✓ | – | – | 1 | static guide; credentials ignored | |
| POST | /api/v1/sessions | ✓ | – | – | 7 | host key required, session survives a gateway restart (D10) | |
| DELETE | /api/v1/sessions/current | – | ✓ | – | 7 | session cookie + CSRF token only; a bearer caller has no session (`401 unauthorized`) | |
| GET | /api/v1/host/settings | – | ✓ | – | 1 | | |
| PATCH | /api/v1/host/settings | – | ✓ | – | 1 | atomic app-base move, 16 names per app (D51) | |
| GET | /api/v1/host/status | – | ✓ | – | 3 | | |
| GET | /api/v1/host/logs | – | ✓ | – | 3 | host log, mirrored to stdout (D120) | |
| DELETE | /api/v1/host/logs | – | ✓ | – | 3 | leaves a `host.logs_cleared` entry (D120) | |
| GET | /api/v1/host/notifications | – | ✓ | – | 6 | credentials masked | |
| PATCH | /api/v1/host/notifications | – | ✓ | – | 6 | | |
| POST | /api/v1/host/notifications/test | – | ✓ | – | 6 | | |
| GET | /api/v1/host/mail | – | ✓ | – | 11 | the upstream account; the password is never returned (D108) | |
| PATCH | /api/v1/host/mail | – | ✓ | – | 11 | one authenticated TLS upstream and one From address (D108) | |
| POST | /api/v1/host/mail/test | – | ✓ | – | 11 | test email through the relay's upstream path (D108) | |
| GET | /api/v1/keys | – | ✓ | – | 1 | | |
| POST | /api/v1/keys | – | ✓ | – | 1 | only host keys issue keys (D4); a key may name one app or an explicit app set (D60) | |
| PATCH | /api/v1/keys/{key_id} | – | ✓ | – | 1 | changes a live key's name, expiry and whole scope in place; the token never changes (D67); the supplied management key (`409 supplied_key`, D45) and dead rows (`409 key_not_revoked`) are refused | |
| DELETE | /api/v1/keys/{key_id} | – | ✓ | – | 1 | last non-expiring host key protected (D3); the one revocation path for every key shape; `purge=true` deletes an already revoked or expired row (D63) | |
| POST | /api/v1/keys/claim | ✓ | – | – | 1 | the one-time claim code is the only credential accepted and does nothing else (D159); returns the app key's secondary credential | |
| POST | /api/v1/keys/{key_id}/rotate | – | ✓ | – | 1 | replaces one key's token in place, any key shape (D65); the supplied management key is rotated through its variable (`409 supplied_key`, D45) | |
| GET | /api/v1/apps | – | ✓ | ✓ | 1 | an app key sees only the apps its own credential names, and only those; optional passive refresh leaves session idle time unchanged (D10) | |
| POST | /api/v1/apps | – | ✓ | ✓ | 1 | optional human superuser; managed identity by default (D70, D110); an app key only with the `create_apps` duty of an app-set key, ID, optional mode and version pin, Deploy-bundle grant (Deploy and Upload Releases), capped by `max_apps` unless unlimited (D64) | |
| POST | /api/v1/apps/{id}/runtime-upgrade | – | ✓ | ✓ | 11 | checkpointed move to a newer PocketBase runtime (D84); an app key with Deploy on this app only (D136) | deploy |
| POST | /api/v1/apps/{id}/superusers | – | ✓ | – | 1 | create native superuser (D6), latest credential encrypted, managed identity used for one-click sign-in (D119) | |
| POST | /api/v1/apps/{id}/admin-access | – | ✓ | – | 11 | dashboard session + CSRF only; a bearer host key gets `403 forbidden_scope`; one-time code that opens the app's native admin for that browser (D76); for an app with healthy managed access the same click also signs in as the managed superuser (D119) | |
| PUT | /api/v1/apps/{id}/managed-access | – | ✓ | – | 11 | create or remove the platform-managed PocketBase account of one app (D110); while off, `409 managed_access_disabled` on the managed-account features (users, data, settings, superusers, host mail, one-click admin); an interrupted change resumes automatically (D111) | |
| PUT | /api/v1/apps/{id}/custom-runtime | – | ✓ | – | 11 | the app's custom-runtime switch (D135); `422` while the server or host switch is off | |
| GET | /api/v1/apps/{id} | – | ✓ | ✓ | 1 | latest sampled storage (D32) | deploy or upload_releases |
| DELETE | /api/v1/apps/{id} | – | ✓ | ✓ | 1 | `?confirm={id}` (D16), including all local backups for that app; an app key only with the `delete_apps` duty of an app-set key, for an app in its own set (D64) | |
| POST | /api/v1/apps/{id}/hostnames | – | ✓ | ✓ | 11 | add an external custom hostname (D51); app key with Deploy on this app only, never a name in the host's range (D92) | deploy |
| DELETE | /api/v1/apps/{id}/hostnames/{hostname} | – | ✓ | ✓ | 11 | not the generated name (D51); app key with Deploy on this app only removes an external name, primary included — the primary resets to the generated name — and never a name in the host's range (D92) | deploy |
| PUT | /api/v1/apps/{id}/primary-hostname | – | ✓ | ✓ | 11 | atomic, no restart (D51); app key with Deploy on this app only, external names only — never the generated name or a name in the host's range (D92) | deploy |
| POST | /api/v1/apps/{id}/restart | – | ✓ | ✓ | 3 | an app key with Deploy on this app only (D64) | deploy |
| POST | /api/v1/apps/{id}/preview | – | ✓ | – | 3 | temporary public preview (D154) | |
| DELETE | /api/v1/apps/{id}/preview | – | ✓ | – | 3 | temporary public preview (D154) | |
| POST | /api/v1/apps/{id}/start | – | ✓ | ✓ | 3 | transient start, mode unchanged (D53); an app key with Deploy on this app only (D64) | deploy |
| POST | /api/v1/apps/{id}/stop | – | ✓ | ✓ | 3 | transient stop including always-on, mode unchanged (D53); an app key with Deploy on this app only (D64) | deploy |
| POST | /api/v1/apps/{id}/enable | – | ✓ | ✓ | 3 | sets the mode to on-demand (D79); an app key with Deploy on this app only (D64) | deploy |
| POST | /api/v1/apps/{id}/disable | – | ✓ | ✓ | 3 | sets the mode to disabled, no access at all (D79); an app key with Deploy on this app only (D64) | deploy |
| GET | /api/v1/apps/{id}/releases | – | ✓ | ✓ | 2 | | deploy or upload_releases |
| POST | /api/v1/apps/{id}/releases | – | ✓ | ✓ | 2 | stores a release without running it (D85); app keys are revalidated before either existing-version or create responses | upload_releases |
| GET | /api/v1/apps/{id}/releases/{version}/download | – | ✓ | ✓ | 2 | the release's code as tar.gz; no data or variables (D143) | deploy or upload_releases |
| DELETE | /api/v1/apps/{id}/releases/{version} | – | ✓ | ✓ | 2 | inactive only; Deploy, not Upload Releases (D85) | deploy |
| GET | /api/v1/apps/{id}/active | – | ✓ | ✓ | 2 | | deploy or upload_releases |
| PUT | /api/v1/apps/{id}/active | – | ✓ | ✓ | 2 | Promote and Activate (D85); implicit restart allowed for app keys; either caller can poll GET /active after a timeout | deploy |
| GET | /api/v1/apps/{id}/variables | – | ✓ | ✓ | 1 | secrets redacted for everyone | deploy |
| PATCH | /api/v1/apps/{id}/variables | – | ✓ | ✓ | 1 | app keys are revalidated in the transaction and cannot write `PLATFORM_*` (403) | deploy |
| GET | /api/v1/apps/{id}/logs | – | ✓ | ✓ | 3 | | deploy |
| DELETE | /api/v1/apps/{id}/logs | – | ✓ | ✓ | 3 | leaves a `logs_cleared` entry (D24) | deploy |
| GET | /api/v1/apps/{id}/pocketbase-logs | – | ✓ | – | 3 | PocketBase's own `_logs`, read-only (D74), host only | |
| GET | /api/v1/backups | – | ✓ | – | 11 | every app's backups, filters, total storage (D83) | |
| GET | /api/v1/backup-schedules | – | ✓ | – | 11 | scheduled backups; host only (D83) | |
| GET | /api/v1/backup-schedules/preview | – | ✓ | – | 11 | next runs of a cron expression in the host timezone, for the editor (D83) | |
| POST | /api/v1/backup-schedules | – | ✓ | – | 11 | add a schedule; host only (D83) | |
| PATCH | /api/v1/backup-schedules/{schedule} | – | ✓ | – | 11 | edit, enable or disable; host only (D83) | |
| DELETE | /api/v1/backup-schedules/{schedule} | – | ✓ | – | 11 | existing backups stay; host only (D83) | |
| POST | /api/v1/backup-schedules/{schedule}/run | – | ✓ | – | 11 | Run Now with the schedule's own contents and retention; host only (D83) | |
| GET | /api/v1/apps/{id}/mail | – | ✓ | – | 11 | host mail mode of one app (D108) | |
| PUT | /api/v1/apps/{id}/mail | – | ✓ | – | 11 | opt in (takes over the app's SMTP) or out (disables it); host only (D108) | |
| GET | /api/v1/backup-snapshots | – | ✓ | – | 11 | discover remote app snapshots (D106) | |
| POST | /api/v1/backup-snapshots/{backup}/import | – | ✓ | – | 11 | recover a snapshot with a fresh UUID (D112) | |
| GET | /api/v1/backup-destination | – | ✓ | – | 11 | storage type and configuration presence (D112) | |
| PATCH | /api/v1/backup-destination | – | ✓ | – | 11 | set destination and sealed credentials (D112) | |
| GET | /api/v1/backup-deploy | – | ✓ | – | 11 | the deploy backup policy; host only (D83) | |
| PATCH | /api/v1/backup-deploy | – | ✓ | – | 11 | change the deploy backup policy; host only (D83) | |
| GET | /api/v1/apps/{id}/backups | – | ✓ | – | 11 | this app's history and the read-only policies that apply to it (D83) | |
| POST | /api/v1/apps/{id}/backups | – | ✓ | – | 11 | manual archive now, variables, data and notes optional (D80, D83) | |
| POST | /api/v1/apps/{id}/backups/import | – | ✓ | – | 11 | attach an uploaded archive of this app to its backups; nothing restored (D93) | |
| PATCH | /api/v1/apps/{id}/backups/{backup} | – | ✓ | – | 11 | edit notes, database only (D83) | |
| GET | /api/v1/apps/{id}/backups/{backup}/download | – | ✓ | – | 11 | streams the private plaintext ZIP including selected credentials (D80) | |
| DELETE | /api/v1/apps/{id}/backups/{backup} | – | ✓ | – | 11 | removes one archive of any type (D80, D83) | |
| POST | /api/v1/apps/{id}/restores | – | ✓ | – | 11 | manual, confirmed restore of this app's archive, data and variables optional (D59, D80) | |
| POST | /api/v1/imports | – | ✓ | ✓ | 5 | staged new app with selected data and variables; an app-set key needs the create duty and cannot set hostnames, security overrides or a superuser, and gets the host's app defaults instead of archived platform settings (mode excepted) (D18, D51, D80, D83, D142) | |
| GET | /api/v1/apps/{id}/pocketbase/collections | – | ✓ | ✓ | 10 | D127 | data_access |
| POST | /api/v1/apps/{id}/pocketbase/identity/rotate | – | ✓ | – | 10 | D42 |  |
| GET | /api/v1/apps/{id}/pocketbase/records/{collection} | – | ✓ | ✓ | 10 | D42 | data_access |
| POST | /api/v1/apps/{id}/pocketbase/records/{collection} | – | ✓ | ✓ | 10 | D42 | data_access |
| GET | /api/v1/apps/{id}/pocketbase/records/{collection}/{record} | – | ✓ | ✓ | 10 | D42 | data_access |
| PATCH | /api/v1/apps/{id}/pocketbase/records/{collection}/{record} | – | ✓ | ✓ | 10 | D42 | data_access |
| DELETE | /api/v1/apps/{id}/pocketbase/records/{collection}/{record} | – | ✓ | ✓ | 10 | D42 | data_access |
| GET | /api/v1/apps/{id}/pocketbase/users | – | ✓ | – | 10 | D42 | |
| POST | /api/v1/apps/{id}/pocketbase/users | – | ✓ | – | 10 | D42 | |
| GET | /api/v1/apps/{id}/pocketbase/users/{record} | – | ✓ | – | 10 | D42 | |
| PATCH | /api/v1/apps/{id}/pocketbase/users/{record} | – | ✓ | – | 10 | D42 | |
| DELETE | /api/v1/apps/{id}/pocketbase/users/{record} | – | ✓ | – | 10 | D42 | |
| GET | /api/v1/apps/{id}/pocketbase/accounts | – | ✓ | – | 10 | D104 | |
| GET | /api/v1/apps/{id}/pocketbase/accounts/{collection} | – | ✓ | – | 10 | D46 | |
| POST | /api/v1/apps/{id}/pocketbase/accounts/{collection} | – | ✓ | – | 10 | D46 | |
| GET | /api/v1/apps/{id}/pocketbase/accounts/{collection}/{record} | – | ✓ | – | 10 | D46 | |
| PATCH | /api/v1/apps/{id}/pocketbase/accounts/{collection}/{record} | – | ✓ | – | 10 | D46 | |
| DELETE | /api/v1/apps/{id}/pocketbase/accounts/{collection}/{record} | – | ✓ | – | 10 | D104 | |
| GET | /api/v1/apps/{id}/pocketbase/superusers | – | ✓ | – | 10 | D127, managed account read-only | |
| POST | /api/v1/apps/{id}/pocketbase/superusers | – | ✓ | – | 10 | D127, managed account read-only | |
| GET | /api/v1/apps/{id}/pocketbase/superusers/{record} | – | ✓ | – | 10 | D127 | |
| PATCH | /api/v1/apps/{id}/pocketbase/superusers/{record} | – | ✓ | – | 10 | D127, edit email/password or revoke tokens | |
| DELETE | /api/v1/apps/{id}/pocketbase/superusers/{record} | – | ✓ | – | 10 | D127 | |
| GET | /api/v1/apps/{id}/pocketbase/settings | – | ✓ | – | 10 | D42 | |
| PATCH | /api/v1/apps/{id}/pocketbase/settings | – | ✓ | – | 10 | D42 | |

## Field-level rules

| Rule | Who |
| --- | --- |
| Write `PLATFORM_*` (mode, timeouts, egress and LAN egress, native dashboard, notify, limits) | host |
| Choose which client addresses may access native administration and batches carrying superuser or unclassifiable credentials on an app hostname (D29) | host, via `PLATFORM_ADMIN_UI` |
| Read and clear one app's logs | host, app with Deploy (own app only, D24) |
| Restart, start or stop an app | host, app with Deploy (own app only, D64) |
| Enable or disable an app (D79) | host, app with Deploy (own app only, D64) |
| Read host status, change the free-space floor and log bounds | host |
| Create apps (ID, optional mode and version pin, capped) or delete apps in its own set | app-set key issued with that duty (D64); everything else about creation (hostnames, superuser) stays host — the created app's external custom names are managed afterwards through the hostname operations with Deploy (D92) |
| Write ordinary variables and secrets | host, app with Deploy |
| Read secret values | nobody (write-only) |
| Add, remove or make primary an app's external custom hostname (D51) | host; app with Deploy on that app, external names only — never the generated name or any name in the effective app base domain (D92) |
| Add, remove or make primary a hostname in the app base domain; change the app base (D51) | host |
| See key tokens | only the creator, once, in the create response |
| Edit a live key's name, expiry, scope and app duties without changing its token | host (D67); never the supplied management key and never a revoked or expired row |
| Rotate a key's token (the key keeps its id, name, scope and expiry) | host (D65); the supplied management key only through `MANAGEMENT_KEY` and a restart |
| Choose which apps a key reaches and which permissions it holds on each | host (D60); existing host, bootstrap/management and single-app keys keep their scope |
| Rotate the managed identity (D42) | host |
| Read and write the app's own records, including its permission, role, grant and audit collections (D127) | host, app with Data access (full app database; no per-table, per-field or per-user scope) |

### Custom releases (D135)

Only the operator sets `APPS_CUSTOM_RUNTIME`. Only a host admin changes the
host switch and each app's switch. For a switched-on app, Upload Releases can
stage a native binary and Deploy can execute it. A host key
can import a custom backup with data. The destination needs its own opt-in.
