#!/usr/bin/env bash
# Turn a directory holding the six CLI binaries into release assets: pinned installers,
# checksums and licences. Usage: scripts/package-cli.sh <dir>  (CARGO overrides `cargo`).
set -euo pipefail
cd "$(dirname "$0")/.."
out=$1
version=$(grep -m1 '^version = ' cli/Cargo.toml | cut -d'"' -f2)
names=(linux-amd64 linux-arm64 macos-amd64 macos-arm64 windows-amd64 windows-arm64)

subst=(-e "s/@VERSION@/$version/g")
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
