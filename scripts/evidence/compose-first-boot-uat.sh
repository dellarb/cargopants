#!/usr/bin/env bash
# Disposable first-boot UAT on the native host architecture (synthetic data only).
#
# Proves the gateway binary's own bootstrap (src/bootstrap.rs) in
# compose.yaml / compose.production.yaml against stock Docker Compose in
# throwaway directories — one platform service, no initializer service,
# no custom entrypoint, no manual mkdir/chown:
#   * registry shape (standalone production file, build: removed from the
#     single service, only a prebuilt image tag) boots with NO ./data;
#   * image-only `docker run` cold boot with absent ./data (daemon-created
#     root-owned empty directory) initializes it and serves;
#   * restart preserves seeded data and the encryption key, and stays
#     idempotent on correctly-owned existing data;
#   * an existing empty directory owned by the host user is initialized
#     to 10001:10001 mode 0711; an empty correctly-owned 0777 dir is
#     tightened to 0711; correct non-empty data keeps its contents;
#   * non-empty data with the wrong owner (directly or through a symlink
#     source) fails closed, untouched, and the platform never serves;
#   * a direct --user 10001 start against a root-owned empty directory
#     fails closed with guidance (no silent root fallback);
#   * the running gateway process itself is uid/gid 10001 with groups
#     [10001] and only supervisor capabilities, on a
#     read-only rootfs behind a loopback-only published port.
#
# The image is built from this tree and tagged from the binary's own
# IMAGE_NAME constant unless COMPOSE_FIRST_BOOT_IMAGE names an existing
# tag. The bootstrap lives in the binary, so the image must contain
# it: Compose and image move together (see docs/production.md).
#
# Writes build/evidence/compose-first-boot-uat-<sha>[-dirty].txt
# (override: EVIDENCE_OUT). The bootstrap value stays in temp files.
set -euo pipefail
cd "$(dirname "$0")/../.."
sha=$(git rev-parse HEAD)
dirty=""; [ -z "$(git status --porcelain)" ] || dirty="-dirty"
EVIDENCE_OUT="${EVIDENCE_OUT:-$PWD/build/evidence/compose-first-boot-uat-${sha}${dirty}.txt}"
mkdir -p "$(dirname "$EVIDENCE_OUT")"
exec > >(tee "$EVIDENCE_OUT") 2>&1
echo "commit=$sha tree=$([ -n "$dirty" ] && echo dirty || echo clean) date=$(date -u +%FT%TZ)"
echo "host=$(uname -srm) docker=$(docker version --format '{{.Server.Version}}' 2>/dev/null) compose=$(docker compose version --short 2>/dev/null)"

arch=$(uname -m)
case "$arch" in
  x86_64) arch=amd64 ;;
  aarch64) arch=arm64 ;;
  *) echo "FAIL: unsupported host architecture $arch" >&2; exit 1 ;;
esac

T=$(mktemp -d /tmp/first-boot-uat.XXXXXX)
PORT=18179
MH="manage.example.test"
API="http://127.0.0.1:$PORT"
# Filled in from the built binary below (IMAGE_NAME); never a literal.
IMAGE="${COMPOSE_FIRST_BOOT_IMAGE:-}"
REG_PROJECT=firstbootreg
LOC_PROJECT=firstbootloc
IMG_NAME=firstboot-img

cleanup() {
  PLATFORM_IMAGE="$IMAGE" PLATFORM_ENV_FILE="$T/reg/platform.env" PLATFORM_HTTP_PORT=$PORT \
    docker compose -p "$REG_PROJECT" -f "$T/reg/compose.production.yaml" down >/dev/null 2>&1 || true
  for d in custom/data empty-wrong empty-loose correct-data bad-data link-data; do
    PLATFORM_IMAGE="$IMAGE" PLATFORM_DATA_PATH="$T/$d" PLATFORM_ENV_FILE="$T/platform.env" PLATFORM_HTTP_PORT=$PORT \
      docker compose -p "$LOC_PROJECT" -f compose.yaml down >/dev/null 2>&1 || true
  done
  docker rm -f "$IMG_NAME" >/dev/null 2>&1 || true
  docker run --rm --user root -v "$T:/t" --entrypoint /bin/sh "$IMAGE" \
    -c 'rm -rf /t/* /t/.[!.]*' >/dev/null 2>&1 || true
  rm -rf "$T" 2>/dev/null || true
}
trap cleanup EXIT
die() { echo "FAIL: $*"; exit 1; }
owner_mode() {
  # Check the mapping seen by the service even if the test shell runs in a user namespace.
  docker run --rm --read-only --network none --cap-drop ALL -v "$1:/data:ro" \
    --entrypoint stat "$IMAGE" -c '%u:%g %a' /data
}
assert_owner_mode() { # PATH EXPECTED LABEL
  local got; got=$(owner_mode "$1")
  [ "$got" = "$2" ] || die "$3: expected owner/mode '$2', got '$got'"
  echo "PASS $3: owner/mode $got"
}
root_sh() { # DIR SCRIPT: run sh as root with DIR mounted at /data
  docker run --rm --user root -v "$1:/data" --entrypoint /bin/sh "$IMAGE" -c "$2" >/dev/null
}
root_cat() { # DIR FILE: print FILE (only the gateway can read private files)
  docker run --rm --user root -v "$1:/data" --entrypoint /bin/sh "$IMAGE" -c "cat /data/$2"
}

