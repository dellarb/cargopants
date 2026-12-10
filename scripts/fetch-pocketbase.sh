#!/usr/bin/env bash
# Download the pinned PocketBase for this architecture into build/pocketbase,
# verifying the SHA-256 from pocketbase.lock. Fails on any mismatch.
# Usage: scripts/fetch-pocketbase.sh [amd64|arm64]   (default: host arch)
set -euo pipefail
cd "$(dirname "$0")/.."
case "${1:-$(uname -m)}" in
  x86_64|amd64) arch=amd64 ;;
  aarch64|arm64) arch=arm64 ;;
  *) echo "unsupported architecture" >&2; exit 1 ;;
esac
field() { python3 -I -c 'import json,sys;d=json.load(open("pocketbase.lock"));k=sys.argv[1];print(d["sha256"][sys.argv[2]] if k=="sha" else d[k])' "$@"; }
version=$(field version)
digest=$(field sha "$arch")
url=$(field url | sed "s/{version}/$version/g; s/{arch}/$arch/g")
out="build/$arch"
if [ -x "$out/pocketbase" ] && [ -f "$out/.sha256" ] && [ "$(cat "$out/.sha256")" = "$digest" ]; then
  echo "pocketbase $version ($arch) already present"; exit 0
fi
mkdir -p "$out"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
curl --fail --silent --show-error --location --retry 3 "$url" -o "$tmp/pb.zip"
echo "$digest  $tmp/pb.zip" | sha256sum -c -
python3 -I -c 'import sys,zipfile;open(sys.argv[2],"wb").write(zipfile.ZipFile(sys.argv[1]).read("pocketbase"))' "$tmp/pb.zip" "$out/pocketbase"
chmod 0755 "$out/pocketbase"
echo "$digest" > "$out/.sha256"
echo "pocketbase $version ($arch) verified"
