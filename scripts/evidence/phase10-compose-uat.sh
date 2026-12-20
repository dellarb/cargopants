#!/usr/bin/env bash
# Bounded disposable Compose UAT on native AMD64.
# Synthetic data only; the bootstrap value stays in a temp env file and is
# never printed. Follows the documented flows in examples/curl-workflow.sh.
#
# Talks to the gateway's plain-HTTP port DIRECTLY: no reverse proxy is in front
# in this script. Proxy coverage lives in scripts/browser-test.sh (stock Caddy
# HTTPS lane, and the trusted-proxy client-IP lane). Nginx Proxy Manager is not
# exercised anywhere.
#
# Writes .scratch/evidence/compose-uat-<sha>[-dirty].txt (override: EVIDENCE_OUT):
# the exact commit, tree state, host versions and every PASS line.
set -euo pipefail
cd "$(dirname "$0")/../.."
sha=$(git rev-parse HEAD)
dirty=""; [ -z "$(git status --porcelain)" ] || dirty="-dirty"
EVIDENCE_OUT="${EVIDENCE_OUT:-$PWD/.scratch/evidence/compose-uat-${sha}${dirty}.txt}"
mkdir -p "$(dirname "$EVIDENCE_OUT")"
exec > >(tee "$EVIDENCE_OUT") 2>&1
echo "commit=$sha tree=$([ -n "$dirty" ] && echo dirty || echo clean) date=$(date -u +%FT%TZ)"
echo "host=$(uname -srm) docker=$(docker version --format '{{.Server.Version}}' 2>/dev/null) compose=$(docker compose version --short 2>/dev/null)"
T=$(mktemp -d /tmp/p10-uat.XXXXXX)
PORT=18099
MH="manage.example.test"
API="http://127.0.0.1:$PORT"
DATA="$T/data"
compose() { PLATFORM_DATA_PATH="$DATA" PLATFORM_ENV_FILE="$T/platform.env" PLATFORM_HTTP_PORT=$PORT \
  docker compose -p p10uat "$@"; }
cleanup() {
  compose down >/dev/null 2>&1 || true
  docker run --rm --user root -v "$T:/t" --entrypoint /bin/sh caddy:2-alpine -c 'rm -rf /t' >/dev/null 2>&1 || true
  rm -rf "$T" 2>/dev/null || true
}
trap cleanup EXIT
die() { echo "FAIL: $*"; compose logs --tail 30 >&2 || true; exit 1; }
code() { curl -s -o /dev/null -w '%{http_code}' "$@"; }
api() { # api METHOD PATH [BODY]
  local m=$1 p=$2 b=${3:-}
  if [ -n "$b" ]; then
    curl -s -o /dev/null -w '%{http_code}' -X "$m" -H "Authorization: Bearer $BOOT" -H "Host: $MH" \
      -H "Content-Type: application/json" -d "$b" "$API$p"
  else
    curl -s -o /dev/null -w '%{http_code}' -X "$m" -H "Authorization: Bearer $BOOT" -H "Host: $MH" "$API$p"
  fi
}
wait_mgmt() {
  for _ in $(seq 1 60); do [ "$(code -H "Host: $MH" "$API/api/v1/info")" = 200 ] && return 0; sleep 1; done
  return 1
}

# Start with the same missing bind source as a new installation.
# The optional env file may be absent while discovering the prefix.
compose build >/dev/null 2>&1
prefix=$(compose run --rm --no-deps --entrypoint /usr/local/bin/gateway platform names \
  | sed -n 's/^ENV_PREFIX=//p')
[ -n "$prefix" ] || die "no ENV_PREFIX from gateway names"
BOOT=$(openssl rand -hex 32)
(umask 077; printf '%s_MANAGEMENT_HOST=%s\n%s_BOOTSTRAP_KEY=%s\n' \
  "$prefix" "$MH" "$prefix" "$BOOT" > "$T/platform.env")
compose up -d >/dev/null
wait_mgmt || die "gateway not ready"
echo "PASS up: /api/v1/info 200 on the plain HTTP normal port with no proxy/trusted-proxy settings (direct, no proxy in front)"

# 1. Documented agent flow: app -> variables -> release -> activation.
[ "$(api PATCH /api/v1/host/settings '{"base_domain":"apps.example.test"}')" = 200 ] || die "host settings"
[ "$(api POST /api/v1/apps '{"id":"uat","hostnames":["uat.example.test"],"superuser":{"email":"admin@example.test","password":"uat-synthetic-password-123"}}')" = 201 ] || die "create app"
DEPLOY=$(curl -fsS -H "Authorization: Bearer $BOOT" -H "Host: $MH" -H "Content-Type: application/json" \
  -d '{"name":"uat deploy","scope":{"type":"app","app":"uat","permissions":{"upload_releases":true,"deploy":true}}}' \
  "$API/api/v1/keys" | python3 -I -c 'import json,sys; print(json.load(sys.stdin)["token"])')
