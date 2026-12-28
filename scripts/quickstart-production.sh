#!/usr/bin/env bash
# Minimal production quickstart for the single-container platform.
#
# Checks the Linux architecture, data-directory ownership and env file
# before starting anything, builds the runtime image (or pulls
# PLATFORM_IMAGE), writes the env file, starts the single platform
# service from compose.yaml
# (the gateway's native early bootstrap initializes a missing or
# verified-empty ./data and drops to the runtime user before serving),
# probes that the runtime user can actually write the data directory
# (this is what catches user-namespace UID mapping mistakes), and waits
# until the management hostname answers. It never prints the management
# key.
#
# Inputs (all environment variables; no prompts):
#   BASE_DOMAIN          e.g. example.com: apps at <id>.example.com, dashboard at cargopants.example.com
#   MANAGEMENT_HOST      another dashboard hostname; one of the two is required
#   PLATFORM_DATA_PATH   default ./data
#   PLATFORM_DATA_UID    default 10001 (host UID mapped to the container user)
#   PLATFORM_DATA_GID    default 10001
#   PLATFORM_ENV_FILE    default .env
#   PLATFORM_IMAGE       a published image to pull instead of building
#   PLATFORM_HTTP_PORT   default 8080 (published on loopback only)
#   PLATFORM_MEM_LIMIT / PLATFORM_CPUS
#                        only used by optional container limits added to
#                        compose.yaml (see docs/limits.md); written to the
#                        env file when given
#   PLATFORM_PIDS_LIMIT  passed through to Compose (see docs/settings.md)
#   COMPOSE_PROJECT_NAME passed through to Compose
#
# The PLATFORM_* values given are written to a newly created env file.
#
# See docs/install.md for the full guide. Synthetic/local testing can
# point every path at a disposable directory; nothing here assumes sudo
# when the data directory already exists with the right owner.
set -euo pipefail

cd "$(dirname "$0")/.."
ROOT=$PWD
COMPOSE_FILE="$ROOT/compose.yaml"
# The same file feeds the container and Compose itself (PLATFORM_IMAGE, limits, paths).
compose() {
  local env=()
  if [ -f "$PLATFORM_ENV_FILE" ]; then env=(--env-file "$PLATFORM_ENV_FILE"); fi
  docker compose -f "$COMPOSE_FILE" "${env[@]}" "$@"
}

die() { echo "quickstart: $*" >&2; exit 1; }
note() { echo "quickstart: $*"; }

export PLATFORM_ENV_FILE="${PLATFORM_ENV_FILE:-.env}"
# A value given here wins, then the env file's, then the default: the same order a later
# plain `docker compose up -d` resolves, so both use the same data directory and port.
setting() { # NAME DEFAULT
  local value="${!1:-}"
  if [ -z "$value" ] && [ -f "$PLATFORM_ENV_FILE" ]; then
    value=$(sed -n "s/^$1=//p" "$PLATFORM_ENV_FILE" | tail -1)
  fi
  printf '%s' "${value:-$2}"
}
given=()
for name in PLATFORM_IMAGE PLATFORM_DATA_PATH PLATFORM_HTTP_PORT PLATFORM_MEM_LIMIT PLATFORM_CPUS PLATFORM_PIDS_LIMIT; do
  [ -z "${!name:-}" ] || given+=("$name=${!name}")
done
PLATFORM_DATA_PATH=$(setting PLATFORM_DATA_PATH ./data)
PLATFORM_HTTP_PORT=$(setting PLATFORM_HTTP_PORT 8080)
export PLATFORM_DATA_PATH PLATFORM_HTTP_PORT
DATA_UID="${PLATFORM_DATA_UID:-10001}"
DATA_GID="${PLATFORM_DATA_GID:-10001}"

# --- Kernel prerequisites (fail fast, before Docker is asked to run) -----
[ "$(uname -s)" = "Linux" ] || die "a Linux host is required (got $(uname -s))"
case "$(uname -m)" in
  x86_64|amd64) ;;
  aarch64|arm64) ;;
  *) die "unsupported machine architecture $(uname -m); AMD64 is the supported V1 target" ;;
