# M1 — Execution feasibility

Status: fixed WAT probe passed on AMD64 and ARM64 ([CI evidence](https://github.com/dellarb/esky/actions/runs/47873364789)). QuickJS JavaScript probe passed on both architectures ([CI evidence](https://github.com/dellarb/esky/actions/runs/47875596502)). AOT engine loading and release-build benchmark implementation submitted; validation pending.

## Fixed-fixture probe

The initial Rust probe starts two child processes from the same executable. Each owns its own synthetic SQLite file, compiles the same fixed WAT fixture, invokes it twice with fresh stores and calls a parameterised SQL host operation. A deliberate infinite guest loop must trap on fuel exhaustion, then normal execution resumes. The supervisor checks independent persisted counter values. No WASI interfaces are linked.

This is a preliminary probe of Wasmtime embedding and process mechanics only. It is not proof of JavaScript execution, general SQL safety, host-call timeouts, robust lifecycle supervision, cross-app security or aggregate resource enforcement.

## Next gate: actual JavaScript engine

The candidate implementation uses rquickjs 0.12.2 (QuickJS bindings), compiled into a small trusted wasm32-wasip1 command adapter. It deliberately does not require Javy's compiler/plugin tooling or a Node runtime. The native Rust binary embeds the trusted AOT-compiled guest and loads it once in each worker; the build uses the same pinned Wasmtime version and shared target configuration. Every call gets a fresh Store, WASI context, QuickJS runtime and context. The guest reads source text from bounded in-memory stdin and returns a string through bounded stdout. A synchronous typed esky.increment import performs a fixed parameterised SQLite operation against the host-selected database. Guest JS never supplies a filesystem path or database identity. No preopens, inherited environment, inherited host I/O, module loader or network permissions.

The new test runs two workers with real JS, checks their independent counters, JSON response, guest global reset, Wasmtime fuel interruption, absent ungranted JS globals and rejection of an 80 MiB allocation. It also records module compilation and invocation timing (debug-build diagnostic only, not benchmarks). These checks passed on AMD64 and ARM64 in the linked CI run.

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

## AOT and release benchmark

Initial debug CI measured 20.545–26.826 seconds for compilation of the common 850,446-byte WASM engine, and eight fresh guest/SQLite invocations in 2.912–19.367 ms. This makes per-worker compilation unsuitable for on-demand hosting. The AOT implementation compiles once during the host executable build and embeds the architecture-specific serialized module. Never deserialize an artifact from an application upload, external cache or mutable app data. Explicit target configuration avoids builder-specific CPU feature inference. Exact Wasmtime version and configuration must match; CI must verify both architectures.

The release benchmark measures 20 sequential new worker processes, 30 warm invocations each, first response latency (process spawn to readiness plus first invocation IPC; excludes the intervening /proc sample), and RSS/PSS/peak RSS from Linux /proc. It creates fresh synthetic databases and validates every response. It reports nearest-rank p95 and median, not hard gate assertions. It is a worker-only diagnostic, not a gateway HTTP or container benchmark, and does not prove concurrent active/dormant application scale. Compare with the agreed targets without declaring M1 complete. No general SQL, crash containment or container packaging in this change. Commit resolved lock files as a separate reproducibility step.