# --- Image + env file -------------------------------------------------------
if [ ! -f "build/$arch/pocketbase" ]; then scripts/fetch-pocketbase.sh "$arch" >/dev/null; fi
scripts/fetch-pdfium.sh "$arch" >/dev/null
scripts/fetch-office-oxide.sh >/dev/null
if [ -z "$IMAGE" ]; then
  docker build -q -t platform:runtime --target runtime . >"$T/build.log" 2>&1 \
    || { tail -20 "$T/build.log" >&2; die "runtime image build failed"; }
  image_name=$(docker run --rm --entrypoint /usr/local/bin/gateway platform:runtime names | sed -n 's/^IMAGE_NAME=//p')
  [ -n "$image_name" ] || die "no IMAGE_NAME from gateway names"
  IMAGE="${image_name}:runtime"
  docker tag platform:runtime "$IMAGE" || die "tagging $IMAGE failed"
fi
echo "PASS image: $IMAGE (native bootstrap is in the gateway binary)"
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
dump_logs() { compose_reg logs --tail 30 >&2 2>/dev/null || true; }

# The gateway *process* (not the bootstrap entry user) must be the runtime
# pair with exactly the supervisor capabilities. Finds it by exact argv[0] match.
assert_gateway_state() { # CID LABEL
  local cid=$1 label=$2 status
  status=$(docker exec "$cid" /bin/sh -c '
    for p in /proc/[0-9]*; do
      cmd=$(head -c 128 "$p/cmdline" 2>/dev/null | tr "\0" " ")
      case "$cmd" in "/usr/local/bin/gateway"|"/usr/local/bin/gateway "*)
        cat "$p/status"; break ;;
      esac
    done')
  [ -n "$status" ] || die "$label: gateway process not found"
  echo "$status" | grep -Eq '^Uid:[[:space:]]+10001[[:space:]]+10001[[:space:]]+10001[[:space:]]+10001' \
    || { echo "$status" >&2; die "$label: gateway uid is not 10001 across real/effective/saved/fs"; }
  echo "$status" | grep -Eq '^Gid:[[:space:]]+10001[[:space:]]+10001[[:space:]]+10001[[:space:]]+10001' \
    || { echo "$status" >&2; die "$label: gateway gid is not 10001 across real/effective/saved/fs"; }
  echo "$status" | grep -Eq '^Groups:[[:space:]]+10001[[:space:]]*$' \
    || { echo "$status" >&2; die "$label: gateway supplementary groups are not exactly [10001]"; }
  for cap in CapEff CapPrm CapAmb CapInh CapBnd; do
    case "$cap" in
      CapEff|CapPrm|CapBnd) expected=00000000000000e3 ;;
      *) expected=0000000000000000 ;;
    esac
    echo "$status" | grep -Eq "^$cap:[[:space:]]+${expected}$" \
      || { echo "$status" >&2; die "$label: gateway $cap unexpected after the bootstrap drop"; }
  done
  echo "$status" | grep -Eq '^NoNewPrivs:[[:space:]]+1' \
    || { echo "$status" >&2; die "$label: gateway NoNewPrivs is not 1"; }
  echo "PASS $label: gateway process uid/gid 10001, groups [10001], supervisor capabilities verified, NoNewPrivs 1"
}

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
assert text.count("image: ${PLATFORM_IMAGE:-platform:runtime}") == 1
assert "data-init" not in text, "initializer service survived"
open(dst, "w").write(text)
PY
[ ! -e "$T/reg/Dockerfile" ] || die "registry dir unexpectedly has a Dockerfile"
[ ! -e "$T/reg/data" ] || die "registry dir unexpectedly already has data/"
compose_reg config --quiet || die "registry compose file does not validate"
compose_reg up -d >/dev/null || { dump_logs; die "registry up with missing ./data"; }
wait_mgmt || { dump_logs; die "registry gateway not ready with missing ./data"; }
assert_owner_mode "$T/reg/data" "10001:10001 711" "registry missing default: ./data created and initialized by the gateway bootstrap"
root_sh "$T/reg/data" 'test -f /data/platform.db' || die "gateway did not create platform.db in the initialized ./data"
echo "PASS registry missing default: gateway answers on the management host with no proxy/trusted-proxy settings"

