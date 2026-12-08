# M1 execution feasibility — measured results

8 December 2026. Tested commit: ac99355d55cd90b751d733f87e937154d7a200c9.
[Successful dual-architecture CI](https://github.com/dellarb/esky/actions/runs/47949130582).

All release-build test, benchmark and packaging steps passed on native Ubuntu 24.04 AMD64 and ARM64 GitHub-hosted runners (two CPUs each). This is evidence for the original Rust/QuickJS/Wasmtime execution spike, not for PocketBase.

| Metric | AMD64 | ARM64 | Original target |
|---|---:|---:|---:|
| Cold worker first response p95 (20 fresh workers) | 20.629 ms | 18.918 ms | 500 ms cold HTTP |
| Warm IPC p95 (600 calls) | 4.129 ms | 3.267 ms | 50 ms warm HTTP |
| Ten simultaneous worker IPC p95 (300 calls) | 18.768 ms | 14.601 ms | 50 ms warm HTTP |
| Individual idle RSS p95 after warm workload | 22,576 KiB | 20,188 KiB | 50 MB |
| Ten-worker summed RSS | 208,492 KiB | 196,240 KiB | — |
| Ten-worker summed PSS | 57,296 KiB | 52,612 KiB | — |
| Executable bytes | 31,595,128 | 27,240,808 | — |
| Uncompressed image bytes | 109,798,000 | 128,068,445 | — |
| Gzipped docker-save stream bytes | 39,498,765 | 37,979,514 | 100 MB compressed image |

The timing workload is a fixed JS increment capability on fresh SQLite files, using IPC, not HTTP or full application traffic. Cold timing excludes an intervening diagnostic sample. PSS shares memory proportionally; it is not container total memory. Gzipped docker-save size approximates compressed image size, not exact registry layer transfer size. Targets for complete gateway, 100 dormant apps, real app traffic and container resource usage remain unmeasured.

Verified: actual JS in WASM, fresh guest state, fuel interruption, allocation rejection, app-local independent SQLite, parameter binding, authorizer and rollback regression tests, abrupt worker termination followed by continued service from nine other workers and restart with data preserved, and one-shot non-root read-only-root container with one writable bind mount. Native process restart used the external test driver, not a built-in supervisor.

Not verified: hard aggregate resource enforcement, arbitrary hostile JS isolation, migration authorization, full deployment recovery, gateway, durable cron, key scoping, production readiness. The original architecture spike is preserved, not a finished platform.

Resolved lock files and benchmark JSON artifacts were uploaded by CI:
- AMD64 locks artifact 16118503815, ARM64 locks artifact 16118873316.
- AMD64 benchmark artifact 16120055025, ARM64 benchmark artifact 16118617511.
- Lock archive contains Cargo.lock and guest/Cargo.lock; these are not yet committed. Preserve the artifacts before their March 2027 expiry if resuming the Rust spike.

The operator is now considering a PocketBase-native app contract. See [decision note](pocketbase-direction.md). Do not start a second backend implementation without deciding the product direction.
