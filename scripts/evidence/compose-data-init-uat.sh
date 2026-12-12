#!/usr/bin/env bash
# Disposable Compose data-init UAT on native AMD64 (synthetic data only).
#
# Proves the first-start fix in compose.yaml / compose.production.yaml
# against stock Docker Compose in throwaway directories:
#   * registry shape (standalone production file, build: removed from
#     both services, only a prebuilt image tag) boots with NO ./data;
#   * restart preserves seeded data and stays idempotent;
#   * custom-named missing mount boots via the local file;
#   * an existing empty directory owned by the host user is initialized
#     to 10001:10001 mode 0700; an empty correctly-owned 0777 dir is
#     tightened to 0700;
#   * correct non-empty data is left byte-, owner- and mode-unchanged;
#   * non-empty data with the wrong owner (directly, through a symlink
#     source, or via a full `up`) fails closed, untouched, and the
#     platform never starts;
#   * the running platform keeps user 10001:10001, a read-only rootfs,
#     cap_drop ALL and a loopback-only published port, answering the
#     management host directly with no proxy/trusted-proxy settings.
#
# The image is built from this tree unless COMPOSE_DATA_INIT_IMAGE
# names an existing tag. That is only for convenience: data-init uses
# /bin/sh + coreutils already in the runtime image, so any existing
# runtime image works unchanged with the new Compose files.
#
# Writes build/evidence/compose-data-init-uat-<sha>[-dirty].txt
# (override: EVIDENCE_OUT). The bootstrap value stays in temp files.
set -euo pipefail
cd "$(dirname "$0")/../.."
sha=$(git rev-parse HEAD)
dirty=""; [ -z "$(git status --porcelain)" ] || dirty="-dirty"
EVIDENCE_OUT="${EVIDENCE_OUT:-$PWD/build/evidence/compose-data-init-uat-${sha}${dirty}.txt}"
mkdir -p "$(dirname "$EVIDENCE_OUT")"
exec > >(tee "$EVIDENCE_OUT") 2>&1
echo "commit=$sha tree=$([ -n "$dirty" ] && echo dirty || echo clean) date=$(date -u +%FT%TZ)"
echo "host=$(uname -srm) docker=$(docker version --format '{{.Server.Version}}' 2>/dev/null) compose=$(docker compose version --short 2>/dev/null)"

T=$(mktemp -d /tmp/data-init-uat.XXXXXX)
PORT=18177
MH="manage.example.test"
API="http://127.0.0.1:$PORT"
IMAGE="${COMPOSE_DATA_INIT_IMAGE:-platform:runtime}"
REG_PROJECT=datainitreg
LOC_PROJECT=datainitloc

cleanup() {
  PLATFORM_IMAGE="$IMAGE" PLATFORM_ENV_FILE="$T/reg/platform.env" PLATFORM_HTTP_PORT=$PORT \
    docker compose -p "$REG_PROJECT" -f "$T/reg/compose.production.yaml" down >/dev/null 2>&1 || true
  PLATFORM_IMAGE="$IMAGE" PLATFORM_DATA_PATH="$T/custom/data" PLATFORM_ENV_FILE="$T/platform.env" PLATFORM_HTTP_PORT=$PORT \
    docker compose -p "$LOC_PROJECT" -f compose.yaml down >/dev/null 2>&1 || true
  docker run --rm --user root -v "$T:/t" --entrypoint /bin/sh "$IMAGE" \
    -c 'rm -rf /t/* /t/.[!.]*' >/dev/null 2>&1 || true
  rm -rf "$T" 2>/dev/null || true
}
trap cleanup EXIT
die() { echo "FAIL: $*"; exit 1; }
owner_mode() { stat -c '%u:%g %a' "$1"; }
assert_owner_mode() { # PATH EXPECTED LABEL
  local got; got=$(owner_mode "$1")
  [ "$got" = "$2" ] || die "$3: expected owner/mode '$2', got '$got'"
  echo "PASS $3: owner/mode $got"
}
root_sh() { # DIR SCRIPT: run sh as root with DIR mounted at /data
  docker run --rm --user root -v "$1:/data" --entrypoint /bin/sh "$IMAGE" -c "$2" >/dev/null
}
root_cat() { # DIR FILE: print FILE (the host user cannot traverse a 0700 10001 dir)
  docker run --rm --user root -v "$1:/data" --entrypoint /bin/sh "$IMAGE" -c "cat /data/$2"
}

# --- Image + env file -------------------------------------------------------
if [ ! -f build/amd64/pocketbase ]; then scripts/fetch-pocketbase.sh >/dev/null; fi
if [ -z "${COMPOSE_DATA_INIT_IMAGE:-}" ]; then
  docker build -q -t "$IMAGE" --target runtime . >"$T/build.log" 2>&1 \
    || { tail -20 "$T/build.log" >&2; die "runtime image build failed"; }
