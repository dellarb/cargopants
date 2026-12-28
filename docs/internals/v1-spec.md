# V1 functional specification

Cargo Pants runs multiple PocketBase apps on one Linux host. Each app has its own
hostnames, data, releases and worker identity. A single operator chooses which apps
to host. The gateway treats app code as untrusted, even when the operator wrote it.

The [API contract](../../contract/openapi.yaml) defines the wire format, the
[permission matrix](../reference/permissions.md) defines caller access and the
[state machine](state-machine.md) defines transitions and failure outcomes.
[Design decisions](contract-decisions.md) explain the trade-offs behind these guarantees.

## 0. Baseline and limitations

Linux AMD64 is the native release baseline. The ARM64 image requires separate
native validation. A runtime smoke test alone does not establish host support.
See [production prerequisites](../reference/production.md#prerequisites).

One container and one persistent bind mount provide the whole service. No Docker
socket, external database or build service is required. The host supplies DNS and
an HTTPS reverse proxy. The gateway and worker transport use HTTP/1.1 (D148).

The [threat model](threat-model.md) describes the isolation boundary, including
process metadata and shared memory exposure. Container limits cover all workers
together. Per-app memory and storage controls are reactive.

## 1. Architecture and persistence

The Rust gateway routes requests by hostname and supervises one worker per active
app. Root bootstrap prepares the data mount and drops privileges. Workers run as
distinct Linux users without usable capabilities. Filesystem permissions, seccomp,
no-new-privileges and the socket broker are mandatory. Required isolation failures
refuse startup. Auto mode adds Landlock when available. Strict mode requires it
and standard mode disables it (D49). The server Compose file also restricts
`/dev/shm` (D68). See [operations](../reference/operations.md).

The data mount holds the following durable state.

| Location | Purpose |
| --- | --- |
| `platform.db` | SQLite control state, including apps, release selections, keys and operation intents |
| `platform.key` | Generated encryption key when the operator supplies none |
| `apps/<id>/pb_data/` | Native PocketBase database and files |
| `apps/<id>/releases/<version>/` | Immutable release tree, separate from mutable app data |
| `runtimes/` | Shared gateway-managed cache of verified stock PocketBase binaries |
| `backups/` | Local app archives |

Each app pins one exact version from [the runtime lock](../../pocketbase.lock).
The gateway downloads missing stock versions on demand, tries the mirror before
the official site and checks each archive against its pinned digest (D137, D138).
An unsupported pin blocks host migration and identifies the affected app.
The operator can separately authorize a release-bound native binary for an app
under the same pin and sandbox (D135). Builds happen outside the platform.
The former extension runtime has been removed (D103).

## 2. Management API and authentication

The dashboard, CLI and agents share the management API under `/api/v1/`.
Only the management hostname serves it, on the shared or dedicated listener.
Discovery includes `/api/v1/info`, `/openapi.json`, `/SKILL.md` and
`/SKILL-reference.md`. Anonymous discovery excludes secrets and app inventory.
V1 compatibility applies once the API is frozen. Breaking changes then require
a new major version.

On a fresh install the gateway generates and displays a first host key once
unless the operator supplies `MANAGEMENT_KEY`. A configured key is applied on
every start. API changes must preserve a live, non-expiring host key (D3, D45,
D139). Only token hashes persist. Dashboard sessions require host authority,
expire and protect writes with CSRF checks. The server Compose configuration
requires secure cookies. See [credentials and recovery](../reference/credentials.md).

An app key addresses one app or an explicit set. Upload code, Deploy & manage
and Data access are independent per app. Grants never combine across apps.
App-set keys may separately receive capped creation and scoped deletion duties.
Data access bypasses app rules on ordinary collections. Code running inside the
app already has access to its data. Host authority controls key issuance, native
accounts, settings and backup administration (D64, D127).

## 3. Provisioning and variables

A new app can exist without a release. Its ID determines its generated hostname.
Custom hostnames share the same worker. One primary name determines the public
URL exposed to the worker (D51, D72). Unknown names receive the configured
redirect or a generic response without waking any app.

PocketBase owns application login and collection rules. The platform provisions
a managed identity by default. Operators can change managed access separately
from public native dashboard policy. Managed credentials are encrypted and stay
out of arguments, responses and logs. Host dashboard access uses an app-bound
grant and, where eligible, managed sign-in (D76, D110, D119).

App variables and reserved `PLATFORM_` settings have separate validation.
Secret values remain available to app code and are masked on read. Bulk updates
commit atomically. Only runtime changes require a restart. A failed restart
reports the persisted configuration and startup error (D11). See
[configuration names](../reference/naming.md) and [deployment](../deploy.md).

## 4. Releases and activation

A release contains `manifest.json` and optional native `pb_hooks/`,
`pb_migrations/` and `pb_public/` directories. D135 and D143 define optional
runtime and source content. ZIP, tar and gzipped tar share path, size and
content checks. A partial tar update resolves against an identified base
before publication. Links, escaping paths, ambiguous names and `pb_data` are
rejected. Repeating a version with identical content is idempotent. Different
content conflicts. Only inactive releases can be deleted.

Upload can stage a newer supported pin for an explicit runtime upgrade.
Activation requires compatibility with the current pin and all required variables.
A healthy selected release is a no-op. Other activations serialize per app,
enter maintenance, drain requests, stop the worker and validate the candidate
before committing the selection. Disabled apps validate privately. A response
timeout can leave work running. Read the matching attempt through `GET /active`
before retrying (D13).

A failed launch attempts the previous code once if available. Both failures
are reported if recovery fails. The previous selection and configured mode
survive. A failed first activation leaves the app undeployed. Code recovery
keeps any data migrations already applied (D129). A runtime upgrade instead
uses a mandatory checkpoint and validates a copy of the data before committing
the new pin (D84, D123, D136).

## 5. Lifecycle, security and resources

On-demand apps wake for requests and sleep when idle. Always-on apps recover
automatically. Disabled apps receive no traffic. Start and Stop preserve mode.
Explicit Stop pauses automatic recovery until a successful launch, mode change
or host restart. Deploy authority permits enable and disable (D53, D79).
Interrupted work is recovered per app. If a restore cannot safely roll back,
the app stays in maintenance while other apps can serve (D130).

Ordinary requests, SSE and valid app WebSockets keep workers busy. Streams
have separate limits and close when the worker stops. Management upgrades are
refused. Trusted proxy settings govern forwarded addresses and native admin
restrictions. See [reverse proxy](../reference/reverse-proxy.md).

The broker restricts outbound traffic to permitted destinations. Host defaults
and app policy control public egress and optional LAN access (D35, D66, D109).
Worker caps, storage reserves, request limits, process limits, resource samples
and bounded logs are described in [operations](../reference/operations.md).

PocketBase executes scheduled jobs. By default the gateway keeps on-demand apps
with known jobs awake. Optional scheduled sleep is best effort. Unknown timing
or timezone changes can require always-on mode. Missed runs are recorded and
never replayed (D36, D40, D140, D141).

## 6. Portability, notifications and UI

The dashboard uses the same authorization and recovery rules as the API.
Permanent deletion requires exact confirmation and removes the app and its
local backups. Disabling preserves them. Native data and schema editing stay
in PocketBase.

Host alerts cover availability, deployment, resource, backup and scheduling
problems. Each configured channel receives the same alerts. Delivery has
bounded retries, cooldowns and failure reporting (D134). Host mail can also
serve as an opt-in relay for apps (D108).

## 7. App backups and same-app restore

The host selects local ZIPs or encrypted remote Restic storage. Manual backups,
scheduled backups and deploy checkpoints use a consistent stopped copy of one
app. Retention follows successful publication. A required deploy backup must
succeed before promotion. App archives carry release code, runtime identity and
settings, with selectable data and variables. Exported secrets require private
storage. External storage, host credentials and other apps are outside the archive.

A confirmed restore can reconstruct missing release code. Restoring data restores
its matching runtime. The previous state remains available until validation
succeeds. Import creates a separate app or attaches an archive to an existing
app for later restore. App-creating keys inherit host defaults on import (D142).
See [backup policy and recovery](../reference/backups.md) and
[whole-host backup](../backup-and-upgrade.md#back-up-the-whole-host).
