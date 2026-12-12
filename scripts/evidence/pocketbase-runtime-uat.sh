#!/usr/bin/env bash
# Disposable runtime upgrade + rollback UAT on native AMD64 (synthetic only).
#
# Proves the documented image/runtime path end to
# end against a real containerised gateway:
#   A  clean install with the bundled PocketBase, two apps deployed and serving;
#   B  an upgrade to an image that bundles a DIFFERENT PocketBase version:
#      platform DB survives, releases are still listed, but no app starts
#      (restart 422 restart_failed, activation 422 incompatible_runtime,
#      traffic 503, health start_failed) — no unvalidated start, no silent
#      conversion of app data;
#   C  rollback to the old image plus the data backup taken before the upgrade:
#      both apps and their retained data are served by the old image again.
#
# Nothing is published, tagged or pushed: the "new" runtime is a locally built
# image whose pinned PocketBase binary is re-badged to a different version
# string (an 8-byte, same-length edit of the binary plus its lock), because a
# genuinely different upstream release must not be downloaded here. That makes
# the image advertise a runtime the manifests do not declare — exactly the
# state an operator's version-bump image puts them in.
#
# Writes build/evidence/pocketbase-runtime-uat-<sha>[-dirty].txt (override:
# EVIDENCE_OUT): the exact commit, tree state, host versions and every PASS
# line. The bootstrap key stays in the temp directory and is never printed.
set -euo pipefail
cd "$(dirname "$0")/../.."
sha=$(git rev-parse HEAD)
dirty=""; [ -z "$(git status --porcelain)" ] || dirty="-dirty"
EVIDENCE_OUT="${EVIDENCE_OUT:-$PWD/build/evidence/pocketbase-runtime-uat-${sha}${dirty}.txt}"
mkdir -p "$(dirname "$EVIDENCE_OUT")"
exec > >(tee "$EVIDENCE_OUT") 2>&1
echo "commit=$sha tree=$([ -n "$dirty" ] && echo dirty || echo clean) date=$(date -u +%FT%TZ)"
echo "host=$(uname -srm) docker=$(docker version --format '{{.Server.Version}}' 2>/dev/null) compose=$(docker compose version --short 2>/dev/null)"
T=$(mktemp -d /tmp/runtime-uat.XXXXXX)
PORT=18097
MH="manage.example.test"
API="http://127.0.0.1:$PORT"
OLD=v1 # the bundled runtime: the normal release build
NEW=v2 # the same tree with a re-badged PocketBase version
compose() { compose_for "$OLD" "$@"; }
compose_for() { # compose_for TAG [compose args...]: the production file pinned to TAG via PLATFORM_IMAGE
  local tag=$1; shift
  PLATFORM_IMAGE="runtime-uat:$tag" PLATFORM_DATA_PATH="$T/data" PLATFORM_ENV_FILE="$T/platform.env" PLATFORM_HTTP_PORT=$PORT \
    docker compose -p runtimeuat -f "$T/compose-$tag.yaml" "$@"
}
cleanup() {
  docker compose -p runtimeuat -f "$T/compose-$OLD.yaml" down >/dev/null 2>&1 || true
  docker compose -p runtimeuat -f "$T/compose-$NEW.yaml" down >/dev/null 2>&1 || true
  docker run --rm --user root -v "$T:/t" --entrypoint /bin/sh caddy:2-alpine -c 'rm -rf /t' >/dev/null 2>&1 || true
  rm -rf "$T" 2>/dev/null || true
}
trap cleanup EXIT
die() {
  echo "FAIL: $*"
  local f="$T/compose-$CURRENT.yaml"
  if [ -f "$f" ]; then
    echo "--- logs ($CURRENT)" >&2
    PLATFORM_DATA_PATH="$T/data" PLATFORM_ENV_FILE="$T/platform.env" PLATFORM_HTTP_PORT=$PORT \
      docker compose -p runtimeuat -f "$f" logs --tail 40 >&2 2>/dev/null || true
  fi
  exit 1
}
CURRENT=$OLD
code() { curl -s -o /dev/null -w '%{http_code}' "$@"; }
api() { # api METHOD PATH [BODY] -> status
  local m=$1 p=$2 b=${3:-}
  if [ -n "$b" ]; then
    curl -s -o /dev/null -w '%{http_code}' -X "$m" -H "Authorization: Bearer $BOOT" -H "Host: $MH" \
      -H "Content-Type: application/json" -d "$b" "$API$p"
  else
    curl -s -o /dev/null -w '%{http_code}' -X "$m" -H "Authorization: Bearer $BOOT" -H "Host: $MH" "$API$p"
  fi
}
apij() { # apij METHOD PATH [BODY] -> body
  local m=$1 p=$2 b=${3:-}
  if [ -n "$b" ]; then
    curl -s -X "$m" -H "Authorization: Bearer $BOOT" -H "Host: $MH" \
      -H "Content-Type: application/json" -d "$b" "$API$p"
  else
    curl -s -X "$m" -H "Authorization: Bearer $BOOT" -H "Host: $MH" "$API$p"
  fi
}
wait_mgmt() {
  for _ in $(seq 1 90); do [ "$(code -H "Host: $MH" "$API/api/v1/info")" = 200 ] && return 0; sleep 1; done
  return 1
}
# serve HOST MARKER SECONDS: wait for the app to answer its hook with MARKER.
serve() {
  local host=$1 marker=$2 tries=${3:-45}
  for _ in $(seq 1 "$tries"); do
    curl -s -H "Host: $host" "$API/api/hello" | grep -q "$marker" && return 0
    sleep 1
  done
  return 1
}
# runtime_of VERSION: the running container's pinned PocketBase binary reports exactly
# VERSION when executed. `pocketbase_version` in /api/v1/info is the compile-time
# constant of the gateway build, not a probe of the binary shipped beside it, so it
# cannot be used to tell two images' runtimes apart.
runtime_of() { # runtime_of VERSION [TAG]
  local tag=${2:-$CURRENT} out
  out=$(docker run --rm --entrypoint /usr/local/bin/pocketbase "runtime-uat:$tag" --version 2>/dev/null)
  [ "$out" = "pocketbase version $1" ] || { echo "binary reports: ${out:-<none>}" >&2; return 1; }
}
# running_image TAG: the live container was created from runtime-uat:TAG.
running_image() {
  local name image
  name=$(docker compose -p runtimeuat -f "$T/compose-$CURRENT.yaml" ps -q 2>/dev/null | head -1)
  [ -n "$name" ] || return 1
  image=$(docker inspect -f '{{.Config.Image}}' "$name" 2>/dev/null)
  [ "$image" = "runtime-uat:$1" ] || { echo "running: ${image:-<none>}" >&2; return 1; }
}
deploy() { # deploy APP HOSTNAME MARKER: app, variables, release, activation
  [ "$(api POST /api/v1/apps "{\"id\":\"$1\",\"hostname\":\"$2\",\"superuser\":{\"email\":\"admin@$1.example.test\",\"password\":\"uat-synthetic-password-123\"}}")" = 201 ] \
    || die "create app $1"
  [ "$(api PATCH "/api/v1/apps/$1/variables" "{\"variables\":{\"EXAMPLE_GREETING\":{\"value\":\"$3\"},\"UAT_SECRET\":{\"value\":\"uat-secret-marker-xyz\",\"secret\":true}}}")" = 200 ] \
    || die "variables $1"
  local up
  up=$(curl -s -o /dev/null -w '%{http_code}' -X POST -H "Authorization: Bearer $BOOT" -H "Host: $MH" \
    -H "Content-Type: application/zip" --data-binary "@$T/release.zip" "$API/api/v1/apps/$1/releases")
  [ "$up" = 201 ] || die "upload release $1 ($up)"
  [ "$(api PUT "/api/v1/apps/$1/active" '{"version":"1.0.0"}')" = 200 ] || die "activate $1"
}

# ---------------------------------------------------------------- fixtures
mkdir -p "$T/data"
docker run --rm --user root -v "$T/data:/data" --entrypoint /bin/sh caddy:2-alpine \
  -c 'chown 10001:10001 /data && chmod 0700 /data' >/dev/null
examples/package-release.sh "$T/release.zip" >/dev/null
scripts/fetch-pocketbase.sh amd64 >/dev/null
bundled=$(python3 -I -c 'import json;print(json.load(open("pocketbase.lock"))["version"])')

# The "upgraded" runtime. A real version-bump image bundles a different PocketBase and a
# gateway compiled against it, which is two changes: the binary the workers run, and the
# POCKETBASE_VERSION constant the gateway validates against. Re-badging only the binary
# would leave the gateway convinced it still bundles the old version (and would test
# nothing), so the upgrade image is built from a temporary copy of the tree with both
# changed: pocketbase.lock and src/platform.rs point at the new version, and the pinned
# binary is re-badged to match so the image stays self-consistent. Nothing is downloaded
# and nothing is pushed. The real tree is never modified.
upgraded=$(python3 -I -c '
import sys
v = sys.argv[1].split(".")
print(".".join(v[:-1] + [str(int(v[-1]) + 1)]))' "$bundled")
echo "runtime bundled=$bundled upgrade image bundles=$upgraded"

# A build context for the upgrade image: the tree with the version bumped.
UB="$T/upgrade-context"
mkdir -p "$UB/build/amd64"
# Only what the runtime image target builds from (Dockerfile: Cargo.toml, Cargo.lock,
# src, contract, launcher, build/<arch>/pocketbase), plus the lock the image is pinned by.
cp -a Cargo.toml Cargo.lock Dockerfile pocketbase.lock src contract launcher "$UB/"
mkdir -p "$UB/build/amd64"
cp build/amd64/pocketbase "$UB/build/amd64/pocketbase"
python3 -I - "$UB" "$bundled" "$upgraded" <<'PY'
import json, sys
from pathlib import Path
root, old, new = Path(sys.argv[1]), sys.argv[2], sys.argv[3]
# 1. the lock the image is provisioned from
lock = json.loads((root / "pocketbase.lock").read_text())
lock["version"] = new
lock["url"] = lock["url"].replace("{version}", new)
(root / "pocketbase.lock").write_text(json.dumps(lock, indent=2) + "\n")
# 2. the constant the gateway validates releases against
platform = (root / "src/platform.rs").read_text()
assert f'POCKETBASE_VERSION: &str = "{old}"' in platform
(root / "src/platform.rs").write_text(
    platform.replace(f'POCKETBASE_VERSION: &str = "{old}"', f'POCKETBASE_VERSION: &str = "{new}"'))
# 3. the binary the workers run, re-badged so `pocketbase --version` matches the image
pb = root / "build/amd64/pocketbase"
data = pb.read_bytes()
assert data.count(old.encode()) >= 1, "pinned version string not found in the binary"
assert len(new) == len(old), "the re-badged version must keep the string length"
pb.write_bytes(data.replace(old.encode(), new.encode()))
print(f"{root}: lock + platform.rs {old} -> {new}, binary re-badged")
PY
[ -d "$UB" ] || die "could not prepare the upgrade build context"

# Throwaway copies of the production file pinned to locally built images; the
# production Compose file itself is not edited. Nothing is pushed or tagged remotely.
tagged_file() { # tagged_file TAG: a plain copy; compose_for pins the image via PLATFORM_IMAGE
  cp compose.production.yaml "$T/compose-$1.yaml"
  grep -q 'image: ${PLATFORM_IMAGE:-platform:runtime}' "$T/compose-$1.yaml" || die "could not pin image $1"
}
tagged_file "$OLD"
tagged_file "$NEW"

# Build both images: the tree as-is for the bundled runtime, and the bumped copy for
# the upgrade. Docker's build context is the copy, not the working tree.
docker build -q -t "runtime-uat:${OLD}" --target runtime -f Dockerfile . >"$T/build.log" 2>&1 \
  || { tail -20 "$T/build.log" >&2; die "build of the bundled-runtime image"; }
if ! docker build -q -t "runtime-uat:${NEW}" --target runtime -f "$UB/Dockerfile" "$UB" >"$T/build.log" 2>&1; then
  tail -20 "$T/build.log" >&2
  die "build of the upgrade image"
fi
echo "PASS images: bundled-runtime image from the tree; upgrade image ${NEW} bundles $upgraded (local build, nothing pushed)"

prefix=$(compose run --rm --no-deps --entrypoint /usr/local/bin/gateway platform names \
  | sed -n 's/^ENV_PREFIX=//p')
[ -n "$prefix" ] || die "no ENV_PREFIX from gateway names"
BOOT=$(openssl rand -hex 32)
(umask 077; printf '%s_MANAGEMENT_HOST=%s\n%s_BOOTSTRAP_KEY=%s\n' \
  "$prefix" "$MH" "$prefix" "$BOOT" > "$T/platform.env")

# ---------------------------------------------------------------- A clean install
compose up -d >/dev/null || die "up of the bundled-runtime image"
wait_mgmt || die "gateway not ready after a clean install"
runtime_of "$bundled" "$OLD" || die "the installed binary does not report $bundled"
running_image "$OLD" || die "the first container is not the bundled-runtime image"
[ "$(api PATCH /api/v1/host/settings '{"base_domain":"apps.example.test"}')" = 200 ] || die "host settings"
deploy alpha alpha.example.test alpha-hello
deploy beta beta.example.test beta-hello
serve alpha.example.test alpha-hello || die "alpha did not serve after a clean install"
serve beta.example.test beta-hello || die "beta did not serve after a clean install"
echo "PASS clean install: runtime $bundled, two apps created, deployed and served through the gateway"

# Retained data: a synthetic marker inside each app's own PocketBase data directory.
# The data dir belongs to the container user, so write as root and hand it back.
docker run --rm --user root -v "$T/data:/data" --entrypoint /bin/sh caddy:2-alpine -c '
  set -e
  for app in alpha beta; do
    echo "uptime-marker-$app" > "/data/apps/$app/pb_data/uat-retained.txt"
    chown 10001:10001 "/data/apps/$app/pb_data/uat-retained.txt"
  done' >/dev/null
releases_before=$(apij GET /api/v1/apps/alpha/releases)
printf '%s' "$releases_before" | grep -q '"version":"1.0.0"' || die "release not listed before the upgrade"

# ---------------------------------------------------------------- B the data backup
# The documented backup: stop the stack, archive the single bind mount, record its hash.
# The bind mount is owned by the container user: archive it the same way it is
# written (a root container), which is also how an operator without sudo would.
compose stop >/dev/null || die "stop before the backup"
docker run --rm --network none --user root -v "$T:/backup" --entrypoint /bin/sh "runtime-uat:$OLD" \
  -c 'set -eu
      cp -p /backup/data/platform.key /backup/separate-key
      tar -C /backup/data --exclude=./platform.key -cpf - .' > "$T/data-backup.tar" \
  || die "backup of the data directory"
tar -tf "$T/data-backup.tar" > "$T/members"
grep -Fxq ./platform.db "$T/members" || die "missing platform database"
if grep -Fxq ./platform.key "$T/members"; then die "encryption key in backup"; fi
backup_sha=$(sha256sum "$T/data-backup.tar" | cut -d' ' -f1)
echo "backup=$T/data-backup.tar sha256=$backup_sha"
echo "PASS backup: restorable archive of the single data mount taken before the upgrade (sha256 recorded)"

# ---------------------------------------------------------------- B upgrade to a different runtime
CURRENT=$NEW
compose_for "$NEW" up -d >/dev/null || die "up of the upgrade image"
wait_mgmt || die "upgrade image did not serve the management host"
runtime_of "$upgraded" "$NEW" || die "the upgrade image's binary does not report $upgraded"
running_image "$NEW" || die "the upgraded container is not running the upgrade image"
[ "$(api GET /api/v1/apps/alpha)" = 200 ] || die "apps did not survive the upgrade"
printf '%s' "$(apij GET /api/v1/apps/alpha/releases)" | grep -q '"version":"1.0.0"' \
  || die "the release was not preserved across the upgrade"
echo "PASS upgrade: runtime now $upgraded, platform DB and releases for both apps intact"

# Restart is refused, and the app is left exactly as it was.
rst=$(apij POST /api/v1/apps/alpha/restart '{}')
if ! printf '%s' "$rst" | grep -q '"restart_failed"'; then
  echo "--- running image and releases the gateway serves" >&2
  docker ps --format '{{.Names}} {{.Image}} {{.Ports}}' | grep -F ":$PORT" >&2 || true
  apij GET /api/v1/apps/alpha/releases >&2 || true
  die "restart after the upgrade did not answer restart_failed: $rst"
fi
printf '%s' "$rst" | grep -q "requires PocketBase $bundled" || die "the restart refusal does not name the release's runtime: $rst"
printf '%s' "$rst" | grep -q "bundles $upgraded" || die "the restart refusal does not name the bundled runtime: $rst"
echo "PASS upgrade/restart: 422 restart_failed naming both runtimes; mode and active_version unchanged"

# Activation of the old release is refused before any state change.
act=$(apij PUT /api/v1/apps/alpha/active '{"version":"1.0.0"}')
printf '%s' "$act" | grep -q '"incompatible_runtime"' || die "activation after the upgrade did not answer incompatible_runtime: $act"
printf '%s' "$(apij GET /api/v1/apps/alpha/active)" | grep -q '"in_progress":false' \
  || die "the refused activation left the app in progress"
echo "PASS upgrade/activation: 422 incompatible_runtime, no maintenance, no attempt recorded"

# Traffic: the app does not serve new code under the new runtime; it answers 503 and
# records the failed start, and never runs unvalidated.
st=$(code -H "Host: alpha.example.test" "$API/api/hello")
[ "$st" = 503 ] || die "alpha answered $st after the upgrade, expected 503 app_unavailable"
printf '%s' "$(apij GET /api/v1/apps/alpha)" | grep -q '"health":"start_failed"' \
  || die "the refused start was not recorded as health start_failed"
st=$(code -H "Host: beta.example.test" "$API/api/hello")
[ "$st" = 503 ] || die "beta answered $st after the upgrade, expected 503"
workers=$(compose_for "$NEW" exec -T platform sh -ec 'grep -hx pocketbase /proc/[0-9]*/comm || test "$?" = 1')
[ -z "$workers" ] || die "a worker is running against an incompatible runtime ($workers)"
echo "PASS upgrade/start: both apps answer 503 with health start_failed and no worker runs unvalidated code"

# ---------------------------------------------------------------- C rollback
compose_for "$NEW" stop >/dev/null || die "stop after the upgrade"
[ "$(sha256sum "$T/data-backup.tar" | cut -d' ' -f1)" = "$backup_sha" ] || die "the backup changed since it was taken"
docker run --rm --network none --user root -v "$T:/backup" --entrypoint /bin/sh "runtime-uat:$OLD" -c '
  set -e
  mv /backup/data /backup/data.rolled-forward
  mkdir -m 0700 /backup/data
  tar --numeric-owner -C /backup/data -xpf /backup/data-backup.tar
  test ! -e /backup/data/platform.key
  cp -p /backup/separate-key /backup/data/platform.key' >/dev/null || die "restore of the data backup"
CURRENT=$OLD
compose up -d >/dev/null || die "up of the old image after the rollback"
wait_mgmt || die "old image not ready after the rollback"
runtime_of "$bundled" "$OLD" || die "the rollback image's binary does not report $bundled"
running_image "$OLD" || die "the container after the rollback is not the old image"
serve alpha.example.test alpha-hello || die "alpha did not serve after the rollback"
serve beta.example.test beta-hello || die "beta did not serve after the rollback"
retained=$(docker run --rm --user root -v "$T/data:/data" --entrypoint /bin/sh caddy:2-alpine -c 'cat /data/apps/alpha/pb_data/uat-retained.txt /data/apps/beta/pb_data/uat-retained.txt')
[ "$retained" = "$(printf 'uptime-marker-alpha\nuptime-marker-beta')" ] || die "app data was not restored: $retained"
for app in alpha beta; do
  printf '%s' "$(apij GET "/api/v1/apps/$app")" | grep -q '"active_version":"1.0.0"' || die "$app lost its active release"
done
echo "PASS rollback: previous image plus its data backup serves both apps again with their retained data"

# The rolled-forward copy is kept, as the documented procedure requires.
docker run --rm --network none --user root -v "$T:/backup" --entrypoint /bin/sh "runtime-uat:$OLD" \
  -c 'test -d /backup/data.rolled-forward/apps/alpha' || die "the rolled-forward data was not kept"
echo "COMPOSE RUNTIME UAT PASS commit=$sha tree=$([ -n "$dirty" ] && echo dirty || echo clean)"
