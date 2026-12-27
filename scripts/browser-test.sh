#!/usr/bin/env bash
# Run the real-browser dashboard spec against a real gateway container.
#
# Builds the test image once (scripts/e2e.sh build-only path), starts the
# gateway on a private Docker bridge with synthetic-only credentials under ordinary Docker
# restrictions (read-only rootfs, data volume, the production capability set,
# no-new-privileges),
# then drives it with headless Chromium via playwright-core. Screenshots and
# the exported ZIP land in .scratch/browser-evidence/.
#
# Three lanes (BROWSER_LANES, default "http https clientip"): plain-HTTP local mode, an
# ordinary HTTPS reverse proxy (Caddy's stock reverse-proxy command) in front of
# a gateway at its defaults. Session expiry is exercised by moving the stored
# timestamps on the lane's test volume (tests/browser/age-sessions.sh).
#
# Exit 2 (not a pass) when node, Docker, Chromium or playwright-core is
# unavailable. This lane is local evidence, not part of scripts/test.sh.
set -euo pipefail
cd "$(dirname "$0")/.."

if [ "${1:-}" != --run-lanes ]; then exec scripts/test.sh --suite browser "$@"; fi
if ! command -v node >/dev/null 2>&1; then
  echo "browser-test.sh: node is required (not installed)" >&2
  exit 2
fi
if ! command -v docker >/dev/null 2>&1; then
  echo "browser-test.sh: docker is required (not installed)" >&2
  exit 2
fi

source scripts/test_resources.sh
test_limits "${TEST_BROWSER_MB:-$((test_ram/4))}"
LANES="${BROWSER_LANES:-http https clientip}"
mkdir -p .scratch/browser-evidence
EVIDENCE_DIR="${EVIDENCE_DIR:-$(mktemp -d "$PWD/.scratch/browser-evidence/run-XXXXXXXX")}"
mkdir -p "$EVIDENCE_DIR"
node --version
echo "Browser evidence in $EVIDENCE_DIR"
RUN_ID=$(cat /proc/sys/kernel/random/uuid)
NET="platform-browser-net-$RUN_ID"
VOLUME="platform-browser-data-$RUN_ID"
GATEWAY="platform-browser-gateway-$RUN_ID"
PROXY="platform-browser-proxy-$RUN_ID"

cleanup() {
  docker rm -f "$GATEWAY" "$PROXY" >/dev/null 2>&1 || true
  docker volume rm -f "$VOLUME" >/dev/null 2>&1 || true
  docker network rm "$NET" >/dev/null 2>&1 || true
}
image_file=$(mktemp "$EVIDENCE_DIR/image.XXXXXXXX")
trap 'cleanup; release_test_image "$image_file"' EXIT

echo "building test image (cached unless inputs changed)…"
E2E_BUILD_ONLY=1 E2E_IMAGE_FILE="$image_file" scripts/e2e.sh
IMAGE=$(<"$image_file")

# Naming constants come from the binary itself, never from literals here.
names=$(docker run --rm --entrypoint /usr/local/bin/gateway "$IMAGE" names)
name_of() { printf '%s\n' "$names" | sed -n "s/^$1=//p"; }
KEY="browser-test-synthetic-host-key-0123456789"
MGMT_HOST="manage.example.test"

start_gateway() { # extra docker args (env, ports) are passed through
  cleanup
  docker network create "$NET" >/dev/null
  run_gateway "$@"
}

run_gateway() {
  docker volume create "$VOLUME" >/dev/null
  docker run "${limits[@]}" -d --name "$GATEWAY" --network "$NET" --network-alias gw \
    --read-only --cap-drop ALL --cap-add CHOWN --cap-add DAC_OVERRIDE --cap-add FOWNER \
    --cap-add KILL --cap-add SETGID --cap-add SETPCAP --cap-add SETUID \
    --security-opt no-new-privileges:true \
    -v "$VOLUME:/data" \
    -e "MANAGEMENT_HOST=${MGMT_HOST}" \
    -e "MANAGEMENT_KEY=${KEY}" \
    "$@" \
    --entrypoint /usr/local/bin/gateway "$IMAGE" >/dev/null
}

wait_ready() { # curl args after the URL
  local url="$1"; shift
  local deadline=$((SECONDS+90))
  while (( SECONDS < deadline )); do
    if curl --noproxy "*" --max-time 2 -fsS -o /dev/null "$@" "$url" 2>/dev/null; then return 0; fi
    sleep 0.1
  done
  echo "browser-test.sh: $url did not become ready" >&2
  docker logs "$GATEWAY" 2>&1 | tail -40 >&2 || true
  docker logs "$PROXY" 2>&1 | tail -40 >&2 || true
  return 1
}

# The browser runs on the native Linux Docker host. Each lane has its
# own network namespace so service ports can be reused without publishing.
bridge_address() {
  docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$1"
}

run_spec() { # url, secure-expected, cookie name, evidence subdir
  mkdir -p "$EVIDENCE_DIR/$4"
  BROWSER_ADDRESS="$address" \
  DASHBOARD_URL="$1" \
  HOST_KEY="$KEY" \
  COOKIE_SECURE_EXPECTED="$2" \
  COOKIE_NAME_EXPECTED="$3" \
  CSRF_HEADER_NAME="$(name_of CSRF_HEADER)" \
  AGE_SESSIONS_CMD="$PWD/tests/browser/age-sessions.sh" \
  AGE_VOLUME="$VOLUME" AGE_IMAGE="$IMAGE" \
  EVIDENCE_DIR="$EVIDENCE_DIR/$4" \
  SUPPLIED_KEY_NAME="${SUPPLIED_KEY_NAME:-}" \
    node tests/browser/dashboard.spec.cjs
}

