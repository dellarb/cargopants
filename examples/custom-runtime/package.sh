#!/usr/bin/env bash
# Build, preflight and package a PocketBase Go app as a custom release.
# Usage: package.sh <app dir> <release version> [amd64|arm64]
#
# <app dir> is your Go module. Its manifest.json (optional), pb_hooks,
# pb_migrations and pb_public go into the release. MAIN_PKG picks the main
# package (default "."); GOFLAGS works as usual, e.g. GOFLAGS=-tags=no_self_update.
# Writes <app dir>/release-<version>-<arch>.zip. Needs go, python3 and curl.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
[ $# -ge 2 ] || { sed -n '2,9p' "$0" >&2; exit 2; }
app=$(cd "$1" && pwd)
version=$2
arch=${3:-$(cd "$app" && go env GOHOSTARCH)}
[[ $arch == amd64 || $arch == arm64 ]] || { echo "architecture must be amd64 or arm64" >&2; exit 2; }
die() { echo "package: $*" >&2; exit 1; }

cd "$app"
module=ganigeorgiev.com/pocketbase/pocketbase
pb=$(go list -m -f '{{if .Replace}}replaced{{else}}{{.Version}}{{end}}' "$module") || die "go.mod does not require $module"
[ "$pb" != replaced ] || die "go.mod replaces $module; custom releases need the upstream module"
pb=${pb#v}
lock="$here/../../pocketbase.lock"
if [ -f "$lock" ] && ! grep -q "\"$pb\"" "$lock"; then
  die "PocketBase $pb is not a supported runtime (see pocketbase.lock); run: go get $module@v<supported version>"
fi

tmp=$(mktemp -d)
pid=
cleanup() {
  [ -z "$pid" ] || { kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; }
  rm -rf "$tmp"
}
trap cleanup EXIT
stage="$tmp/release"
mkdir -p "$stage/pb_runtime"
for dir in pb_hooks pb_migrations pb_public; do
  [ ! -d "$dir" ] || cp -R "$dir" "$stage/$dir"
done
bin="$stage/pb_runtime/pocketbase"
CGO_ENABLED=0 GOOS=linux GOARCH="$arch" go build -trimpath -buildvcs=false -ldflags="-s -w" -o "$bin" "${MAIN_PKG:-.}"

# Preflight: what activation does, with the platform's flags and no app variables.
if [ "$(uname -s)" = Linux ] && [ "$arch" = "$(go env GOHOSTARCH)" ]; then
  mkdir -p "$tmp/hooks" "$tmp/public" "$tmp/migrations" "$tmp/data" "$tmp/work"
  [ ! -d pb_migrations ] || cp -R pb_migrations/. "$tmp/migrations/"
  echo 'routerAdd("GET", "/api/preflight", (e) => e.string(200, "ok"))' >"$tmp/hooks/preflight.pb.js"
  flags=(--dir="$tmp/data" --hooksDir="$tmp/hooks" --migrationsDir="$tmp/migrations"
    --hooksWatch=false --automigrate=false --encryptionEnv=PREFLIGHT_KEY)
  clean=(env -i HOME="$tmp/work" TMPDIR="$tmp/work" PREFLIGHT_KEY=0123456789abcdef0123456789abcdef)
  cd "$tmp/work"
  "${clean[@]}" "$bin" migrate up "${flags[@]}" >"$tmp/log" 2>&1 ||
    { cat "$tmp/log" >&2; die "preflight: 'migrate up' failed with the platform's flags"; }
  [ -f "$tmp/data/data.db" ] || die "preflight: the app ignored --dir"
  port=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')
  "${clean[@]}" "$bin" serve --http="127.0.0.1:$port" --publicDir="$tmp/public" "${flags[@]}" >"$tmp/log" 2>&1 &
  pid=$!
  ok=
  for _ in $(seq 75); do
    kill -0 "$pid" 2>/dev/null || break
    curl -fs "http://127.0.0.1:$port/api/health" >/dev/null && { ok=1; break; }
    sleep 0.2
  done
  [ -n "$ok" ] || { cat "$tmp/log" >&2; die "preflight: 'serve' did not answer /api/health"; }
  [ "$(curl -fs "http://127.0.0.1:$port/api/preflight")" = ok ] ||
    die "preflight: JS hooks did not load; register jsvm with the --hooksDir flag (see runtime.go)"
  kill "$pid"
  wait "$pid" 2>/dev/null || true
  pid=
  cd "$app"
  echo "preflight passed"
else
  echo "preflight skipped: this machine cannot run a linux/$arch binary" >&2
fi

python3 -I - "$app/manifest.json" "$stage" "$version" "$pb" "$arch" <<'PY'
import hashlib, json, pathlib, sys
base, stage, version, pb, arch = sys.argv[1:]
base, stage = pathlib.Path(base), pathlib.Path(stage)
manifest = json.loads(base.read_text()) if base.exists() else {}
digest = hashlib.sha256((stage / "pb_runtime/pocketbase").read_bytes()).hexdigest()
manifest.update(version=version, pocketbase=pb,
                runtime={"kind": "custom", "architecture": arch, "sha256": digest})
(stage / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
PY
"$here/../package-release.sh" "$app/release-$version-$arch.zip" "$stage"
