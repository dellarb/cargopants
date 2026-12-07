# M1 — Execution feasibility

Status: initial harness authored; build/test and actual JavaScript integration outstanding.

## Fixed-fixture probe

The initial Rust probe starts two child processes from the same executable. Each owns its own synthetic SQLite file, compiles the same fixed WAT fixture, invokes it twice with fresh stores and calls a parameterised SQL host operation. A deliberate infinite guest loop must trap on fuel exhaustion, then normal execution resumes. The supervisor checks independent persisted counter values. No WASI interfaces are linked.

This is a preliminary probe of Wasmtime embedding and process mechanics only. It is not proof of JavaScript execution, general SQL safety, host-call timeouts, robust lifecycle supervision, cross-app security or aggregate resource enforcement.

## Next gate: actual JavaScript engine

Evaluate a maintained QuickJS-in-WASM engine (including Javy's custom plugin mechanism) or an equivalent maintained JS engine compiled to WASM. Javy's ordinary stdin/stdout model alone is not sufficient: guest JS must synchronously or asynchronously call explicitly mediated host capabilities. Prove the host bridge before choosing the final ABI. Keep uploaded bundles JavaScript, not arbitrary user-supplied WASM, unless a design change is approved.

References:
- https://bytecodealliance.github.io/javy/using/extending/
- https://docs.wasmtime.dev/api/wasmtime/struct.Store.html
- https://docs.wasmtime.dev/api/wasmtime/struct.StoreLimitsBuilder.html

Required evidence before M2:

1. Build and run the probe; commit Cargo.lock and record the toolchain and exact dependency versions.
2. Replace the WAT-only guest with a real JavaScript fixture inside Wasmtime. Show request input/output and an authorised host SQL call. Compile externally if needed; do not implement a JS interpreter.
3. Demonstrate guest state reset, deliberate JS infinite-loop interruption, memory cap, and forbidden filesystem/network/host-call attempts. No raw WASI access.
4. Demonstrate simultaneous independent apps and process crash containment with real JavaScript workloads.
5. Record cold/steady-state timings, process/container memory and AMD64/ARM64 build/test results. Document any unavailable hardware or limits. Do not claim target compliance from the WAT probe.
6. Stop for review if the guest bridge, resource limits or one-binary constraint cannot be achieved. Do not introduce additional runtime services.

Use only synthetic data. The complete acceptance tests and exclusions are in spike-requirements.md.
