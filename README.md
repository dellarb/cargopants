# Esky

A lightweight self-hosted application platform for coding agents.

**Status: PB1 compatibility and isolation tests passed; PB2 gateway lifecycle implementation in CI. Not production-ready.**

[PB2 gateway scope and evidence](docs/pb2-gateway.md)

[Measured M1 results](docs/m1-results.md) · [PocketBase-native direction](docs/pocketbase-direction.md) · [PB1 isolation plan](docs/pb1-isolation.md)

The intended distribution is one Docker container and one persistent data directory. A gateway will supervise independent native PocketBase application processes, waking them on demand. PB1 verified representative isolation controls; PB2 implements the initial gateway for trusted private hosting. No Docker socket or required external services.

The original Rust/Wasmtime spike below is preserved as historical feasibility evidence; it is not a second product backend.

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

The guest build requires Rust's wasm32-wasip1 target and a WASI SDK for QuickJS's C sources (CI uses SDK 27). The build script now AOT-compiles the trusted WASM guest for the target architecture and embeds the native artifact in the executable. The worker only deserializes that build-time artifact. AOT validation and benchmark CI passed on both architectures. The source JavaScript is provided via a bounded in-memory stream; the general SQL probe exposes parameterised query, execute and atomic batch transactions, with an authorizer and bounded results. SQL verification passed on both architectures. Do not start M2 until the M1 evidence and remaining security tests are reviewed.

## M1 container and concurrency smoke tests

```sh
python3 scripts/benchmark-concurrent.py target/release/esky
# Linux release binary built on Ubuntu 24.04 or a compatible baseline
mkdir -p data
sudo chown 10001:10001 data
docker compose -f compose.spike.yml up --build --abort-on-container-exit --exit-code-from esky
```

The container is non-root, network-disabled, read-only except for the bind mount, and runs a one-shot synthetic probe. It exits after the test; it is **not** a hosting service. Use a new data directory for another run; do not remove existing app data. CI builds the container from the native release binary (not a source-building Dockerfile yet). No image is published. Packaging and ten-worker tests passed on both architectures.
