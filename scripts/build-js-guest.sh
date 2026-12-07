#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
rustup target add wasm32-wasip1
# rquickjs-sys accepts WASI_SDK pointing to a wasi-sdk install.
# With no override, its documented SDK acquisition mechanism is used.
cargo build --manifest-path guest/Cargo.toml --target wasm32-wasip1 --target-dir guest/target --release
