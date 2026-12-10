#!/usr/bin/env bash
# Build the test image and run the container e2e groups under ordinary Docker restrictions:
# read-only rootfs, no capabilities, no-new-privileges, default seccomp, no network.
# Usage: scripts/e2e.sh [--platform linux/arm64] [group ...]    (groups: launcher gateway platform)
set -euo pipefail
cd "$(dirname "$0")/.."
platform=()
arch=$(uname -m); case "$arch" in x86_64) arch=amd64 ;; aarch64) arch=arm64 ;; esac
tag="platform-test"
if [ "${1:-}" = "--platform" ]; then platform=(--platform "$2"); arch="${2#linux/}"; tag="platform-test-$arch"; shift 2; fi
scripts/fetch-pocketbase.sh "$arch"
docker build -q "${platform[@]}" --target test -t "$tag" . >/dev/null
docker run --rm "${platform[@]}" --init --read-only --network none --cap-drop ALL \
  --security-opt no-new-privileges:true --memory 2g --pids-limit 512 \
  --tmpfs /data:uid=10001,gid=10001,mode=0700,size=1g \
  -e E2E_REPORT=/data/report.json "$tag" "$@"
