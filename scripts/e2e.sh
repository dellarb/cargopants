#!/usr/bin/env bash
# Build the test image and run the container e2e groups under ordinary Docker restrictions:
# read-only rootfs, no capabilities, no-new-privileges, default seccomp, no network. The resolver
# config points at a loopback mock the phase4 group serves (D35 DNS tests).
# Usage: scripts/e2e.sh [--platform linux/arm64] [group ...]    (groups: launcher gateway platform releases phase3 phase4 phase5 dashboard notifications phase10 clientaddress stockcompat;
#                       plus the phase4 shards phase4-egress phase4-scheduled-default phase4-scheduled-monitor
#                       phase4-scheduled-gated phase4-memory that scripts/test.sh fans out to separate containers)
# Environment hooks used by scripts/test.sh's parallel e2e lane:
#   E2E_SKIP_BUILD=1   skip fetch+build when the image already exists (the
#                      runner builds once, then fans groups out to containers)
#   E2E_BUILD_ONLY=1   fetch+build only, then exit (the runner's warm step)
#   E2E_CADDY_BIN      host path to a stock Caddy binary, mounted read-only into the
#                      test container for the clientaddress group's HTTPS case (skipped
#                      with a message when unset; nothing else needs the network)
#   E2E_EXTRA=<flags>  extra `docker run` flags, e.g. --add-host if a case needs one
set -euo pipefail
cd "$(dirname "$0")/.."
platform=()
arch=$(uname -m); case "$arch" in x86_64) arch=amd64 ;; aarch64) arch=arm64 ;; esac
tag="platform-test"
if [ "${1:-}" = "--platform" ]; then platform=(--platform "$2"); arch="${2#linux/}"; tag="platform-test-$arch"; shift 2; fi
# Fetch + build are serialised with flock (when available) so parallel
# invocations cannot race the PocketBase download or the shared image tag;
# the lock is released before the test container starts, so runs still
# proceed concurrently. Direct sequential invocations are unaffected.
if [ "${E2E_SKIP_BUILD:-0}" != 1 ] || [ -z "$(docker images -q "$tag")" ]; then
  mkdir -p build
  exec 9>"$PWD/build/.e2e-build.lock"
  if command -v flock >/dev/null 2>&1; then flock 9; fi
  scripts/fetch-pocketbase.sh "$arch"
  docker build -q "${platform[@]}" --target test -t "$tag" . >/dev/null
  exec 9>&-
fi
[ "${E2E_BUILD_ONLY:-0}" = 1 ] && exit 0
extra=()
if [ -n "${E2E_CADDY_BIN:-}" ]; then extra+=(-v "$E2E_CADDY_BIN:/usr/local/bin/e2e-caddy:ro" -e E2E_CADDY_BIN=/usr/local/bin/e2e-caddy); fi
if [ -n "${E2E_EXTRA:-}" ]; then read -r -a more <<<"$E2E_EXTRA"; extra+=("${more[@]}"); fi
docker run --rm "${platform[@]}" --init --read-only --network none --cap-drop ALL \
  --security-opt no-new-privileges:true --memory 2g --pids-limit 512 \
  --tmpfs /data:uid=10001,gid=10001,mode=0700,size=1g \
  -v "$PWD/tests/e2e/resolv.conf:/etc/resolv.conf:ro" \
  "${extra[@]}" \
  -e E2E_REPORT=/data/report.json "$tag" "$@"
