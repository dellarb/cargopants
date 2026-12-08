# Esky agent instructions

Read docs/spike-requirements.md first; it is the governing design and scope. Read docs/m1-execution.md and docs/m1-results.md for the verified original spike. The operator is considering the alternative in docs/pocketbase-direction.md; do not start M2 against either backend until the architecture/security trade-off is explicitly resolved. Preserve the existing M1 evidence and code.

- Work directly on main. Do not create branches without explicit approval.
- Rust multiprocess monolith: one executable, one container, one persistent bind mount. No Docker socket, Redis, Postgres, external executor, build service or sidecars.
- Guest JavaScript runs inside Wasmtime, never directly in the Rust host; fresh guest per request or job. Do not silently replace the execution model.
- Use synthetic data only. Do not deploy to production or introduce real user data.
- Implement M1 first. Demonstrate two supervised independent processes, actual JavaScript guest execution, parameterised SQLite host calls, fresh guest state and bounded interruption. WAT-only probes do not pass the gate.
- Use maintained dependencies, commit Cargo.lock, document the selected JS engine and ABI, build/test AMD64 and ARM64. Do not claim tests passed unless executed.
- If a requirement is impractical, report the evidence and smallest alternative. Do not expand scope or build M2–M4 until M1 is verified.
- Keep secrets out of Git. Do not publish images or release without separate authorisation.
