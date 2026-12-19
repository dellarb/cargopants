#!/usr/bin/env bash
# Download every PocketBase runtime in the catalogue (pocketbase.lock) for this architecture
# into build/<arch>/runtimes/<version>/pocketbase, verifying each SHA-256 from the lock.
# Fails on any mismatch. Nothing else is ever fetched: the lock is the whole catalogue (D84).
# Optional: the image build (Dockerfile `runtimes` stage) reuses a verified copy from
# build/<arch>/runtimes/ and downloads only what is missing, so run this beforehand for an
# offline build or to pre-warm.
# Usage: scripts/fetch-pocketbase.sh [amd64|arm64]   (default: host arch)
set -euo pipefail
cd "$(dirname "$0")/.."
case "${1:-$(uname -m)}" in
  x86_64|amd64) arch=amd64 ;;
  aarch64|arm64) arch=arm64 ;;
  *) echo "unsupported architecture" >&2; exit 1 ;;
esac
lock() { python3 -I -c 'import json,sys;d=json.load(open("pocketbase.lock"))
if sys.argv[1]=="url": print(d["url"])
elif sys.argv[1]=="versions": print("\n".join(d["versions"]))
else: print(d["versions"][sys.argv[2]][sys.argv[3]])' "$@"; }
root="build/$arch/runtimes"
mkdir -p "$root"
# A version dropped from the catalogue is dropped from the image build context too.
for have in "$root"/*/; do
  [ -d "$have" ] || continue
  lock versions | grep -qxF "$(basename "$have")" || rm -rf "$have"
done
for version in $(lock versions); do
  digest=$(lock sha "$version" "$arch")
  url=$(lock url | sed "s/{version}/$version/g; s/{arch}/$arch/g")
  out="$root/$version"
  if [ -x "$out/pocketbase" ] && [ -f "$out/.sha256" ] && [ "$(cat "$out/.sha256")" = "$digest" ]; then
    echo "pocketbase $version ($arch) already present"; continue
  fi
  mkdir -p "$out"
  tmp=$(mktemp -d)
  curl --fail --silent --show-error --location --retry 3 "$url" -o "$tmp/pb.zip"
  echo "$digest  $tmp/pb.zip" | sha256sum -c -
  python3 -I -c 'import sys,zipfile;open(sys.argv[2],"wb").write(zipfile.ZipFile(sys.argv[1]).read("pocketbase"))' "$tmp/pb.zip" "$out/pocketbase"
  rm -rf "$tmp"
  chmod 0755 "$out/pocketbase"
  echo "$digest" > "$out/.sha256"
  echo "pocketbase $version ($arch) verified"
done
