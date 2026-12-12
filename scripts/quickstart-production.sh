#!/usr/bin/env bash
# Minimal production quickstart for the single-container platform.
#
# Checks the kernel prerequisites, data-directory ownership and env file
# before starting anything, builds the runtime image, writes the env
# file, starts the single platform service from compose.production.yaml
# (the gateway's native early bootstrap initializes a missing or
# verified-empty ./data and drops to the runtime user before serving),
# probes that the runtime user can actually write the data directory
# (this is what catches user-namespace UID mapping mistakes), and waits
# until the management hostname answers. It never prints the bootstrap
# key.
#
# Inputs (all environment variables; no prompts):
#   MANAGEMENT_HOST      required, e.g. manage.example.com
#   PLATFORM_DATA_PATH   default ./data
#   PLATFORM_DATA_UID    default 10001 (host UID mapped to the container user)
#   PLATFORM_DATA_GID    default 10001
#   PLATFORM_ENV_FILE    default .env
#   PLATFORM_HTTP_PORT   default 8080 (published on loopback only)
#   PLATFORM_MEM_LIMIT / PLATFORM_CPUS / PLATFORM_PIDS_LIMIT
#                        passed through to Compose (see docs/production.md)
#   COMPOSE_PROJECT_NAME passed through to Compose
#
# See docs/production.md for the full guide. Synthetic/local testing can
# point every path at a disposable directory; nothing here assumes sudo
# when the data directory already exists with the right owner.
set -euo pipefail

cd "$(dirname "$0")/.."
ROOT=$PWD
COMPOSE_FILE="$ROOT/compose.production.yaml"
compose() { docker compose -f "$COMPOSE_FILE" "$@"; }

die() { echo "quickstart: $*" >&2; exit 1; }
note() { echo "quickstart: $*"; }

export PLATFORM_DATA_PATH="${PLATFORM_DATA_PATH:-./data}"
export PLATFORM_ENV_FILE="${PLATFORM_ENV_FILE:-.env}"
export PLATFORM_HTTP_PORT="${PLATFORM_HTTP_PORT:-8080}"
DATA_UID="${PLATFORM_DATA_UID:-10001}"
DATA_GID="${PLATFORM_DATA_GID:-10001}"

# --- Kernel prerequisites (fail fast, before Docker is asked to run) -----
[ "$(uname -s)" = "Linux" ] || die "a Linux host is required (got $(uname -s))"
kernel=$(uname -r)
major=${kernel%%.*}
rest=${kernel#*.}
minor=${rest%%.*}
case "$major$minor" in
  *[!0-9]*|'') die "cannot parse kernel version from uname -r output: $kernel" ;;
esac
if [ "$major" -lt 6 ] || { [ "$major" -eq 6 ] && [ "$minor" -lt 12 ]; }; then
  die "kernel $kernel is too old: the sandbox launcher requires Landlock ABI 6 or newer (Linux 6.12+). See docs/production.md (kernel preflight)."
fi
[ -r /sys/kernel/security/lsm ] \
  || die "cannot verify the active LSM list (/sys/kernel/security/lsm unreadable); Landlock must be enabled in the active LSM list"
lsm=$(cat /sys/kernel/security/lsm)
case ",$lsm," in
  *,landlock,*) ;;
  *) die "Landlock is not in the active LSM list (active LSMs: $lsm); boot with Landlock enabled, e.g. lsm=landlock,... on the kernel command line" ;;
esac

case "$(uname -m)" in
  x86_64|amd64) pb_arch=amd64 ;;
  aarch64|arm64) pb_arch=arm64 ;;
  *) die "unsupported machine architecture $(uname -m); AMD64 is the supported V1 target" ;;
esac

docker info >/dev/null 2>&1 || die "Docker daemon is not reachable (is the daemon running and are you allowed to use it?)"
docker compose version >/dev/null 2>&1 || die "Docker Compose v2 is not available ('docker compose version' failed)"
[ -f "$ROOT/build/$pb_arch/pocketbase" ] \
  || die "pinned PocketBase binary not found at build/$pb_arch/pocketbase; run scripts/fetch-pocketbase.sh first"