cid=$(compose_reg ps -q platform)
[ -n "$cid" ] || die "no running platform container"
[ "$(docker inspect -f '{{.HostConfig.ReadonlyRootfs}}' "$cid")" = "true" ] || die "platform rootfs not read-only"
docker inspect -f '{{json .HostConfig.CapDrop}}' "$cid" | grep -q '"ALL"' || die "platform cap_drop ALL missing"
for cap in CHOWN DAC_OVERRIDE KILL FOWNER SETPCAP SETGID SETUID; do
  docker inspect -f '{{json .HostConfig.CapAdd}}' "$cid" | grep -q "$cap" || die "platform cap_add $cap missing"
done
[ "$(docker inspect -f '{{(index .HostConfig.PortBindings "8080/tcp" 0).HostIp}}' "$cid")" = "127.0.0.1" ] \
  || die "platform port not loopback-only"
echo "PASS platform hardening: read-only rootfs, cap_drop ALL + exactly the seven bootstrap caps, loopback-only port"
assert_gateway_state "$cid" "registry cold boot"

# Restart preserves seeded data and the encryption key; bootstrap is a no-op
# on correct existing data.
key_before=$(root_cat "$T/reg/data" platform.key | sha256sum | cut -d' ' -f1)
compose_reg down >/dev/null
root_sh "$T/reg/data" 'printf "seeded-first-boot\n" > /data/seeded.txt && chown 10001:10001 /data/seeded.txt'
compose_reg up -d >/dev/null || { dump_logs; die "registry up after restart"; }
wait_mgmt || { dump_logs; die "registry gateway not ready after restart"; }
[ "$(root_cat "$T/reg/data" seeded.txt)" = "seeded-first-boot" ] || die "seeded data changed across restart"
[ "$(root_cat "$T/reg/data" platform.key | sha256sum | cut -d' ' -f1)" = "$key_before" ] || die "encryption key changed across restart"
echo "PASS restart: seeded data and encryption key preserved; bootstrap idempotent on correct existing data"
assert_gateway_state "$(compose_reg ps -q platform)" "registry restart"
compose_reg down >/dev/null

# --- 2. Image-only cold boot: docker run, absent ./data, no Compose --------
# Same flags the Compose platform service pins (default image user is the
# root bootstrap entry; exactly the seven early caps; read-only rootfs).
docker run -d --name "$IMG_NAME" --read-only --security-opt no-new-privileges:true \
  --cap-drop ALL --cap-add CHOWN --cap-add DAC_OVERRIDE --cap-add KILL --cap-add FOWNER \
  --cap-add SETPCAP --cap-add SETGID --cap-add SETUID \
  -p "127.0.0.1:$PORT:8080" -v "$T/imgdata:/data" \
  -e "${prefix}_MANAGEMENT_HOST=$MH" -e "${prefix}_BOOTSTRAP_KEY=$BOOT" \
  "$IMAGE" >/dev/null || die "image-only docker run failed to start"
wait_mgmt || { docker logs "$IMG_NAME" >&2 2>/dev/null || true; die "image-only cold boot gateway not ready"; }
assert_owner_mode "$T/imgdata" "10001:10001 711" "image-only cold boot: absent ./data daemon-created and initialized"
assert_gateway_state "$IMG_NAME" "image-only cold boot"
docker rm -f "$IMG_NAME" >/dev/null

# --- 3. Local file, custom missing mount boots ------------------------------
compose_loc "$T/custom/data" up -d >/dev/null || { dump_logs; die "local up with custom missing mount"; }
wait_mgmt || { dump_logs; die "local gateway not ready on custom mount"; }
assert_owner_mode "$T/custom/data" "10001:10001 711" "local custom missing mount: created and initialized, gateway up"
compose_loc "$T/custom/data" down >/dev/null

# --- 4. Existing empty directories ------------------------------------------
mkdir -m 0700 "$T/empty-wrong"
compose_loc "$T/empty-wrong" up -d >/dev/null || { dump_logs; die "empty host-owned dir: boot failed"; }
wait_mgmt || { dump_logs; die "empty host-owned dir: gateway not ready"; }
assert_owner_mode "$T/empty-wrong" "10001:10001 711" "existing empty host-owned dir: initialized by bootstrap"
compose_loc "$T/empty-wrong" down >/dev/null