for lane in $LANES; do
  case "$lane" in
    http)
      # Plain HTTP at the gateway's defaults (D128): no cookie switch is set.
      PORT=8080
      echo "== lane http: plain HTTP, gateway at defaults, session cookie not Secure"
      start_gateway
      address=$(bridge_address "$GATEWAY")
      wait_ready "http://${address}:${PORT}/api/v1/info" -H "Host: ${MGMT_HOST}"
      # Loopback-only disposable Restic server, owned by the HTTP lane container.
      docker exec -d "$GATEWAY" restic-rest-server --listen 127.0.0.1:18001 --path /data/test-repository --no-auth
      BROWSER_RESTIC=1 run_spec "http://${MGMT_HOST}:${PORT}" false "$(name_of SESSION_COOKIE_INSECURE)" http
      ;;
    https)
      # An ordinary HTTPS reverse proxy in front of a hardened gateway (D128: the one
      # setting is COOKIE_SECURE=true; no trusted-proxy or forwarding setting anywhere).
      # The proxy is Caddy's stock one-line reverse-proxy command (it forwards Host and
      # adds X-Forwarded-* by itself); --internal-certs only gives the throwaway test
      # hostname a locally trusted certificate, as a public CA could not issue one for it.
      SPORT=443
      echo "== lane https: stock HTTPS reverse proxy, hardened gateway (COOKIE_SECURE=true)"
      start_gateway -e "COOKIE_SECURE=true"
      docker run "${limits[@]}" -d --name "$PROXY" --network "$NET" \
        caddy:2-alpine caddy reverse-proxy --from "$MGMT_HOST" --to http://gw:8080 --internal-certs >/dev/null
      address=$(bridge_address "$PROXY")
      wait_ready "https://${MGMT_HOST}:${SPORT}/api/v1/info" -k --resolve "${MGMT_HOST}:${SPORT}:${address}"
      SUPPLIED_KEY_NAME="management" run_spec "https://${MGMT_HOST}:${SPORT}" true "$(name_of SESSION_COOKIE_SECURE)" https
      ;;
    clientip)
      # Dashboard client-IP coverage: a stock Caddy reverse proxy (it adds X-Forwarded-For)
      # that the gateway trusts, on a private network with fixed synthetic addresses. The
      # spec sets the per-app admin-UI allow-list through the dashboard form and two
      # throwaway containers (.21, .22) make ordinary GETs through the proxy. By default
      # Docker allocates a free subnet for this lane's network and the fixed synthetic
      # addresses come from its first /24, so the lane cannot collide with an unrelated
      # network already on the host (the former fixed 172.29.61.0/24 overlapped any
      # pre-existing 172.29.0.0/16). Set BROWSER_CLIENTIP_PREFIX (three octets) to pin a
      # specific /24 instead.
      CPORT=80
      echo "== lane clientip: trusted stock proxy, two synthetic client addresses"
      cleanup
      if [ -n "${BROWSER_CLIENTIP_PREFIX:-}" ]; then
        CP="$BROWSER_CLIENTIP_PREFIX"
        docker network create --subnet "${CP}.0/24" "$NET" >/dev/null
      else
        docker network create "$NET" >/dev/null
        subnet=$(docker network inspect -f '{{range .IPAM.Config}}{{.Subnet}} {{end}}' "$NET" \
          | grep -oE '[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+/[0-9]+' | head -1 || true)
        # The fixed synthetic addresses (.10/.11/.21/.22) need at least a /24.
        if [ -z "$subnet" ] || [ "${subnet##*/}" -gt 24 ]; then
          echo "browser-test.sh: Docker allocated ${subnet:-no} IPv4 subnet for $NET; set BROWSER_CLIENTIP_PREFIX to pin a /24" >&2
          exit 2
        fi
        CP="${subnet%%/*}"
        CP="${CP%.*}"
      fi
      run_gateway --ip "${CP}.10" \
        -e "TRUSTED_PROXIES=${CP}.11/32"
      docker run "${limits[@]}" -d --name "$PROXY" --network "$NET" --ip "${CP}.11" --network-alias proxy \
        caddy:2-alpine caddy reverse-proxy --from :80 --to http://gw:8080 >/dev/null
      address="${CP}.11"
      wait_ready "http://${address}:${CPORT}/api/v1/info" -H "Host: ${MGMT_HOST}"
      CLIENT_IP_PROBE="$PWD/tests/browser/client-ip-probe.sh" \
      CLIENT_IP_SOURCES="${CP}.21,${CP}.22" \
      PROBE_NETWORK="$NET" PROBE_TARGET="${CP}.11" \
        run_spec "http://${MGMT_HOST}:${CPORT}" false "$(name_of SESSION_COOKIE_INSECURE)" clientip
      ;;
    *)
      echo "browser-test.sh: unknown lane $lane (use http, https and/or clientip)" >&2
      exit 2
      ;;
  esac
done
echo "BROWSER LANES PASSED: $LANES"
