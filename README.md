# Esky

A lightweight self-hosted application platform for coding agents.

**Status: M1 architecture spike. Not production-ready.**

The intended distribution is one Rust executable, one Docker container and one persistent data directory. A gateway supervises independent per-app processes, each with SQLite and sandboxed JavaScript running inside Wasmtime. Agents upload prebuilt bundles through a scoped API. No Docker socket or required external services.

[Agreed spike requirements](docs/spike-requirements.md) · [M1 execution feasibility](docs/m1-execution.md)

## Initial probe

The initial source tests the Rust process and Wasmtime host-call mechanics with a fixed WAT fixture. It does **not** yet execute JavaScript, accept arbitrary bundles, implement a gateway or claim production isolation.

```sh
cargo test
cargo run -- probe ./probe-data
```

Use a new probe directory each run. Only synthetic data is created. A passing probe is not completion of M1.

The next gate is the JavaScript-in-WASM engine and host ABI. Do not start the dashboard or application platform until that gate has evidence.
