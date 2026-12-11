#!/usr/bin/env bash
# Test fixture for scripts/browser-test.sh (lane clientip): one ordinary HTTP GET
# to the disposable proxy from a disposable container with a fixed synthetic
# address on the lane's private network. Prints only the HTTP status code.
# usage: client-ip-probe.sh <source-address> <hostname> <path>
set -uo pipefail
src="${1:?source address}"; host="${2:?hostname}"; path="${3:?path}"
out=$(docker run --rm --network "${PROBE_NETWORK:?}" --ip "$src" caddy:2-alpine \
  wget -q -S -O /dev/null --header "Host: $host" "http://${PROBE_TARGET:?}${path}" 2>&1 || true)
printf '%s\n' "$out" | sed -n 's/^ *HTTP\/[0-9.]* \([0-9][0-9][0-9]\).*/\1/p' | head -1