esac

docker info >/dev/null 2>&1 || die "Docker daemon is not reachable (is the daemon running and are you allowed to use it?)"
docker compose version >/dev/null 2>&1 || die "Docker Compose v2 is not available ('docker compose version' failed)"

# --- Management hostname (the container env var name is fixed, D116) ---
BASE_DOMAIN=$(setting BASE_DOMAIN "")
MANAGEMENT_HOST=$(setting MANAGEMENT_HOST "")
[ -n "$BASE_DOMAIN$MANAGEMENT_HOST" ] || die "set BASE_DOMAIN to your domain, e.g. BASE_DOMAIN=example.com"
addresses=()
[ -z "$BASE_DOMAIN" ] || addresses+=("BASE_DOMAIN=$BASE_DOMAIN")
[ -z "$MANAGEMENT_HOST" ] || addresses+=("MANAGEMENT_HOST=$MANAGEMENT_HOST")
MANAGEMENT_HOST=${MANAGEMENT_HOST:-cargopants.$BASE_DOMAIN}
case "$MANAGEMENT_HOST" in
  *.*) ;;
  *) die "MANAGEMENT_HOST must be a fully-qualified hostname containing a dot (got: $MANAGEMENT_HOST)" ;;
esac
case "$MANAGEMENT_HOST" in
  *[!A-Za-z0-9.-]*|.*|*.|*..*|*-.*|.*-*)
    die "MANAGEMENT_HOST contains characters or labels a hostname cannot have (got: $MANAGEMENT_HOST)" ;;
esac

# --- Data directory: create it here when we can; otherwise the gateway's --
# native early bootstrap initializes a missing or verified-empty directory
# on first start (see docs/internals/isolation.md). It never changes non-empty data.
if [ ! -d "$PLATFORM_DATA_PATH" ]; then
  if install -d -m 0700 -o "$DATA_UID" -g "$DATA_GID" "$PLATFORM_DATA_PATH" 2>/dev/null; then
    note "created data directory $PLATFORM_DATA_PATH (mode 0700, owner $DATA_UID:$DATA_GID)"
  elif command -v sudo >/dev/null 2>&1 && sudo install -d -m 0700 -o "$DATA_UID" -g "$DATA_GID" "$PLATFORM_DATA_PATH"; then
    note "created data directory $PLATFORM_DATA_PATH (mode 0700, owner $DATA_UID:$DATA_GID)"
  else
    note "leaving creation of $PLATFORM_DATA_PATH to the gateway bootstrap on first start (it initializes only a missing or empty directory)"
  fi
fi
actual_owner=$(stat -c '%u:%g' "$PLATFORM_DATA_PATH" 2>/dev/null || echo unknown)
if [ -d "$PLATFORM_DATA_PATH" ] && [ "$actual_owner" != "$DATA_UID:$DATA_GID" ]; then
  echo "quickstart: warning: $PLATFORM_DATA_PATH is owned by $actual_owner, not $DATA_UID:$DATA_GID" >&2
  echo "quickstart: if a user-namespace/rootless mapping applies, set PLATFORM_DATA_UID/PLATFORM_DATA_GID to the host UID/GID mapped to the container user; the writability probe below is authoritative" >&2
fi

# No initializer step: the gateway binary bootstraps a missing/empty
# directory itself on first start (and fails closed, with the reason in
# its logs, for non-empty data with the wrong owner or an unsupported
# user-namespace mapping). The writability probe runs after `up` below,
# once that bootstrap has had its chance.

# --- Env file: create with a fresh management key on first run -----------
if [ ! -f "$PLATFORM_ENV_FILE" ]; then
  command -v openssl >/dev/null 2>&1 || die "openssl is needed to generate the management key (or create $PLATFORM_ENV_FILE yourself with MANAGEMENT_KEY set)"
  (umask 077
   {
     printf '%s\n' "${addresses[@]}" "MANAGEMENT_KEY=$(openssl rand -hex 32)"
     # Kept so that a later `docker compose up -d` starts the same thing.
     [ "${#given[@]}" -eq 0 ] || printf '%s\n' "${given[@]}"
   } > "$PLATFORM_ENV_FILE")
  note "created $PLATFORM_ENV_FILE (mode 0600) with ${addresses[*]} and a fresh management key"
