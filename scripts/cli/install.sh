#!/bin/sh
# Install the Cargo Pants CLI for the current user (Linux and macOS).
# A template: scripts/package-cli.sh fills in the release tag, version and checksums of one release.
set -eu

main() {
  version='@VERSION@'
  # A mirror or downloaded copy is safe to use: the checksums below still apply.
  base="${CARGOPANTS_BASE_URL:-https://github.com/dellarb/cargopants/releases/download/@TAG@}"
  dir="${CARGOPANTS_INSTALL_DIR:-${HOME:?HOME is not set}/.local/bin}"

  case "$(uname -s)" in
    Linux) os=linux ;;
    Darwin) os=macos ;;
    *) fail "unsupported system $(uname -s). On Windows use install.ps1." ;;
  esac
  case "$(uname -m)" in
    x86_64 | amd64) arch=amd64 ;;
    aarch64 | arm64) arch=arm64 ;;
    *) fail "unsupported processor $(uname -m)" ;;
  esac
  # A shell running under Rosetta reports Intel on Apple Silicon.
  if [ "$os-$arch" = macos-amd64 ] && [ "$(sysctl -n sysctl.proc_translated 2>/dev/null)" = 1 ]; then
    arch=arm64
  fi
  case "$os-$arch" in
    linux-amd64) sum='@SHA_linux-amd64@' ;;
    linux-arm64) sum='@SHA_linux-arm64@' ;;
    macos-amd64) sum='@SHA_macos-amd64@' ;;
    macos-arm64) sum='@SHA_macos-arm64@' ;;
  esac
  asset="cargopants-$os-$arch"

  mkdir -p "$dir"
  tmp=$(mktemp "$dir/.cargopants.XXXXXX")
  trap 'rm -f "$tmp"' EXIT
  trap 'exit 1' HUP INT TERM

  if command -v curl >/dev/null 2>&1; then
    curl -fsSL -o "$tmp" "$base/$asset" || fail "could not download $base/$asset"
  elif command -v wget >/dev/null 2>&1; then
    wget -q -O "$tmp" "$base/$asset" || fail "could not download $base/$asset"
  else
    fail "curl or wget is required"
  fi
  if command -v sha256sum >/dev/null 2>&1; then
    got=$(sha256sum <"$tmp")
  elif command -v shasum >/dev/null 2>&1; then
    got=$(shasum -a 256 <"$tmp")
  else
    fail "sha256sum or shasum is required"
  fi
  [ "${got%% *}" = "$sum" ] || fail "checksum mismatch for $asset. Nothing was installed."

  chmod 755 "$tmp"
  "$tmp" --version >/dev/null || fail "$asset does not run on this system. Nothing was installed."
  mv -f "$tmp" "$dir/cargopants"
  echo "Installed cargopants $version to $dir/cargopants"
  case ":$PATH:" in
    *":$dir:"*) ;;
    *) printf 'Add it to your PATH:\n  export PATH="%s:$PATH"\n' "$dir" ;;
  esac
}

fail() {
  echo "Error: $*" >&2
  exit 1
}

# Called last, so a truncated download runs nothing.
main