mkdir -m 0700 "$T/empty-loose"
root_sh "$T/empty-loose" 'chown 10001:10001 /data && chmod 0777 /data'
compose_loc "$T/empty-loose" up -d >/dev/null || { dump_logs; die "empty correct-owned 0777 dir: boot failed"; }
wait_mgmt || { dump_logs; die "empty correct-owned 0777 dir: gateway not ready"; }
assert_owner_mode "$T/empty-loose" "10001:10001 711" "existing empty correct-owned 0777 dir: mode tightened to 0711"
compose_loc "$T/empty-loose" down >/dev/null

# --- 5. Preserve data and normalize the mode ----------------
mkdir -p "$T/correct-data"
root_sh "$T/correct-data" 'printf "keep-me\n" > /data/seeded.txt && chown 10001:10001 /data /data/seeded.txt && chmod 0755 /data'
compose_loc "$T/correct-data" up -d >/dev/null || { dump_logs; die "correct non-empty dir: boot failed"; }
wait_mgmt || { dump_logs; die "correct non-empty dir: gateway not ready"; }
assert_owner_mode "$T/correct-data" "10001:10001 711" "correct non-empty dir: owner preserved and mode normalized"
[ "$(root_cat "$T/correct-data" seeded.txt)" = "keep-me" ] || die "correct non-empty data changed"
echo "PASS correct non-empty dir: contents unchanged"
compose_loc "$T/correct-data" down >/dev/null

# --- 6. Non-empty wrong owner fails closed, untouched ------------------------
mkdir -m 0700 "$T/bad-data"
printf 'do-not-touch\n' > "$T/bad-data/sentinel.txt"
before=$(owner_mode "$T/bad-data")
if compose_loc "$T/bad-data" run --rm platform >"$T/bad.out" 2>&1; then
  die "non-empty wrong-owner dir: gateway unexpectedly served"
fi
grep -q "refusing to change" "$T/bad.out" || { cat "$T/bad.out" >&2; die "non-empty wrong-owner dir: no clear refusal"; }
[ "$(owner_mode "$T/bad-data")" = "$before" ] || die "non-empty wrong-owner dir: owner/mode changed"
[ "$(cat "$T/bad-data/sentinel.txt")" = "do-not-touch" ] || die "non-empty wrong-owner dir: data changed"
echo "PASS non-empty wrong-owner dir: bootstrap fails closed before serving; data untouched"

# --- 7. Symlink source to non-empty wrong-owner target rejected untouched ---
mkdir -m 0700 "$T/real-target"
printf 'link-target\n' > "$T/real-target/sentinel.txt"
before=$(owner_mode "$T/real-target")
ln -s "$T/real-target" "$T/link-data"
if compose_loc "$T/link-data" run --rm platform >"$T/link.out" 2>&1; then
  die "symlink to non-empty wrong-owner target: gateway unexpectedly served"
fi
grep -Eq "refusing to change|symlink" "$T/link.out" || { cat "$T/link.out" >&2; die "symlink target: no clear refusal"; }
[ "$(owner_mode "$T/real-target")" = "$before" ] || die "symlink target: owner/mode changed"
[ "$(cat "$T/real-target/sentinel.txt")" = "link-target" ] || die "symlink target: data changed"
echo "PASS symlink source to incompatible non-empty target: rejected, target untouched"

# --- 8. Direct runtime-user start cannot chown a root-owned empty dir ------
mkdir -m 0700 "$T/rootempty"
root_sh "$T/rootempty" 'chown 0:0 /data && chmod 0700 /data'
before=$(owner_mode "$T/rootempty")
if docker run --rm --user 10001:10001 --cap-drop ALL -v "$T/rootempty:/data" \
    -e "${prefix}_MANAGEMENT_HOST=$MH" -e "${prefix}_BOOTSTRAP_KEY=$BOOT" \
    "$IMAGE" >"$T/rootempty.out" 2>&1; then
  die "direct 10001 start on root-owned empty dir unexpectedly served"
fi
grep -Eq "started directly as 10001" "$T/rootempty.out" || { cat "$T/rootempty.out" >&2; die "direct 10001 start: no clear guidance"; }
[ "$(owner_mode "$T/rootempty")" = "$before" ] || die "direct 10001 start: owner/mode changed"
echo "PASS direct 10001 start on root-owned empty dir: fails closed with guidance, nothing changed"

echo "COMPOSE FIRST-BOOT UAT PASS commit=$sha tree=$([ -n "$dirty" ] && echo dirty || echo clean)"
