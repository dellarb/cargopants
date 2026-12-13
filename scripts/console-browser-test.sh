#!/usr/bin/env bash
# The focused real-browser check of the host-only PocketBase console (D71): the check to
# re-run on EVERY PocketBase upgrade, because the console depends on undocumented behaviour
# of the stock dashboard (its auth-store key, its startup auth-refresh and its trust in a
# stored token's expiry). Builds the test image, starts a disposable gateway with a console
# hostname on loopback with synthetic credentials under ordinary Docker restrictions, and
# drives the stock dashboard with headless Chromium via tests/browser/console.spec.cjs.
# Screenshots land in build/browser-evidence/console/.
#
# Exit 2 (not a pass) when node, Docker, Chromium or playwright-core is unavailable. Local
# evidence, not part of scripts/test.sh.
set -euo pipefail
cd "$(dirname "$0")/.."

for tool in node docker; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "console-browser-test.sh: $tool is required (not installed)" >&2
    exit 2
  fi
done

IMAGE="platform-test"
EVIDENCE_DIR="${EVIDENCE_DIR:-$PWD/build/browser-evidence}/console"
mkdir -p "$EVIDENCE_DIR"
RUN_ID="$$"
VOLUME="platform-console-data-$RUN_ID"
GATEWAY="platform-console-gateway-$RUN_ID"
PORT="${CONSOLE_TEST_PORT:-18082}"
MGMT_HOST="manage.example.test"
CONSOLE_HOST="console.example.test"
BOOTSTRAP="console-test-synthetic-host-key-0123456789"

cleanup() {
  docker rm -f "$GATEWAY" >/dev/null 2>&1 || true
  docker volume rm -f "$VOLUME" >/dev/null 2>&1 || true
}
trap cleanup EXIT

echo "building test image (cached unless inputs changed)…"
E2E_BUILD_ONLY=1 scripts/e2e.sh

names=$(docker run --rm --entrypoint /usr/local/bin/gateway "$IMAGE" names)
name_of() { printf '%s\n' "$names" | sed -n "s/^$1=//p"; }
prefix=$(name_of ENV_PREFIX)
if [ -z "$prefix" ]; then
  echo "console-browser-test.sh: could not read ENV_PREFIX from the gateway" >&2
  exit 2
fi

cleanup
docker volume create "$VOLUME" >/dev/null
docker run -d --name "$GATEWAY" \
  --read-only --cap-drop ALL --cap-add CHOWN --cap-add DAC_OVERRIDE --cap-add FOWNER \
  --cap-add KILL --cap-add SETGID --cap-add SETPCAP --cap-add SETUID \
  --security-opt no-new-privileges:true \
  -v "$VOLUME:/data" -p "127.0.0.1:${PORT}:8080" \
  -e "${prefix}_MANAGEMENT_HOST=${MGMT_HOST}" \
  -e "${prefix}_CONSOLE_HOST=${CONSOLE_HOST}" \
  -e "${prefix}_BOOTSTRAP_KEY=${BOOTSTRAP}" \
  -e "${prefix}_COOKIE_SECURE=false" \
  --entrypoint /usr/local/bin/gateway "$IMAGE" >/dev/null

for _ in $(seq 1 90); do
  if curl -fsS -o /dev/null -H "Host: ${MGMT_HOST}" "http://127.0.0.1:${PORT}/api/v1/info" 2>/dev/null; then ready=1; break; fi
  sleep 1
done
if [ "${ready:-0}" != 1 ]; then
  echo "console-browser-test.sh: the gateway did not become ready" >&2
  docker logs "$GATEWAY" 2>&1 | tail -40 >&2 || true
  exit 1
fi

DASHBOARD_URL="http://${MGMT_HOST}:${PORT}" \
CONSOLE_HOST="$CONSOLE_HOST" \
HOST_KEY="$BOOTSTRAP" \
CONSOLE_COOKIE_NAME="$(name_of CONSOLE_COOKIE_INSECURE)" \
AGE_SESSIONS_CMD="$PWD/tests/browser/age-sessions.sh" \
DB_CMD="$PWD/tests/browser/console-db.sh" \
AGE_VOLUME="$VOLUME" AGE_IMAGE="$IMAGE" \
EVIDENCE_DIR="$EVIDENCE_DIR" \
  node tests/browser/console.spec.cjs
