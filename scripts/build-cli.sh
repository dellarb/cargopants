#!/usr/bin/env bash
# Cross-build the CLI release assets for all six targets on one Docker host, into build/cli/.
# Usage: scripts/build-cli.sh <tag>   (the release tag, e.g. v0.1.0)
# The Release workflow builds on native runners instead. Use this when they are unavailable.
set -euo pipefail
cd "$(dirname "$0")/.."
# Pinned by digest: Rust 1.93, Zig 0.16.
image=ghcr.io/rust-cross/cargo-zigbuild@sha256:e98041d7748fa23021dc2ceabd710cf86548bdec7e934da7cc6c152f15566e69
tag=${1:?usage: scripts/build-cli.sh <tag>}
out=build/cli
rm -rf "$out"
mkdir -p "$out"
while read -r target asset; do
  docker run --rm --user "$(id -u):$(id -g)" -e HOME=/tmp \
    -e CARGO_HOME=/work/target/cargo-home -e CARGO_TARGET_DIR=/work/target/cli-cross \
    -v "$PWD:/work" -w /work "$image" \
    cargo zigbuild --release --locked --manifest-path cli/Cargo.toml --target "$target"
  exe=cargopants
  case $asset in *.exe) exe+=.exe ;; esac
  cp "target/cli-cross/$target/release/$exe" "$out/$asset"
done <<'TARGETS'
x86_64-unknown-linux-musl cargopants-linux-amd64
aarch64-unknown-linux-musl cargopants-linux-arm64
x86_64-apple-darwin cargopants-macos-amd64
aarch64-apple-darwin cargopants-macos-arm64
x86_64-pc-windows-gnu cargopants-windows-amd64.exe
aarch64-pc-windows-gnullvm cargopants-windows-arm64.exe
TARGETS
CARGO=scripts/cargo.sh scripts/package-cli.sh "$tag" "$out"
echo "Release assets are in $out"