# --- Management hostname (the container env var is derived after build) --
: "${MANAGEMENT_HOST:?set MANAGEMENT_HOST to the dedicated management hostname, e.g. MANAGEMENT_HOST=manage.example.com}"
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
# on first start (see docs/production.md). It never changes non-empty data.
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

# --- Build, then learn the env prefix from the built binary --------------
if ! compose build >/dev/null; then
  die "image build failed (see output above)"
fi
prefix=$(compose run --rm --no-deps --entrypoint /usr/local/bin/gateway platform names 2>/dev/null \
  | sed -n 's/^ENV_PREFIX=//p')
[ -n "$prefix" ] || die "could not read ENV_PREFIX from the built gateway binary"
mgmt_var="${prefix}_MANAGEMENT_HOST"
boot_var="${prefix}_BOOTSTRAP_KEY"
mgmt_key_var="${prefix}_MANAGEMENT_KEY"

# No initializer step: the gateway binary bootstraps a missing/empty
# directory itself on first start (and fails closed, with the reason in
# its logs, for non-empty data with the wrong owner or an unsupported
# user-namespace mapping). The writability probe runs after `up` below,
# once that bootstrap has had its chance.

# --- Env file: create with a fresh bootstrap key on first run ------------
if [ ! -f "$PLATFORM_ENV_FILE" ]; then
  command -v openssl >/dev/null 2>&1 || die "openssl is needed to generate the first bootstrap key (or create $PLATFORM_ENV_FILE yourself with $boot_var set)"
  (umask 077
   printf '%s=%s\n%s=%s\n' "$mgmt_var" "$MANAGEMENT_HOST" "$boot_var" "$(openssl rand -hex 32)" > "$PLATFORM_ENV_FILE")
  note "created $PLATFORM_ENV_FILE (mode 0600) with the management hostname and a fresh bootstrap key"
  note "save the $boot_var value from that file into your credential store now; it is never printed here"
elif grep -q "^${boot_var}=" "$PLATFORM_ENV_FILE"; then
  note "warning: $PLATFORM_ENV_FILE still contains $boot_var; after first boot the gateway ignores it — save the key, remove that line, and recreate the container"
fi
env_mode=$(stat -c '%a' "$PLATFORM_ENV_FILE" 2>/dev/null || echo unknown)
if [ "$env_mode" != "600" ]; then
  echo "quickstart: warning: $PLATFORM_ENV_FILE has mode $env_mode; recommend chmod 600 on it (it holds the bootstrap key until first boot)" >&2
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
    die "the platform exited during first start (see logs above; host owner of $PLATFORM_DATA_PATH: $actual_owner). If it refused the data directory, fix ownership on the host to the UID/GID that maps to 10001:10001 inside the container, or restore into a fresh empty directory (see docs/production.md)"
  fi
  die "gateway did not answer on http://127.0.0.1:$PLATFORM_HTTP_PORT with Host: $MANAGEMENT_HOST within 90s (see logs above)"
fi

# Probe writability as the runtime user (authoritative on every host,
# including user-namespace-remapped ones).
actual_owner=$(stat -c '%u:%g' "$PLATFORM_DATA_PATH" 2>/dev/null || echo unknown)
if ! compose run --rm --no-deps --user 10001:10001 --entrypoint /bin/sh platform -c 'test -w /data' >/dev/null 2>&1; then
  die "the runtime user cannot write $PLATFORM_DATA_PATH (host owner: $actual_owner, expected $DATA_UID:$DATA_GID). On user-namespace-remapped or rootless Docker the host owner must be the UID/GID that maps to 10001:10001 inside the container; set PLATFORM_DATA_UID/PLATFORM_DATA_GID accordingly and fix ownership (see docs/production.md)"
fi

note "gateway is answering on the management hostname via the loopback port"
note "alternative to the one-time bootstrap key: keep $mgmt_key_var in the env file instead; it is applied on every start (see docs/credentials.md)"
note "next: put an HTTPS reverse proxy in front of 127.0.0.1:$PLATFORM_HTTP_PORT (see docs/production.md); do not expose the plain-HTTP port"
note "after saving the bootstrap key from $PLATFORM_ENV_FILE, remove its $boot_var line and run: docker compose -f compose.production.yaml up -d --force-recreate"