[ "$(BOOT="$DEPLOY" api PATCH /api/v1/apps/uat/variables '{"variables":{"EXAMPLE_GREETING":{"value":"uat-hello"},"UAT_SECRET":{"value":"uat-secret-marker-xyz","secret":true}}}')" = 200 ] || die "variables"
examples/package-release.sh "$T/release.zip" >/dev/null
up=$(curl -s -o /dev/null -w '%{http_code}' -X POST -H "Authorization: Bearer $DEPLOY" -H "Host: $MH" \
  -H "Content-Type: application/zip" --data-binary "@$T/release.zip" "$API/api/v1/apps/uat/releases")
[ "$up" = 201 ] || die "upload release ($up)"
act=$(curl -s -o /dev/null -w '%{http_code}' -X PUT -H "Authorization: Bearer $DEPLOY" -H "Host: $MH" \
  -H "Content-Type: application/json" -d '{"version":"1.0.0"}' "$API/api/v1/apps/uat/active")
[ "$act" = 200 ] || die "activate release ($act)"
echo "PASS onboarding: app, scoped deploy key, write-only secret, release upload and activation via documented API"

# 2. App hostname through the gateway serves the active release.
ok=0
for _ in $(seq 1 30); do
  body=$(curl -s -H "Host: uat.example.test" "$API/api/hello") && \
    printf '%s' "$body" | grep -q 'uat-hello' && { ok=1; break; }
  sleep 1
done
[ "$ok" = 1 ] || die "app hostname did not serve /api/hello"
echo "PASS app hostname: /api/hello served the release through the gateway"

# 3. Persistence across container recreation.
compose up -d --force-recreate >/dev/null
wait_mgmt || die "gateway not ready after recreate"
[ "$(api GET /api/v1/apps/uat)" = 200 ] || die "app missing after recreate"
curl -s -H "Host: uat.example.test" "$API/api/hello" | grep -q 'uat-hello' || die "app not serving after recreate"
echo "PASS recreate: app, release and data persist across container recreation"

# 4. Portable backup of the app, downloaded, then imported as a second app (synthetic, D80).
bak=$(curl -s -H "Authorization: Bearer $BOOT" -H "Host: $MH" -H "Content-Type: application/json" \
  -d '{"variables":true,"data":true}' "$API/api/v1/apps/uat/backups")
bid=$(printf '%s' "$bak" | python3 -I -c 'import json,sys; print(json.load(sys.stdin)["id"])')
[ -n "$bid" ] || die "create backup: $bak"
dl=$(curl -s -o "$T/uat.zip" -w '%{http_code}' -H "Authorization: Bearer $BOOT" -H "Host: $MH" \
  "$API/api/v1/apps/uat/backups/$bid/download")
[ "$dl" = 200 ] || die "download backup ($dl)"
python3 - "$T/uat.zip" "$T/body.multipart" <<'PY'
# D80: the full backup already contains its original PocketBase accounts.
import json, sys
blob = open(sys.argv[1], "rb").read()
b = "local-uat-boundary"
opts = {"id": "uat2", "hostnames": ["uat2.example.test"]}
parts = [f'--{b}\r\nContent-Disposition: form-data; name="archive"; filename="app.zip"\r\n'
         'Content-Type: application/zip\r\n\r\n'.encode(), blob,
         f'\r\n--{b}\r\nContent-Disposition: form-data; name="options"\r\n'
         'Content-Type: application/json\r\n\r\n'.encode(), json.dumps(opts).encode(),
         f"\r\n--{b}--\r\n".encode()]
open(sys.argv[2], "wb").write(b"".join(parts))
PY
imp=$(curl -s -o /dev/null -w '%{http_code}' -X POST -H "Authorization: Bearer $BOOT" -H "Host: $MH" \
  -H "Content-Type: multipart/form-data; boundary=local-uat-boundary" \
  --data-binary "@$T/body.multipart" "$API/api/v1/imports")
[ "$imp" = 201 ] || die "import ($imp)"
[ "$(api PUT /api/v1/apps/uat2/active '{"version":"1.0.0"}')" = 200 ] || die "activate imported app"
ok=0
for _ in $(seq 1 30); do
  curl -s -H "Host: uat2.example.test" "$API/api/hello" | grep -q 'uat-hello' && { ok=1; break; }
  sleep 1
done
[ "$ok" = 1 ] || die "imported app did not serve"
echo "PASS backup/import: portable ZIP downloaded, imported as a second app that serves on its own hostname"

