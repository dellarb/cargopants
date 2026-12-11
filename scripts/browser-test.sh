#!/usr/bin/env bash
# Run the real-browser dashboard spec against a real gateway container.
#
# Builds the test image once (scripts/e2e.sh build-only path), starts the
# gateway on loopback with synthetic-only credentials under ordinary Docker
# restrictions (read-only rootfs, tmpfs data, cap-drop ALL, no-new-privileges),
# then drives it with headless Chromium via playwright-core. Screenshots and
# the exported ZIP land in build/browser-evidence/.
#
# Exit 2 (not a pass) when node, Docker, Chromium or playwright-core is
# unavailable. This lane is local evidence, not part of scripts/test.sh;
# session-mode browser cases stay skipped until the second slice lands them.
set -euo pipefail
cd "$(dirname "$0")/.."

if ! command -v node >/dev/null 2>&1; then
  echo "browser-test.sh: node is required (not installed)" >&2
  exit 2
fi
if ! command -v docker >/dev/null 2>&1; then
  echo "browser-test.sh: docker is required (not installed)" >&2
  exit 2
fi

PORT="${BROWSER_TEST_PORT:-18080}"
CONTAINER="platform-dashboard-browser-test"
IMAGE="platform-test"
EVIDENCE_DIR="${EVIDENCE_DIR:-$PWD/build/browser-evidence}"
mkdir -p "$EVIDENCE_DIR"

cleanup() {
  docker rm -f "$CONTAINER" >/dev/null 2>&1 || true
}
trap cleanup EXIT
cleanup

echo "building test image (cached unless inputs changed)…"
E2E_BUILD_ONLY=1 scripts/e2e.sh

# Naming constants come from the binary itself, never from literals here.
prefix=$(docker run --rm --entrypoint /usr/local/bin/gateway "$IMAGE" names | sed -n 's/^ENV_PREFIX=//p')
if [ -z "$prefix" ]; then
  echo "browser-test.sh: could not read ENV_PREFIX from the gateway" >&2
  exit 2
fi

BOOTSTRAP="browser-test-synthetic-host-key-0123456789"
docker run -d --name "$CONTAINER" \
  --read-only --cap-drop ALL --security-opt no-new-privileges:true \
  --tmpfs /data:uid=10001,gid=10001,mode=0700,size=1g \
  -p "127.0.0.1:${PORT}:8080" \
  -e "${prefix}_MANAGEMENT_HOST=manage.example.test" \
  -e "${prefix}_BOOTSTRAP_KEY=${BOOTSTRAP}" \
  -e "${prefix}_COOKIE_SECURE=false" \
  --entrypoint /usr/local/bin/gateway "$IMAGE" >/dev/null

# Wait until discovery answers on the management hostname (plain HTTP loopback).
ready=0
for _ in $(seq 1 60); do
  if curl -fsS -o /dev/null -H 'Host: manage.example.test' "http://127.0.0.1:${PORT}/api/v1/info" 2>/dev/null; then
    ready=1
    break
  fi
  sleep 1
done
if [ "$ready" != 1 ]; then
  echo "browser-test.sh: gateway did not become ready" >&2
  docker logs "$CONTAINER" 2>&1 | tail -40 >&2 || true
  exit 1
fi

DASHBOARD_URL="http://manage.example.test:${PORT}" \
HOST_KEY="$BOOTSTRAP" \
EVIDENCE_DIR="$EVIDENCE_DIR" \
  node tests/browser/dashboard.spec.cjs
