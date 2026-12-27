#!/usr/bin/env bash
# Download every PocketBase runtime in the catalogue (pocketbase.lock) for this architecture
# into build/<arch>/runtimes/<version>/pocketbase, verifying each SHA-256 from the lock.
# The project's mirror is tried first, the official location as fallback (D138); fails when
# neither gives a matching zip. Nothing else is ever fetched: the lock is the whole catalogue (D84).
# For catalogue validation and the test image only (D137): the runtime image ships no
# PocketBase. The `test` build reuses a verified copy from build/<arch>/runtimes/.
# Usage: scripts/fetch-pocketbase.sh [amd64|arm64]   (default: host arch)
set -euo pipefail
cd "$(dirname "$0")/.."
case "${1:-$(uname -m)}" in
  x86_64|amd64) arch=amd64 ;;
  aarch64|arm64) arch=arm64 ;;
  *) echo "unsupported architecture" >&2; exit 1 ;;
esac
lock() { python3 -I -c 'import json,sys;d=json.load(open("pocketbase.lock"))
if sys.argv[1] in ("url","mirror"): print(d[sys.argv[1]])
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
  out="$root/$version"
  if [ -x "$out/pocketbase" ] && [ -f "$out/.sha256" ] && [ "$(cat "$out/.sha256")" = "$digest" ]; then
    echo "pocketbase $version ($arch) already present"; continue
  fi
  mkdir -p "$out" build/zips
  # The verified zip is kept: it is what scripts/publish-runtimes.sh publishes to the mirror.
  zip="build/zips/pocketbase_${version}_linux_${arch}.zip"
  if ! echo "$digest  $zip" | sha256sum -c --status 2>/dev/null; then
    got=
    for source in mirror url; do
      url=$(lock "$source" | sed "s/{version}/$version/g; s/{arch}/$arch/g")
      if curl --fail --silent --show-error --location --retry 3 "$url" -o "$zip.part" \
        && echo "$digest  $zip.part" | sha256sum -c --status; then
        mv "$zip.part" "$zip"; got=1; break
      fi
      echo "pocketbase $version ($arch): no verified download from $url" >&2
      rm -f "$zip.part"
    done
    # D145: an older release the official host no longer serves is archived on GitHub.
    archive=$(python3 -I -c 'import json,sys;print(json.load(open("pocketbase.lock")).get("archives",{}).get(sys.argv[1],""))' "$version")
    if [ -z "$got" ] && [ -n "$archive" ]; then
      url=$(echo "$archive" | sed "s/{version}/$version/g; s/{arch}/$arch/g")
      if curl --fail --silent --show-error --location --retry 3 "$url" -o "$zip.part" \
        && echo "$digest  $zip.part" | sha256sum -c --status; then
        mv "$zip.part" "$zip"; got=1
      else
        echo "pocketbase $version ($arch): no verified download from $url" >&2
        rm -f "$zip.part"
      fi
    fi
    [ -n "$got" ] || { echo "pocketbase $version ($arch): every location failed" >&2; exit 1; }
  fi
  python3 -I -c 'import sys,zipfile;open(sys.argv[2],"wb").write(zipfile.ZipFile(sys.argv[1]).read("pocketbase"))' "$zip" "$out/pocketbase"
  chmod 0755 "$out/pocketbase"
  echo "$digest" > "$out/.sha256"
  echo "pocketbase $version ($arch) verified"
done
