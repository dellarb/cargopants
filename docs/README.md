# Docs index

The product name is a working title; see [naming.md](naming.md).

## Governing (authoritative, single copy)

| Doc | Purpose |
| --- | --- |
| [v1-spec.md](v1-spec.md) | V1 functional scope, baseline and decisions. |
| [v1-phases.md](v1-phases.md) | Gated phase plan, common agent instruction, handoff template. |

## Phase 0 contract set

| Doc | Purpose |
| --- | --- |
| [../contract/openapi.yaml](../contract/openapi.yaml) | Authoritative OpenAPI 3.1 contract (`openapi.json` is generated). |
| [../contract/SKILL.md](../contract/SKILL.md) | Initial agent workflow guide, served as `/SKILL.md`. |
| [contract-decisions.md](contract-decisions.md) | Resolved contract edges `D1`–`D42` with rationale (D36: scheduled jobs kept awake by default, wake gated off; D38: capability matrix; D39: egress broker readiness). |
| [permissions.md](permissions.md) | Caller × operation permission matrix (checked against the contract). |
| [state-machine.md](state-machine.md) | App lifecycle × mode state machine and failure cases. |
| [naming.md](naming.md) | Naming constants and operator env vars. |
| [credentials.md](credentials.md) | The two operator credentials (encryption key and configured management key): precedence, startup refusals, Compose/env-file setup, private key backup and restore, replacing only the management key (D12, D45). |
| [threat-model.md](threat-model.md) | Assets, actors, invariants, capability fallbacks. |
| [porting-plan.md](porting-plan.md) | What is ported from the spike, with which tests. |
| [engineering-policy.md](engineering-policy.md) | Fixtures, CI gates, dependency and lockfile policy. |
| [release-checklist.md](release-checklist.md) | Phase 8 release checklist, baseline comparison, supported kernels, upgrade notes (see also [../CHANGELOG.md](../CHANGELOG.md)). |
| [reverse-proxy.md](reverse-proxy.md) | Caddy and Nginx Proxy Manager (untested) setup, shared network, wildcard DNS/TLS. |
| [production.md](production.md) | Production single-container Compose example and quickstart: kernel preflight, data-dir/user-namespace ownership, HTTPS proxy defaults, resource/PID/log bounds, restart and health. |
| [handoffs/](handoffs/) | Phase gate handoffs (including the Phase 4 scheduled-sleep gate, the D40 report-only wake monitor and the Phase 10 acceptance run). |

Precedence: the spec wins over everything; contract decisions refine the
spec without changing approved behaviour; the OpenAPI file and permission
matrix must agree (enforced by `scripts/contract_checks.py`).

## Spike evidence (project root `spike/`, read-only)

`docs/pocketbase-direction.md`, `docs/pb1-isolation.md`,
`docs/pb2-gateway.md` are current evidence; M1 docs are historical. Where
they conflict with the spec, the spec wins.
