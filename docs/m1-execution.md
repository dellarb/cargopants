# M1 — Execution feasibility

Status: fixed WAT probe passed on AMD64 and ARM64 ([CI evidence](https://github.com/dellarb/esky/actions/runs/47873364789)). QuickJS JavaScript probe passed on both architectures ([CI evidence](https://github.com/dellarb/esky/actions/runs/47875596502)). AOT engine loading and release-build benchmarks passed both architectures ([CI](https://github.com/dellarb/esky/actions/runs/47943023610)). General SQL, concurrency, termination/restart and container smoke tests passed both architectures ([CI](https://github.com/dellarb/esky/actions/runs/47949130582)). See [measured results](m1-results.md) and [proposed PocketBase direction](pocketbase-direction.md).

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

The release benchmark measures 20 sequential new worker processes, 30 warm invocations each, first response latency (process spawn to readiness plus first invocation IPC; excludes the intervening /proc sample), and RSS/PSS/peak RSS from Linux /proc. It creates fresh synthetic databases and validates every response. It reports nearest-rank p95 and median, not hard gate assertions. It is a worker-only diagnostic, not a gateway HTTP or container benchmark, and does not prove concurrent active/dormant application scale. Compare with the agreed targets without declaring M1 complete. Subsequent changes added general SQL, crash containment and container packaging, verified in the final CI run. Commit resolved lock files as a separate reproducibility step.

## General SQL capability probe

The guest now exposes esky.db.query(sql, params), execute(sql, params), and transaction([{kind,sql,params}, ...]). Query returns columns and arrays of rows, execute returns changes, transaction returns ordered results. Transaction is an atomic batch, not an async callback or a cross-invocation transaction. Only JSON scalar parameters are accepted; BLOB and integers outside the JS safe range are rejected. Runtime SQL is DML only. Schema creation/migration is a separate operator-controlled responsibility, not implemented here.

The host uses a bounded JSON message over validated WASM memory offsets. It binds values using rusqlite, rejects multiple statements, applies a default-deny SQLite authorizer (main nonreserved application tables, limited function allowlist, no DDL/ATTACH/PRAGMA/load_extension), per-call VM instruction and time budgets, SQLite limits, a busy timeout, and bounded rows/result bytes. Transactions are committed only after successful result encoding; rejected operations roll back. Guest errors are generic; host cleanup failures trap. The previous increment fixture remains solely for comparison and is not the intended platform API.

CI runs direct host unit tests and the JavaScript fixture in both independent application processes. Tests cover injection via bound parameter, atomic rollback, protected tables, cross-app attach, unsafe SQL, expensive recursive queries, parameter mismatch and subsequent valid access. These tests are not a full security audit. Database quota, OS/process limits, hard interruption of native I/O, migration authorizer, virtual-table/schema restrictions and aggregate limits still require work. No M2 work begun.

## Concurrency, process termination and packaging

The ten-worker benchmark starts ten real JS workers concurrently, exercises 30 rounds of parallel invocations and samples summed RSS/PSS after the workload. It then kills one process, verifies the other nine still respond, starts a new process with the same database, and checks persisted counter values. The test driver is an external supervisor, not the future gateway; it proves process isolation for abrupt termination, not automatic crash recovery, crash during an in-flight write, or containment of arbitrary native memory exhaustion. The workload uses the original fixed increment fixture to keep comparison with earlier benchmarks meaningful.

The Dockerfile packages the CI-built native Linux executable into an Ubuntu 24.04 runtime image. CI smoke-tests a single container with an unprivileged UID, read-only root filesystem, no network, all capabilities dropped, no-new-privileges and a single writable bind mount. The image runs a synthetic one-shot probe, not a platform gateway. CI reports uncompressed image size and compressed docker-save stream size (not exact registry transfer size). Source build and dependency lock reproducibility are still outstanding. Both jobs passed; see measured results.

## SQL integration correction

The first SQL CI run passed the native unit test but trapped in the JS integration fixture on both architectures. SQLite's authorizer can report a NULL database and empty column for COUNT(*)/column-free reads; this behavior was reproduced with a local SQLite authorizer callback. The corrected rule admits that exact case only for names obtained from the trusted main schema ordinary-table inventory, excluding platform/system names, views, virtual/shadow tables and temp/attached tables. Added native and guest regressions for normal counts and protected counts. The guest diagnostic path uses bounded in-memory stderr and is intended for synthetic probes only, not production logging. Both architecture jobs passed the corrected regression tests.
