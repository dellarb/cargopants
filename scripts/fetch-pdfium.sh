#!/usr/bin/env bash
# Download the PDFium library bundled with the PDF Reader add-on (pdfium.lock) for this
# architecture into build/<arch>/pdfium/{libpdfium.so,LICENSE,licenses/}, verifying the SHA-256
# from the lock. Fails on any mismatch. Nothing else is ever fetched.
# Usage: scripts/fetch-pdfium.sh [amd64|arm64]   (default: host arch)
set -euo pipefail
cd "$(dirname "$0")/.."
case "${1:-$(uname -m)}" in
  x86_64|amd64) arch=amd64 ;;
  aarch64|arm64) arch=arm64 ;;
  *) echo "unsupported architecture" >&2; exit 1 ;;
esac
lock() { python3 -I -c 'import json,sys;d=json.load(open("pdfium.lock"))
k=sys.argv[1]
if k=="version": print(d["version"])
elif k=="url": print(d["url"])
else: print(d["archs"][sys.argv[2]][k])' "$@"; }
digest=$(lock sha256 "$arch")
asset=$(lock asset "$arch")
version=$(lock version)
out="build/$arch/pdfium"
if [ -f "$out/libpdfium.so" ] && [ -f "$out/.sha256" ] && [ "$(cat "$out/.sha256")" = "$digest" ]; then
  echo "pdfium $version ($arch) already present"; exit 0
fi
url=$(lock url | sed "s|{version}|$version|; s|{asset}|$asset|")
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
curl --fail --silent --show-error --location --retry 3 "$url" -o "$tmp/pdfium.tgz"
echo "$digest  $tmp/pdfium.tgz" | sha256sum -c -
rm -rf "$out"; mkdir -p "$out/licenses"
tar -xzf "$tmp/pdfium.tgz" -C "$tmp" lib/libpdfium.so LICENSE licenses
install -m 0755 "$tmp/lib/libpdfium.so" "$out/libpdfium.so"
install -m 0644 "$tmp/LICENSE" "$out/LICENSE"
cp -r "$tmp/licenses/." "$out/licenses/"
echo "$digest" > "$out/.sha256"
echo "pdfium $version ($arch) verified"
