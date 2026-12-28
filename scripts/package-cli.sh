#!/usr/bin/env bash
# Turn a directory holding the six CLI binaries into release assets: pinned installers,
# checksums and licences. Usage: scripts/package-cli.sh <tag> <dir>  (CARGO overrides `cargo`).
# <tag> is the release tag (e.g. v0.1.0); the installers download from that release, and its core
# must equal the version in cli/Cargo.toml.
set -euo pipefail
cd "$(dirname "$0")/.."
tag=$1
out=$2
version=${tag#v}; version=${version%%-*}
cli_version=$(grep -m1 '^version = ' cli/Cargo.toml | cut -d'"' -f2)
if [ "$version" != "$cli_version" ]; then
  echo "package-cli: tag core $version does not match cli/Cargo.toml version $cli_version" >&2
  exit 1
fi
names=(linux-amd64 linux-arm64 macos-amd64 macos-arm64 windows-amd64 windows-arm64)

# Reject a tag carrying characters sed or the installers would misread.
case $tag in *[!A-Za-z0-9.-]*) echo "package-cli: invalid tag '$tag'" >&2; exit 1 ;; esac
subst=(-e "s|@TAG@|$tag|g" -e "s|@VERSION@|$version|g")
assets=()
for name in "${names[@]}"; do
  asset="cargopants-$name"
  case $name in windows-*) asset+=.exe ;; esac
  sum=$(sha256sum "$out/$asset" | cut -d' ' -f1)
  subst+=(-e "s/@SHA_$name@/$sum/g")
  assets+=("$asset")
done
sed "${subst[@]}" scripts/cli/install.sh >"$out/install.sh"
sed "${subst[@]}" scripts/cli/install.ps1 >"$out/install.ps1"
cp LICENSE "$out/LICENSE"
${CARGO:-cargo} metadata --locked --format-version 1 --manifest-path cli/Cargo.toml |
  python3 -I scripts/cli_licenses.py >"$out/THIRD_PARTY_LICENSES.txt"
(cd "$out" && sha256sum "${assets[@]}" install.sh install.ps1 LICENSE THIRD_PARTY_LICENSES.txt >SHA256SUMS)
