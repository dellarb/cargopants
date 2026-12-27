#!/usr/bin/env bash
# Build the test image and run the container e2e groups under ordinary Docker restrictions:
# read-only rootfs, no-new-privileges, default seccomp, no network, and exactly the production
# Compose capability set (D49: the root entry bootstraps, then the gateway keeps only its
# supervisor capabilities and every worker runs as its app's own uid). The resolver config
# points at a loopback mock the phase4 group serves (D35 DNS tests).
# Usage: scripts/e2e.sh [--platform linux/arm64] [group ...]    (groups: launcher gateway platform releases phase3 phase4 phase5 dashboard notifications phase10 clientaddress stockcompat hostnames backups runtimes mail;
#                       plus the fan-out shards that scripts/test.sh runs in separate containers:
#                       the phase4 shards phase4-egress phase4-scheduled-default phase4-scheduled-monitor
#                       phase4-scheduled-gated phase4-scheduled-close phase4-scheduled-native-log
#                       phase4-scheduled-reconcile phase4-scheduled-timezone
#                       phase4-memory, and
#                       gateway-pb2 gateway-rest notifications-delivery notifications-rest
#                       phase3-eviction phase3-rest releases-interrupted releases-rest
#                       backups-scheduled backups-restore backups-rest
#                       backups-restic-recovery backups-restic-identity)
#   The scheduled shards (phase4-scheduled-*, backups-scheduled, backups-restore)
#   are the minute-boundary tier: scripts/test.sh runs them only via
#   --suite slow (or by shard name), never in the default full run.
# Environment hooks used by scripts/test.sh's parallel e2e lane:
#   E2E_SKIP_BUILD=1   skip fetch+build when the image already exists (the
#                      runner builds once, then fans groups out to containers)
#   E2E_BUILD_ONLY=1   fetch+build only, then exit (the runner's warm step)
#   E2E_CADDY_BIN      host path to a stock Caddy binary, mounted read-only into the
#                      test container for the clientaddress and hostnames groups' HTTPS case (skipped
#                      with a message when unset; nothing else needs the network)
#   E2E_EXTRA=<flags>  extra `docker run` flags, e.g. --add-host if a case needs one
#   E2E_NO_LANDLOCK=1  run on a container where Landlock is genuinely unavailable: the
#                      container's seccomp profile makes every Landlock syscall fail with
#                      ENOSYS at the kernel boundary, exactly what a kernel built without
#                      Landlock returns (scripts/seccomp-no-landlock.json; D49 evidence)
#   E2E_ISOLATION=<m>  ISOLATION for every gateway the tests start (auto|standard|strict)
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/test_resources.sh
test_limits "${TEST_E2E_MB:-$((test_ram/2/${TEST_E2E_JOBS:-1}))}"
platform=()
arch=$(uname -m); case "$arch" in x86_64) arch=amd64 ;; aarch64) arch=arm64 ;; esac
tag="platform-test"
if [ "${1:-}" = "--platform" ]; then platform=(--platform "$2"); arch="${2#linux/}"; tag="platform-test-$arch"; shift 2; fi
# Builds are serialised with flock (when available) so parallel invocations
# cannot race the shared image tag; the lock is released before the test
# container starts, so runs still proceed concurrently. Direct sequential
# invocations are unaffected. The image build itself reuses any PocketBase
# runtime already fetched into build/<arch>/runtimes (D84) and downloads only
# a missing or mismatched one.
if [ -n "${E2E_IMAGE_ID:-}" ]; then
  tag=$E2E_IMAGE_ID
else
  mkdir -p build
  exec 9>"$PWD/build/.e2e-build.lock"
  if command -v flock >/dev/null 2>&1; then flock 9; fi
  if [ "${E2E_SKIP_BUILD:-0}" != 1 ] || [ -z "$(docker images -q "$tag")" ]; then
    docker build -q "${platform[@]}" --target test -t "$tag" . >/dev/null
  fi
  # A later build can discard an untagged image even while a container
  # still uses it. Keep a private tag until the last queued shard exits.
  if [ -n "${E2E_IMAGE_FILE:-}" ] || [ "${E2E_BUILD_ONLY:-0}" != 1 ]; then
    private="platform-test-run:$(cat /proc/sys/kernel/random/uuid)"
    docker tag "$tag" "$private"
    tag=$private
    if [ "${E2E_BUILD_ONLY:-0}" = 1 ]; then
      printf '%s\n' "$tag" > "$E2E_IMAGE_FILE"
    else
      trap 'docker image rm --no-prune "$private" >/dev/null' EXIT
    fi
  fi
  exec 9>&-
fi
[ "${E2E_BUILD_ONLY:-0}" = 1 ] && exit 0
extra=()
test_mount() {
  if [ "${TEST_TMPFS:-1}" = 1 ]; then
    extra+=(--tmpfs "$1:exec,nosuid,nodev,uid=0,gid=0,mode=0711,size=${TEST_SCRATCH_MB:-${limits[1]%m}}m")
  else
    # Avoid copying the image's private 0700 /data into the parent of worker trees.
    extra+=(--mount "type=volume,dst=$1,volume-nocopy")
  fi
}
test_mount /data
# /data is executable (D137: cached runtimes run from it). /native-test holds custom release fixtures.
if [[ $# == 0 || " $* " == *" runtimes "* || " $* " == *" runtimes-rest "* ]]; then
  test_mount /native-test
fi
if [ -n "${E2E_CADDY_BIN:-}" ]; then extra+=(-v "$E2E_CADDY_BIN:/usr/local/bin/e2e-caddy:ro" -e E2E_CADDY_BIN=/usr/local/bin/e2e-caddy); fi
if [ -n "${E2E_EXTRA:-}" ]; then read -r -a more <<<"$E2E_EXTRA"; extra+=("${more[@]}"); fi
if [ "${E2E_NO_LANDLOCK:-0}" = 1 ]; then extra+=(--security-opt "seccomp=$PWD/scripts/seccomp-no-landlock.json" -e E2E_NO_LANDLOCK=1); fi
if [ -n "${E2E_ISOLATION:-}" ]; then extra+=(-e "E2E_ISOLATION=$E2E_ISOLATION"); fi
docker run --pull=never --rm "${limits[@]}" "${platform[@]}" --init --read-only --network none --user 0:0 --cap-drop ALL \
  --cap-add CHOWN --cap-add DAC_OVERRIDE --cap-add FOWNER --cap-add KILL --cap-add SETGID \
  --cap-add SETPCAP --cap-add SETUID \
  --security-opt no-new-privileges:true --pids-limit 2048 \
  -v "$PWD/tests/e2e/resolv.conf:/etc/resolv.conf:ro" \
  "${extra[@]}" \
  -e "TEST_READY_JOBS=${TEST_READY_JOBS:-$test_cpus}" -e E2E_REPORT=/data/report.json "$tag" "$@"
