# Esky

A lightweight self-hosted application platform for coding agents.

**Status: M1 architecture spike. Not production-ready.**

The intended distribution is one Rust executable, one Docker container and one persistent data directory. A gateway supervises independent per-app processes, each with SQLite and sandboxed JavaScript running inside Wasmtime. Agents upload prebuilt bundles through a scoped API. No Docker socket or required external services.

[Agreed spike requirements](docs/spike-requirements.md) · [M1 execution feasibility](docs/m1-execution.md)

## Initial probe

The fixed WAT probe passed on AMD64 and ARM64. The new JavaScript probe embeds a QuickJS guest built with rquickjs and executes source JavaScript in fresh Wasmtime instances. The JavaScript probe passed on both AMD64 and ARM64; it does not implement the full app gateway or claim production isolation.

```sh
cargo test
cargo run -- probe ./probe-data
```

Use a new probe directory each run. Only synthetic data is created. A passing probe is not completion of M1.

## JavaScript probe

```sh
bash scripts/build-js-guest.sh
cargo test --release --features js-probe
cargo run --release --features js-probe -- js-probe ./js-probe-data
python3 scripts/benchmark-js.py target/release/esky
```

The guest build requires Rust's wasm32-wasip1 target and a WASI SDK for QuickJS's C sources (CI uses SDK 27). The build script now AOT-compiles the trusted WASM guest for the target architecture and embeds the native artifact in the executable. The worker only deserializes that build-time artifact. AOT validation and benchmark CI passed on both architectures. The source JavaScript is provided via a bounded in-memory stream; the general SQL probe exposes parameterised query, execute and atomic batch transactions, with an authorizer and bounded results. New SQL verification is pending. Do not start M2 until the M1 evidence and remaining security tests are reviewed.
