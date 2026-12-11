#!/usr/bin/env bash
# Run cargo in the pinned Rust image with clippy and rustfmt (no host toolchain needed).
# Usage: scripts/cargo.sh [--platform linux/arm64] <cargo args...>
set -euo pipefail
cd "$(dirname "$0")/.."
platform=()
suffix=""
if [ "${1:-}" = "--platform" ]; then platform=(--platform "$2"); suffix="-${2#linux/}"; shift 2; fi
# The image tag carries the platform suffix (when one is given) so a host-arch
# image is never silently reused for a --platform run, and vice versa. The
# no-platform default tag is unchanged (Phase 9).
image="platform-rust-ci:1.90$suffix"
[ -n "$(docker images -q "$image")" ] || docker build -q "${platform[@]}" -t "$image" -f scripts/rust.Dockerfile scripts >&2
docker run --rm "${platform[@]}" --user "$(id -u):$(id -g)" \
  -e CARGO_HOME=/work/target/cargo-home -e CARGO_TARGET_DIR="/work/target$suffix" -e HOME=/tmp \
  -v "$PWD:/work" -w /work "$image" cargo "$@"
