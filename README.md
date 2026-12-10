# PocketBase hosting platform (working title)

Self-hosted, agent-first hosting platform for **stock PocketBase** apps: one
container, one `./data` bind mount, a Rust gateway that routes by hostname
and supervises one sandboxed native PocketBase worker per active app.

**Status: Phase 0 — specification and API contract frozen for operator
review. No application code yet.** Every endpoint in the contract is marked
`planned`.

| What | Where |
| --- | --- |
| Doc index | [`docs/README.md`](docs/README.md) |
| Functional spec | [`docs/v1-spec.md`](docs/v1-spec.md) |
| Phase plan | [`docs/v1-phases.md`](docs/v1-phases.md) |
| API contract (source) | [`contract/openapi.yaml`](contract/openapi.yaml) |
| Agent guide (draft `/SKILL.md`) | [`contract/SKILL.md`](contract/SKILL.md) |
| Agent rules | [`AGENTS.md`](AGENTS.md) |

## Checks

```sh
scripts/check.sh               # host architecture
scripts/check.sh linux/arm64   # ARM64 (QEMU on an AMD64 host)
python3 scripts/contract_checks.py render   # after editing openapi.yaml
```

The product name is a placeholder; see [`docs/naming.md`](docs/naming.md).
