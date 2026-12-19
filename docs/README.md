# Docs index

The product name is a working title; see [naming.md](naming.md).

## Start here

| Doc | Purpose |
| --- | --- |
| [../README.md](../README.md) | Quick start: install, scoped deploy key, first deploy, update, backup and restore, rollback; terminology table. |
| [../CHANGELOG.md](../CHANGELOG.md) | Release and upgrade notes. |
| [../CONTRIBUTING.md](../CONTRIBUTING.md) | How to build, test and send a change; project layout. |
| [../SECURITY.md](../SECURITY.md) | Private vulnerability reporting and supported versions. |
| [../THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md) | Third-party components and licences, and the pending project-licence decision. |

## Governing (authoritative, single copy)

| Doc | Purpose |
| --- | --- |
| [v1-spec.md](v1-spec.md) | V1 functional scope, baseline and decisions. |

## Contract set

| Doc | Purpose |
| --- | --- |
| [../contract/openapi.yaml](../contract/openapi.yaml) | Authoritative OpenAPI 3.1 contract (`openapi.json` is generated). |
| [../contract/SKILL.md](../contract/SKILL.md) | Initial agent workflow guide, served as `/SKILL.md`. |
| [contract-decisions.md](contract-decisions.md) | Resolved contract edges `D1`–`D105` with rationale (D105: one-click stock admin, the default for eligible apps: the D76 grant also signs the stock dashboard in as the app's named superuser through PocketBase's own sign-in, MFA and every stock rule intact, falling back to the normal login; the sealed credential is kept only while the feature is on; D103: the bundled extension runtime — trusted extensions, Office Oxide, the email extensions, optional-declaration declines, workspace access, rxing, the document extensions and catalogue summaries — is removed — no extension catalogue, grants, private channel, workers, workspace or extension UI; upgrade drops the extension tables and keeps all app data; D93: Import on an app's page attaches the archive to that app's backups, restored with the normal Restore; D92: Deploy keys manage an app's external custom hostnames, never the app base range, and removing the primary external name resets it to the generated name; D91: audit fixes: bounded realtime streams and open-file limit, streamed-body deadline, idle-stream eviction, descriptor-based tree walks, tolerant startup sweeps, `backup_failed` notifications, isolated archive database check, host-only app cookies; D90: the largest app request body is the host setting `request_body_max_bytes`, default 128 MiB; D89: realtime streams free their request slots and app request bodies stream; D88: unknown hosts can redirect to a fixed URL, one setting for names under the app base and one for any other host; D87: release upload accepts ZIP, tar.gz and tar with identical tree rules; D86: pending staged count excludes older rollback candidates and formerly-active releases are offered as Rollback; D83: backup policy is host-level, with named schedules and one deploy policy; D77: a key can be switched off and on again without revoking it; D76: a signed-in host's dashboard session opens any app's native admin through a short grant; D75: managed-identity emails are `<BINARY_NAME>-managed-…`, generated identities only; D74: PocketBase's own log is readable, host-only and read-only; D73: Telegram messages formatted for readability; D72: the worker is told its primary public URL; D71: host human-account creation authorized on its own; D64: scoped app-operator keys that create and delete apps; D59: opt-in local ZIP backups with a staged, same-app restore; D58: optional write-once release notes in a request header; D57: per-connector event selections with the legacy global list as fallback; D56: granular opt-in notification kinds; D51: generated and custom hostnames, one movable primary; D49 covers portable application isolation. D48: delivery reliability and counts. D47: stock directory layout as seen by hooks; D36: scheduled jobs kept awake unless the host setting allows sleep; D38: capability matrix; D39: egress broker readiness). |
| [permissions.md](permissions.md) | Caller × operation permission matrix (checked against the contract). |
| [state-machine.md](state-machine.md) | App lifecycle × mode state machine and failure cases. |
| [naming.md](naming.md) | Naming constants and operator env vars. |
| [credentials.md](credentials.md) | The two operator credentials (encryption key and configured management key): precedence, startup refusals, Compose/env-file setup, private key backup and restore, replacing only the management key (D12, D45). |
| [threat-model.md](threat-model.md) | Assets, actors, invariants, capability fallbacks. |
| [reverse-proxy.md](reverse-proxy.md) | Caddy and Nginx Proxy Manager (untested) setup, shared network, wildcard DNS/TLS. |
| [production.md](production.md) | Production single-container Compose example and quickstart: isolation modes and upgrades, data-dir/user-namespace ownership, HTTPS proxy defaults, resource/PID/log bounds, restart and health. |

Precedence: the spec wins over everything; contract decisions refine the
spec without changing approved behaviour; the OpenAPI file and permission
matrix must agree (enforced by `scripts/contract_checks.py`).

The gated phase plan, phase handoffs, engineering policy, release
checklist and spike findings are operator-held outside this repository;
they are deliberately not part of the published tree.

## Spike evidence

The read-only spike evidence behind the spec's baseline is held outside
this repository. Where it conflicts with the spec, the spec wins.
