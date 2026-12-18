# Docs index

The product name is a working title; see [naming.md](naming.md).

## Governing (authoritative, single copy)

| Doc | Purpose |
| --- | --- |
| [v1-spec.md](v1-spec.md) | V1 functional scope, baseline and decisions. |

## Contract set

| Doc | Purpose |
| --- | --- |
| [../contract/openapi.yaml](../contract/openapi.yaml) | Authoritative OpenAPI 3.1 contract (`openapi.json` is generated). |
| [../contract/SKILL.md](../contract/SKILL.md) | Initial agent workflow guide, served as `/SKILL.md`. |
| [contract-decisions.md](contract-decisions.md) | Resolved contract edges `D1`–`D101` with rationale (D101: the document extensions openpyxl, python-docx, python-pptx, pypdf and reportlab — one Python worker, document output, in-place edits, fidelity guards; D100: rxing, QR code and barcode recognition from images — the fifth trusted extension; D99: extension workspace access — a persistent per-app workspace that trusted extensions read and write through gateway-mediated, confined, atomic file operations beside the unchanged inline mode; D98: declining an optional extension declaration; D97: the email extensions Mail Parser and MSG Parser — `mail-parser` EML/MIME and `msg-parser` MSG, the same catalogue, grants, channel and email operations; D96: Office Oxide, the second trusted extension — DOC/DOCX/XLS/XLSX/PPT/PPTX, the same catalogue, grants and channel; D95: trusted extensions — catalogue, host enablement, host-only grants, release declarations and promotion approval, superseding D94's PDF Reader add-on; D93: Import on an app's page attaches the archive to that app's backups, restored with the normal Restore; D92: Deploy keys manage an app's external custom hostnames, never the app base range, and removing the primary external name resets it to the generated name; D91: audit fixes: bounded realtime streams and open-file limit, streamed-body deadline, idle-stream eviction, descriptor-based tree walks, tolerant startup sweeps, `backup_failed` notifications, isolated archive database check, host-only app cookies; D90: the largest app request body is the host setting `request_body_max_bytes`, default 128 MiB; D89: realtime streams free their request slots and app request bodies stream; D88: unknown hosts can redirect to a fixed URL, one setting for names under the app base and one for any other host; D87: release upload accepts ZIP, tar.gz and tar with identical tree rules; D86: pending staged count excludes older rollback candidates and formerly-active releases are offered as Rollback; D83: backup policy is host-level, with named schedules and one deploy policy; D77: a key can be switched off and on again without revoking it; D76: a signed-in host's dashboard session opens any app's native admin through a short grant; D75: managed-identity emails are `<BINARY_NAME>-managed-…`, generated identities only; D74: PocketBase's own log is readable, host-only and read-only; D73: Telegram messages formatted for readability; D72: the worker is told its primary public URL; D71: host human-account creation authorized on its own; D64: scoped app-operator keys that create and delete apps; D59: opt-in local ZIP backups with a staged, same-app restore; D58: optional write-once release notes in a request header; D57: per-connector event selections with the legacy global list as fallback; D56: granular opt-in notification kinds; D51: generated and custom hostnames, one movable primary; D49 covers portable application isolation. D48: delivery reliability and counts. D47: stock directory layout as seen by hooks; D36: scheduled jobs kept awake unless the host setting allows sleep; D38: capability matrix; D39: egress broker readiness). |
| [permissions.md](permissions.md) | Caller × operation permission matrix (checked against the contract). |
| [state-machine.md](state-machine.md) | App lifecycle × mode state machine and failure cases. |
| [extensions.md](extensions.md) | Trusted extensions: release declarations, host grants and enablement, promotion approval, the private channel, workspace invocation, the PDFium and Office Oxide references, migration and how a further extension is added. |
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
