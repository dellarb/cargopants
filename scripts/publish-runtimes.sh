#!/usr/bin/env bash
# Publish the official PocketBase release zips to the public mirror named in pocketbase.lock
# (D138). An explicit operator step, using your own `gh` login; no credential lives here.
# One release per version, holding both architectures, never changed afterwards: an existing
# release is only compared, and nothing is replaced. Every zip must have the lock's SHA-256
# before upload, and the public download is checked against the same value.
# Usage: scripts/publish-runtimes.sh [zip-dir]   (default: build/zips, from fetch-pocketbase.sh)
#        scripts/publish-runtimes.sh --verify    only check the public downloads
set -euo pipefail
cd "$(dirname "$0")/.."
# Prints "<version> <arch> <sha256> <public url>" for every catalogue entry.
entries() { python3 -I -c 'import json
d=json.load(open("pocketbase.lock"))
for v,x in d["versions"].items():
    for a in ("amd64","arm64"):
        print(v,a,x[a],d["mirror"].replace("{version}",v).replace("{arch}",a))'; }
repo=$(entries | head -1 | cut -d' ' -f4 | cut -d/ -f4,5)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
failed=0

verify() { # version: download both without any credential and check the pins
  local v a digest url
  while read -r v a digest url; do
    [ "$v" = "$1" ] || continue
    if curl --fail --silent --show-error --location "$url" -o "$tmp/public.zip" \
      && echo "$digest  $tmp/public.zip" | sha256sum -c --status; then
      echo "verified $url"
    else
      echo "FAILED $url" >&2; failed=1
    fi
  done < <(entries)
}

versions=$(entries | cut -d' ' -f1 | uniq)
if [ "${1:-}" = --verify ]; then
  for version in $versions; do verify "$version"; done
  exit "$failed"
fi
dir=${1:-build/zips}
for version in $versions; do
  tag="v$version"
  if gh release view "$tag" -R "$repo" >/dev/null 2>&1; then
    echo "$tag: already published, left as it is"; verify "$version"; continue
  fi
  files=()
  while read -r v a digest _; do
    [ "$v" = "$version" ] || continue
    zip="$dir/pocketbase_${v}_linux_${a}.zip"
    [ -f "$zip" ] || { echo "$tag: not published, $zip is missing" >&2; continue; }
    echo "$digest  $zip" | sha256sum -c --status \
      || { echo "$tag: $zip does not match pocketbase.lock" >&2; exit 1; }
    files+=("$zip")
  done < <(entries)
  if [ "${#files[@]}" -ne 2 ]; then failed=1; continue; fi
  notes="Unmodified official PocketBase $version release archives (MIT, see LICENSE.md inside each).
SHA-256 is pinned in the consumer's lock file."
  # Draft first, so the release only ever becomes visible complete.
  gh release create "$tag" -R "$repo" --draft --title "PocketBase $version" --notes "$notes" "${files[@]}"
  gh release edit "$tag" -R "$repo" --draft=false
  verify "$version"
  [ "$(gh api "repos/$repo/releases/tags/$tag" --jq .immutable)" = true ] \
    || echo "$tag: WARNING, GitHub release immutability is not enabled on $repo" >&2
done
exit "$failed"