# 5. Failed start rolls back (negative path) on the imported app. Each response is
#    checked against the documented contract: a normal upload is 201 (the archive is
#    valid; only starting it fails), the activation answers 422 activation_failed
#    with outcome "reverted", and the previous release stays active and serving.
mkdir -p "$T/bad/pb_hooks"
printf '{"version":"2.0.0","pocketbase":"0.43.1"}\n' > "$T/bad/manifest.json"
printf 'this is not javascript(\n' > "$T/bad/pb_hooks/broken.pb.js"
(cd "$T/bad" && python3 -c '
import zipfile, pathlib
with zipfile.ZipFile(pathlib.Path("..")/"bad.zip","w") as z:
    for p in sorted(pathlib.Path(".").rglob("*")):
        if p.is_file(): z.write(p, p.as_posix())')
badup=$(curl -s -o /dev/null -w '%{http_code}' -X POST -H "Authorization: Bearer $BOOT" -H "Host: $MH" \
  -H "Content-Type: application/zip" --data-binary "@$T/bad.zip" "$API/api/v1/apps/uat2/releases")
[ "$badup" = 201 ] || die "upload of the (valid-archive) broken release answered $badup, expected 201"
bad=$(curl -s -o "$T/bad.json" -w '%{http_code}' -X PUT -H "Authorization: Bearer $BOOT" -H "Host: $MH" \
  -H "Content-Type: application/json" -d '{"version":"2.0.0"}' "$API/api/v1/apps/uat2/active")
[ "$bad" = 422 ] || die "failed activation answered $bad, expected 422"
python3 -I - "$T/bad.json" <<'PY' || die "failed activation body is not activation_failed/reverted"
import json, sys
e = json.load(open(sys.argv[1]))["error"]
assert e["code"] == "activation_failed", e["code"]
assert e["details"]["outcome"] == "reverted", e["details"]["outcome"]
PY
[ "$(curl -s -o "$T/active.json" -w '%{http_code}' -H "Authorization: Bearer $BOOT" -H "Host: $MH" "$API/api/v1/apps/uat2/active")" = 200 ] || die "GET active"
python3 -I - "$T/active.json" <<'PY' || die "active version is not the previous release"
import json, sys
d = json.load(open(sys.argv[1]))
assert d.get("active_version", d.get("version")) == "1.0.0", d
PY
# The app must serve the previous release again. A single first read straight after the
# rollback can land while the reverted worker is still coming up, so allow a short bounded
# wait and record when that happened rather than hiding it.
after=""; first_len=""
for i in $(seq 1 30); do
  after=$(curl -s -H "Host: uat2.example.test" "$API/api/hello" || true)
  [ "$i" = 1 ] && first_len=${#after} && first_body=$after
  printf '%s' "$after" | grep -q 'uat-hello' && break
  sleep 1
done
printf '%s' "$after" | grep -q 'uat-hello' || die "failed activation did not revert (http=$bad)"
[ "$i" = 1 ] || echo "NOTE: first read after rollback was not the previous release (len=$first_len body=$first_body); served it after $i tries"
echo "PASS negative path: upload 201, activation 422 activation_failed/reverted; 1.0.0 stays active and served"

# 6. Native secrets absent from the platform DB rows that are text-scannable.
docker run --rm --network none --user root -v "$DATA:/data:ro" --entrypoint /bin/sh caddy:2-alpine -ec '
  test -s /data/platform.db
  for marker in uat-secret-marker-xyz uat-synthetic-password-123; do
    grep -qF "$marker" /data/platform.db && exit 1 || test "$?" = 1
  done
' || die "secret marker found or platform DB unreadable"
echo "PASS secrets: synthetic secret and superuser password absent from platform.db"
# 7. Restore the stopped host into an empty directory with no bootstrap key.
compose down >/dev/null
mkdir "$T/recovered"
docker run --rm --network none --user root -v "$T:/t" --entrypoint /bin/sh caddy:2-alpine -ec '
  cd /t
  tar -cpf host.tar data
  tar -C recovered -xpf host.tar
'
DATA="$T/recovered/data"
printf '%s_MANAGEMENT_HOST=%s\n' "$prefix" "$MH" > "$T/platform.env"
compose up -d >/dev/null
wait_mgmt || die "restored gateway not ready"
[ "$(api GET /api/v1/apps/uat)" = 200 ] || die "original host key or app missing after restore"
[ "$(BOOT="$DEPLOY" api GET /api/v1/apps/uat)" = 200 ] || die "scoped key missing after restore"
curl -fsS -H "Host: uat.example.test" "$API/api/hello" | grep -q 'uat-hello' || die "restored release or variables missing"
curl -fsS -H "Authorization: Bearer $BOOT" -H "Host: $MH" \
  "$API/api/v1/apps/uat/backups/$bid/download" -o "$T/restored.zip"
cmp "$T/uat.zip" "$T/restored.zip" || die "restored backup differs"
echo "PASS recovery: fresh mount restored keys, app hostname, release, variables and backup"
echo "COMPOSE UAT PASS commit=$sha tree=$([ -n "$dirty" ] && echo dirty || echo clean)"
