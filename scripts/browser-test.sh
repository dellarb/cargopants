#!/usr/bin/env bash
# Run the real-browser dashboard spec against a real gateway container.
#
# Builds the test image once (scripts/e2e.sh build-only path), starts the
# gateway on loopback with synthetic-only credentials under ordinary Docker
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

if ! command -v node >/dev/null 2>&1; then
  echo "browser-test.sh: node is required (not installed)" >&2
  exit 2
fi
if ! command -v docker >/dev/null 2>&1; then
  echo "browser-test.sh: docker is required (not installed)" >&2
  exit 2
fi

IMAGE="platform-test"
EVIDENCE_DIR="${EVIDENCE_DIR:-$PWD/.scratch/browser-evidence}"
LANES="${BROWSER_LANES:-http https clientip}"
mkdir -p "$EVIDENCE_DIR"
RUN_ID="$$"
NET="platform-browser-net-$RUN_ID"
VOLUME="platform-browser-data-$RUN_ID"
GATEWAY="platform-browser-gateway-$RUN_ID"
PROXY="platform-browser-proxy-$RUN_ID"

cleanup() {
  docker rm -f "$GATEWAY" "$PROXY" >/dev/null 2>&1 || true
  docker volume rm -f "$VOLUME" >/dev/null 2>&1 || true
  docker network rm "$NET" >/dev/null 2>&1 || true
}
trap cleanup EXIT

echo "building test image (cached unless inputs changed)…"
E2E_BUILD_ONLY=1 scripts/e2e.sh

# Naming constants come from the binary itself, never from literals here.
names=$(docker run --rm --entrypoint /usr/local/bin/gateway "$IMAGE" names)
name_of() { printf '%s\n' "$names" | sed -n "s/^$1=//p"; }
prefix=$(name_of ENV_PREFIX)
if [ -z "$prefix" ]; then
  echo "browser-test.sh: could not read ENV_PREFIX from the gateway" >&2
  exit 2
fi

BOOTSTRAP="browser-test-synthetic-host-key-0123456789"
# The management-key lane's value: an operator-supplied credential, synthetic and
# used by lane https only (D45).
SUPPLIED="browser-test-synthetic-management-key-0123456789"
MGMT_HOST="manage.example.test"

start_gateway() { # extra docker args (env, ports) are passed through
  cleanup
  docker network create "$NET" >/dev/null
  run_gateway "$@"
}

run_gateway() {
  docker volume create "$VOLUME" >/dev/null
  docker run -d --name "$GATEWAY" --network "$NET" --network-alias gw \
    --read-only --cap-drop ALL --cap-add CHOWN --cap-add DAC_OVERRIDE --cap-add FOWNER \
    --cap-add KILL --cap-add SETGID --cap-add SETPCAP --cap-add SETUID \
    --security-opt no-new-privileges:true \
    -v "$VOLUME:/data" \
    -e "${prefix}_MANAGEMENT_HOST=${MGMT_HOST}" \
    -e "${prefix}_BOOTSTRAP_KEY=${BOOTSTRAP}" \
    "$@" \
    --entrypoint /usr/local/bin/gateway "$IMAGE" >/dev/null
}

wait_ready() { # curl args after the URL
  local url="$1"; shift
  for _ in $(seq 1 90); do
    if curl -fsS -o /dev/null "$@" "$url" 2>/dev/null; then return 0; fi
    sleep 1
  done
  echo "browser-test.sh: $url did not become ready" >&2
  docker logs "$GATEWAY" 2>&1 | tail -40 >&2 || true
  docker logs "$PROXY" 2>&1 | tail -40 >&2 || true
  return 1
}

run_spec() { # url, secure-expected, cookie name, evidence subdir
  mkdir -p "$EVIDENCE_DIR/$4"
  DASHBOARD_URL="$1" \
  HOST_KEY="$BOOTSTRAP" \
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
      # Local plain-HTTP testing mode (the documented insecure-cookie switch).
      PORT="${BROWSER_TEST_PORT:-18080}"
      echo "== lane http: plain HTTP loopback, session cookie not Secure"
      start_gateway -p "127.0.0.1:${PORT}:8080" -e "${prefix}_COOKIE_SECURE=false"
      wait_ready "http://127.0.0.1:${PORT}/api/v1/info" -H "Host: ${MGMT_HOST}"
      # Loopback-only disposable Restic server, owned by the HTTP lane container.
      docker exec -d "$GATEWAY" restic-rest-server --listen 127.0.0.1:18001 --path /data/test-repository --no-auth
      BROWSER_RESTIC=1 run_spec "http://${MGMT_HOST}:${PORT}" false "$(name_of SESSION_COOKIE_INSECURE)" http
      ;;
    https)
      # An ordinary HTTPS reverse proxy in front of a gateway left at its defaults:
      # no cookie, trusted-proxy or forwarding setting anywhere. The proxy is Caddy's
      # stock one-line reverse-proxy command (it forwards Host and adds X-Forwarded-*
      # by itself); --internal-certs only gives the throwaway test hostname a locally
      # trusted certificate, as a public CA could not issue one for it.
      SPORT="${BROWSER_TEST_HTTPS_PORT:-18443}"
      echo "== lane https: stock HTTPS reverse proxy, gateway at defaults"
      # One environment-supplied host key (the management key, D45) runs in this lane
      # alone, so the keys page's read-only "Docker supplied" pill is exercised for
      # real against a gateway that applied the variable on start.
      start_gateway -e "${prefix}_MANAGEMENT_KEY=${SUPPLIED}"
      docker run -d --name "$PROXY" --network "$NET" -p "127.0.0.1:${SPORT}:443" \
        caddy:2-alpine caddy reverse-proxy --from "$MGMT_HOST" --to http://gw:8080 --internal-certs >/dev/null
      wait_ready "https://${MGMT_HOST}:${SPORT}/api/v1/info" -k --resolve "${MGMT_HOST}:${SPORT}:127.0.0.1"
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
      CPORT="${BROWSER_TEST_CLIENTIP_PORT:-18081}"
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
        -e "${prefix}_COOKIE_SECURE=false" \
        -e "${prefix}_TRUSTED_PROXIES=${CP}.11/32"
      docker run -d --name "$PROXY" --network "$NET" --ip "${CP}.11" --network-alias proxy \
        -p "127.0.0.1:${CPORT}:80" \
        caddy:2-alpine caddy reverse-proxy --from :80 --to http://gw:8080 >/dev/null
      wait_ready "http://127.0.0.1:${CPORT}/api/v1/info" -H "Host: ${MGMT_HOST}"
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
