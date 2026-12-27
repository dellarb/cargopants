#!/usr/bin/env bash
# Run the contract gate in a pinned Python container.
# Usage: scripts/check.sh [linux/amd64|linux/arm64]   (default: host arch)
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/test_resources.sh
test_limits "${TEST_CONTRACT_MB:-$((test_ram/8))}"
platform=()
arch_suffix=""
if [ $# -ge 1 ]; then platform=(--platform "$1"); arch_suffix="-${1#linux/}"; fi
# The image tag carries a short content hash of the Dockerfile and the pinned
# requirements, so an unchanged gate is a presence check (sub-second) while
# any pin or Dockerfile change selects a new tag and rebuilds exactly once.
# Cold, the build costs the same one pip install the gate previously paid
# inside every run. Without sha256sum on the host, fall back to always
# building (still a layer-cache hit when inputs are unchanged).
tag="py313"
build_needed=0
if command -v sha256sum >/dev/null 2>&1; then
  digest=$(cat scripts/contract.Dockerfile scripts/requirements-contract.txt | sha256sum | cut -c1-16)
  tag="py313-$digest"
else
  build_needed=1
fi
# The tag also carries the platform suffix (when one is given) so a host-arch
# image is never silently reused for a --platform run, and vice versa. The
# no-platform default tag is unchanged.
image="platform-contract-ci:$tag$arch_suffix"
if [ "$build_needed" = 1 ] || [ -z "$(docker images -q "$image")" ]; then
  docker build -q "${platform[@]}" -t "$image" -f scripts/contract.Dockerfile scripts >/dev/null
fi
docker run --rm "${limits[@]}" "${scratch[@]}" "${platform[@]}" --network bridge -v "$PWD:/src:ro" -w /src "$image" sh -ec '
  uname -m
  python -V
  python -m unittest discover -s tests -v --durations 0 2>&1
  python scripts/contract_checks.py check
'
