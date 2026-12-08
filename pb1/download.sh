#!/usr/bin/env bash
set -euo pipefail
version=0.40.6
case "$(uname -m)" in
  x86_64) arch=amd64; digest=0e1f609158ed945f809f8a02ae012aa0427129c66ebb63c1aee76f2c0309373f ;;
  aarch64) arch=arm64; digest=d22c66ceb67ca92b7d767f36d826e848a276bcfa3c197ead20bf87c42208984f ;;
  *) echo "unsupported architecture" >&2; exit 1 ;;
esac
cd "$(dirname "$0")"
mkdir -p bin
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
curl --fail --location --retry 3 "https://github.com/pocketbase/pocketbase/releases/download/v${version}/pocketbase_${version}_linux_${arch}.zip" -o "$tmp/pb.zip"
echo "$digest  $tmp/pb.zip" | sha256sum -c -
unzip -p "$tmp/pb.zip" pocketbase > bin/pocketbase
chmod 0755 bin/pocketbase
bin/pocketbase --version