elif grep -q "^BOOTSTRAP_KEY=" "$PLATFORM_ENV_FILE"; then
  note "warning: $PLATFORM_ENV_FILE sets BOOTSTRAP_KEY, which is no longer read; rename it to MANAGEMENT_KEY and keep its value"
fi
env_mode=$(stat -c '%a' "$PLATFORM_ENV_FILE" 2>/dev/null || echo unknown)
if [ "$env_mode" != "600" ]; then
  echo "quickstart: warning: $PLATFORM_ENV_FILE has mode $env_mode; run chmod 600 on it (it holds the management key)" >&2
fi

# --- Image: pull a published one, or build this checkout -----------------
if [ -n "${PLATFORM_IMAGE:-}" ] || grep -q "^PLATFORM_IMAGE=." "$PLATFORM_ENV_FILE"; then
  compose pull -q || die "the image could not be pulled (see output above)"
else
  compose build >/dev/null || die "image build failed (see output above)"
fi

# --- Start and wait for the management hostname to answer ----------------
compose up -d >/dev/null || die "docker compose up failed (see output above)"
ready=0
exited=0
for i in $(seq 1 90); do
  if command -v curl >/dev/null 2>&1; then
    code=$(curl -s -o /dev/null -w '%{http_code}' -H "Host: $MANAGEMENT_HOST" \
      "http://127.0.0.1:$PLATFORM_HTTP_PORT/api/v1/info" 2>/dev/null || true)
    [ "$code" = "200" ] && { ready=1; break; }
  else
    compose exec -T platform /usr/local/bin/gateway healthcheck >/dev/null 2>&1 && { ready=1; break; }
  fi
  # A bootstrap refusal (misowned populated data, unsupported mapping)
  # exits the container at once; surface its logs now instead of timing out.
  if [ "$i" -gt 5 ] && [ -z "$(compose ps --status running -q platform 2>/dev/null)" ]; then
    exited=1; break
  fi
  sleep 1
done
if [ "$ready" != 1 ]; then
  compose logs --tail 50 >&2 || true
  if [ "$exited" = 1 ]; then
    actual_owner=$(stat -c '%u:%g' "$PLATFORM_DATA_PATH" 2>/dev/null || echo unknown)
    die "the platform exited during first start (see logs above; host owner of $PLATFORM_DATA_PATH: $actual_owner). If it refused the data directory, fix ownership on the host to the UID/GID that maps to 10001:10001 inside the container, or restore into a fresh empty directory (see docs/troubleshooting.md)"
  fi
  die "gateway did not answer on http://127.0.0.1:$PLATFORM_HTTP_PORT with Host: $MANAGEMENT_HOST within 90s (see logs above)"
fi

# Probe writability as the runtime user (authoritative on every host,
# including user-namespace-remapped ones).
actual_owner=$(stat -c '%u:%g' "$PLATFORM_DATA_PATH" 2>/dev/null || echo unknown)
if ! compose run --rm --no-deps --user 10001:10001 --entrypoint /bin/sh platform -c 'test -w /data' >/dev/null 2>&1; then
  die "the runtime user cannot write $PLATFORM_DATA_PATH (host owner: $actual_owner, expected $DATA_UID:$DATA_GID). On user-namespace-remapped or rootless Docker the host owner must be the UID/GID that maps to 10001:10001 inside the container; set PLATFORM_DATA_UID/PLATFORM_DATA_GID accordingly and fix ownership (see docs/troubleshooting.md)"
fi

note "gateway is answering on the management hostname via the loopback port"
note "sign in with the MANAGEMENT_KEY value in $PLATFORM_ENV_FILE; keep that file private and backed up"
note "next: put an HTTPS reverse proxy in front of 127.0.0.1:$PLATFORM_HTTP_PORT (examples/Caddyfile, docs/proxy.md); do not expose the plain-HTTP port"