fi
echo "PASS image: $IMAGE (data-init needs only /bin/sh + coreutils from it; no rebuild conceptually required)"
prefix=$(docker run --rm --entrypoint /usr/local/bin/gateway "$IMAGE" names | sed -n 's/^ENV_PREFIX=//p')
[ -n "$prefix" ] || die "no ENV_PREFIX from gateway names"
BOOT=$(openssl rand -hex 32)
mkdir -p "$T/reg"
(umask 077; printf '%s_MANAGEMENT_HOST=%s\n%s_BOOTSTRAP_KEY=%s\n' \
  "$prefix" "$MH" "$prefix" "$BOOT" > "$T/reg/platform.env")
cp "$T/reg/platform.env" "$T/platform.env"
chmod 600 "$T/platform.env"

compose_reg() {
  PLATFORM_IMAGE="$IMAGE" PLATFORM_ENV_FILE="$T/reg/platform.env" PLATFORM_HTTP_PORT=$PORT \
    docker compose -p "$REG_PROJECT" -f "$T/reg/compose.production.yaml" "$@"
}
compose_loc() { # DATA_PATH [args...]
  local data=$1; shift
  PLATFORM_IMAGE="$IMAGE" PLATFORM_DATA_PATH="$data" PLATFORM_ENV_FILE="$T/platform.env" PLATFORM_HTTP_PORT=$PORT \
    docker compose -p "$LOC_PROJECT" -f compose.yaml "$@"
}
wait_mgmt() {
  for _ in $(seq 1 60); do
    [ "$(curl -s -o /dev/null -w '%{http_code}' -H "Host: $MH" "$API/api/v1/info" 2>/dev/null)" = 200 ] && return 0
    sleep 1
  done
  return 1
}
dump_logs() { compose_reg logs --tail 30 >&2 2>/dev/null || compose_loc "$1" logs --tail 30 >&2 2>/dev/null || true; }

# --- 1. Registry shape: standalone file, build: removed, no ./data ---------
python3 - "$PWD/compose.production.yaml" "$T/reg/compose.production.yaml" <<'PY'
import sys
src, dst = sys.argv[1], sys.argv[2]
out, skip_build = [], False
for line in open(src):
    if line.rstrip() == "    build:":
        skip_build = True
        continue
    if skip_build:
        if line.startswith("      "):  # build block children (context/target)
            continue
        skip_build = False
    out.append(line)
text = "".join(out)
assert "\n    build:" not in text, "build block survived the registry transform"
assert text.count("image: ${PLATFORM_IMAGE:-platform:runtime}") == 2
open(dst, "w").write(text)
PY
[ ! -e "$T/reg/Dockerfile" ] || die "registry dir unexpectedly has a Dockerfile"
[ ! -e "$T/reg/data" ] || die "registry dir unexpectedly already has data/"
compose_reg config --quiet || die "registry compose file does not validate"
compose_reg up -d >/dev/null || { dump_logs; die "registry up with missing ./data"; }
wait_mgmt || { dump_logs; die "registry gateway not ready with missing ./data"; }
assert_owner_mode "$T/reg/data" "10001:10001 700" "registry missing default: ./data created and initialized"
root_sh "$T/reg/data" 'test -f /data/platform.db' || die "gateway did not create platform.db in the initialized ./data"
echo "PASS registry missing default: gateway answers on the management host with no proxy/trusted-proxy settings"

cid=$(compose_reg ps -q platform)
[ -n "$cid" ] || die "no running platform container"
[ "$(docker inspect -f '{{.Config.User}}' "$cid")" = "10001:10001" ] || die "platform user changed"
[ "$(docker inspect -f '{{.HostConfig.ReadonlyRootfs}}' "$cid")" = "true" ] || die "platform rootfs not read-only"
docker inspect -f '{{json .HostConfig.CapDrop}}' "$cid" | grep -q '"ALL"' || die "platform cap_drop ALL missing"
[ "$(docker inspect -f '{{(index .HostConfig.PortBindings "8080/tcp" 0).HostIp}}' "$cid")" = "127.0.0.1" ] \
  || die "platform port not loopback-only"
echo "PASS platform hardening: user 10001:10001, read-only rootfs, cap_drop ALL, loopback-only port"

