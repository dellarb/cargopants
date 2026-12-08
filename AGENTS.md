# Esky agent instructions

The operator selected vanilla PocketBase as the sole application backend on 8 December 2026. Read docs/pocketbase-direction.md and docs/pb1-isolation.md for the current architecture and gate. docs/spike-requirements.md, docs/m1-execution.md and docs/m1-results.md preserve the original WASM experiment and hosting objectives, not an instruction to implement two backends.

- Work directly on main. Do not create branches without explicit approval.
- Preserve original M1 source and evidence; no further bespoke JS/SQL backend work.
- One container, one data mount, no Docker socket, nested container runtime, external executor or required sidecars/services.
- PB1 uses a shared pinned stock PocketBase executable and a lightweight launcher/supervisor, one process per active app. Preserve vanilla application portability; do not fork PB.
- Evaluate Landlock/seccomp as a fail-closed isolation candidate; do not claim same-UID processes alone isolate untrusted code. No production use or hostile tenancy until the boundary is reviewed.
- Do not weaken Docker's security profile or add elevated capabilities to make a test pass without operator approval.
- Use synthetic data only, test native AMD64 and ARM64, record actual results and limitations. PB1 extended tests passed and operator authorized PB2 gateway development for trusted private hosting. Read docs/pb2-gateway.md. No deployment API or dashboard until lifecycle evidence is reviewed.
- No new branches, published images or production deployment without explicit approval.
