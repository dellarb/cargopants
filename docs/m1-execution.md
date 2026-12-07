# M1 — Execution feasibility

Status: fixed WAT probe passed on AMD64 and ARM64 ([CI evidence](https://github.com/dellarb/esky/actions/runs/47873364789)). QuickJS JavaScript probe implementation submitted; validation pending.

## Fixed-fixture probe

The initial Rust probe starts two child processes from the same executable. Each owns its own synthetic SQLite file, compiles the same fixed WAT fixture, invokes it twice with fresh stores and calls a parameterised SQL host operation. A deliberate infinite guest loop must trap on fuel exhaustion, then normal execution resumes. The supervisor checks independent persisted counter values. No WASI interfaces are linked.

This is a preliminary probe of Wasmtime embedding and process mechanics only. It is not proof of JavaScript execution, general SQL safety, host-call timeouts, robust lifecycle supervision, cross-app security or aggregate resource enforcement.

## Next gate: actual JavaScript engine

The candidate implementation uses rquickjs 0.12.2 (QuickJS bindings), compiled into a small trusted wasm32-wasip1 command adapter. It deliberately does not require Javy's compiler/plugin tooling or a Node runtime. The native Rust binary embeds the built guest bytes and caches the compiled module within each worker. Every call gets a fresh Store, WASI context, QuickJS runtime and context. The guest reads source text from bounded in-memory stdin and returns a string through bounded stdout. A synchronous typed esky.increment import performs a fixed parameterised SQLite operation against the host-selected database. Guest JS never supplies a filesystem path or database identity. No preopens, inherited environment, inherited host I/O, module loader or network permissions.

The new test runs two workers with real JS, checks their independent counters, JSON response, guest global reset, Wasmtime fuel interruption, absent ungranted JS globals and rejection of an 80 MiB allocation. It also records module compilation and invocation timing (debug-build diagnostic only, not benchmarks). These are intended checks; do not mark as passed until CI confirms.

The temporary js-probe feature preserves the original standalone WAT probe and requires a build-time generated WASM asset; the final executable must embed the guest. General SQL, malicious module resolution attempts, process crash containment, host-call timeouts and aggregate resource enforcement remain unproven. Absence of globals is not proof against sandbox escape. Commit the resolved Cargo.lock files from successful builds before declaring the milestone reproducible.

References for this approach: https://docs.rs/rquickjs/0.12.2/rquickjs/ and https://docs.rs/crate/rquickjs-sys/0.12.1 .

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