# Restart preserves seeded data; init is idempotent on correct data.
compose_reg down >/dev/null
root_sh "$T/reg/data" 'printf "seeded-data-init\n" > /data/seeded.txt && chown 10001:10001 /data/seeded.txt'
compose_reg up -d >/dev/null || { dump_logs; die "registry up after restart"; }
wait_mgmt || { dump_logs; die "registry gateway not ready after restart"; }
[ "$(root_cat "$T/reg/data" seeded.txt)" = "seeded-data-init" ] || die "seeded data changed across restart"
compose_reg run --rm data-init >/dev/null || die "data-init not idempotent on correct existing data"
[ "$(root_cat "$T/reg/data" seeded.txt)" = "seeded-data-init" ] || die "seeded data changed by idempotent data-init"
echo "PASS restart: seeded data preserved; data-init idempotent on correct existing data"
compose_reg down >/dev/null

# --- 2. Local file, custom missing mount boots ------------------------------
compose_loc "$T/custom/data" up -d >/dev/null || { dump_logs "$T/custom/data"; die "local up with custom missing mount"; }
wait_mgmt || { dump_logs "$T/custom/data"; die "local gateway not ready on custom mount"; }
assert_owner_mode "$T/custom/data" "10001:10001 700" "local custom missing mount: created and initialized, gateway up"
compose_loc "$T/custom/data" down >/dev/null

# --- 3. Existing empty directories ------------------------------------------
mkdir -m 0700 "$T/empty-wrong"
compose_loc "$T/empty-wrong" run --rm data-init >/dev/null || die "empty host-owned dir: data-init failed"
assert_owner_mode "$T/empty-wrong" "10001:10001 700" "existing empty host-owned dir: initialized"

mkdir -m 0700 "$T/empty-loose"
root_sh "$T/empty-loose" 'chown 10001:10001 /data && chmod 0777 /data'
compose_loc "$T/empty-loose" run --rm data-init >/dev/null || die "empty correct-owned 0777 dir: data-init failed"
assert_owner_mode "$T/empty-loose" "10001:10001 700" "existing empty correct-owned dir: mode tightened to 0700"

# --- 4. Correct non-empty data untouched (even at mode 0755) ----------------
mkdir -p "$T/correct-data"
root_sh "$T/correct-data" 'printf "keep-me\n" > /data/seeded.txt && chown 10001:10001 /data /data/seeded.txt && chmod 0755 /data'
compose_loc "$T/correct-data" run --rm data-init >/dev/null || die "correct non-empty dir: data-init failed"
assert_owner_mode "$T/correct-data" "10001:10001 755" "correct non-empty dir: owner/mode left unchanged"
[ "$(cat "$T/correct-data/seeded.txt")" = "keep-me" ] || die "correct non-empty data changed"
echo "PASS correct non-empty dir: contents unchanged"

# --- 5. Non-empty wrong owner fails closed, untouched ------------------------
mkdir -m 0700 "$T/bad-data"
printf 'do-not-touch\n' > "$T/bad-data/sentinel.txt"
before=$(owner_mode "$T/bad-data")
if compose_loc "$T/bad-data" run --rm data-init >"$T/bad.out" 2>&1; then
  die "non-empty wrong-owner dir: data-init unexpectedly succeeded"
fi
grep -q "refusing to change" "$T/bad.out" || { cat "$T/bad.out" >&2; die "non-empty wrong-owner dir: no clear refusal"; }
[ "$(owner_mode "$T/bad-data")" = "$before" ] || die "non-empty wrong-owner dir: owner/mode changed"
[ "$(cat "$T/bad-data/sentinel.txt")" = "do-not-touch" ] || die "non-empty wrong-owner dir: data changed"
if compose_loc "$T/bad-data" up -d >"$T/bad-up.out" 2>&1; then
  compose_loc "$T/bad-data" down >/dev/null 2>&1 || true
  die "non-empty wrong-owner dir: compose up unexpectedly started the platform"
fi
echo "PASS non-empty wrong-owner dir: data-init and compose up fail closed; data untouched"

# --- 6. Symlink source to non-empty wrong-owner target rejected untouched ---
mkdir -m 0700 "$T/real-target"
printf 'link-target\n' > "$T/real-target/sentinel.txt"
before=$(owner_mode "$T/real-target")
ln -s "$T/real-target" "$T/link-data"
if compose_loc "$T/link-data" run --rm data-init >"$T/link.out" 2>&1; then
  die "symlink to non-empty wrong-owner target: data-init unexpectedly succeeded"
fi
[ "$(owner_mode "$T/real-target")" = "$before" ] || die "symlink target: owner/mode changed"
[ "$(cat "$T/real-target/sentinel.txt")" = "link-target" ] || die "symlink target: data changed"
echo "PASS symlink source to incompatible non-empty target: rejected, target untouched"

echo "COMPOSE DATA-INIT UAT PASS commit=$sha tree=$([ -n "$dirty" ] && echo dirty || echo clean)"
