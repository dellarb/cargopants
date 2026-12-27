#!/usr/bin/env bash
# Run cargo in the pinned Rust image with clippy and rustfmt (no host toolchain needed).
# Usage: scripts/cargo.sh [--platform linux/arm64] <cargo args...>
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/test_resources.sh
test_limits "${TEST_RUST_MB:-$((test_ram/4))}"
platform=()
suffix=""
if [ "${1:-}" = "--platform" ]; then platform=(--platform "$2"); suffix="-${2#linux/}"; shift 2; fi
# The image tag carries the platform suffix (when one is given) so a host-arch
# image is never silently reused for a --platform run, and vice versa. The
# no-platform default tag is unchanged.
image="$rust_image$suffix"
[ -n "$(docker images -q "$image")" ] || docker build -q "${platform[@]}" -t "$image" -f scripts/rust.Dockerfile scripts >&2
# Optional compile-jobs cap, forwarded when the caller sets it (test.sh's
# parallel lane caps the cargo lane to cores left over by the e2e fan-out;
# unset means cargo defaults to all cores, as before).
job_env=()
if [ -n "${CARGO_BUILD_JOBS:-}" ]; then job_env=(-e "CARGO_BUILD_JOBS=$CARGO_BUILD_JOBS"); fi
if [ "${TEST_LIBTEST_TIME:-0}" = 1 ]; then
  target_arch=$(uname -m | tr a-z A-Z)
  # Set the runtime flag on test processes only, never on the compiler.
  job_env+=(-e "CARGO_TARGET_${target_arch}_UNKNOWN_LINUX_GNU_RUNNER=env RUSTC_BOOTSTRAP=1")
fi
docker run --rm "${limits[@]}" "${scratch[@]}" "${platform[@]}" --user "$(id -u):$(id -g)" \
  -e CARGO_HOME=/work/target/cargo-home -e CARGO_TARGET_DIR="/work/target$suffix" -e HOME=/tmp \
  "${job_env[@]}" \
  -v "$PWD:/work" -w /work "$image" cargo "$@"
