#!/usr/bin/env bash
# Add a PocketBase release to the supported catalogue and validate it with the existing suites.
# Usage: scripts/add-pocketbase.sh <version>
# Downloads the release's official checksums.txt, records the amd64/arm64 zip SHA-256 in
# pocketbase.lock, verifies both architectures with scripts/fetch-pocketbase.sh, runs the
# runtimes e2e group and the full suite, and writes docs/reference/pocketbase-versions/<version>.md.
# The checksums always come from the official upstream (`url` in the lock). The mirror has no
# zip of a new version yet, so the fetch step falls back to upstream for it (D138).
# Review the upstream release notes first; a version with a known upstream regression is not
# shipped. When the new version is the newest, fixture manifest examples move to it.
# Env: POCKETBASE_CHECKSUMS=<path>  use a saved upstream checksums.txt instead of downloading it
#      POCKETBASE_NO_FULL=1          skip the full-suite run (the runtimes group still runs)
set -euo pipefail
cd "$(dirname "$0")/.."
[ $# -eq 1 ] || { echo "usage: $0 <x.y.z>" >&2; exit 2; }
version=$1
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "add-pocketbase: version must be x.y.z" >&2; exit 2; }
lock=pocketbase.lock
if python3 -I -c 'import json,sys; sys.exit(0 if sys.argv[1] in json.load(open(sys.argv[2]))["versions"] else 1)' "$version" "$lock"; then
  echo "add-pocketbase: $version is already in $lock" >&2; exit 2
fi
prev_newest=$(python3 -I -c 'import json,sys; d=json.load(open(sys.argv[1]))["versions"]; print(max(d, key=lambda v: tuple(int(x) for x in v.split("."))))' "$lock")
url=$(python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["url"])' "$lock")
checksums_url=${url%/*}/checksums.txt
checksums_url=${checksums_url//\{version\}/$version}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
if [ -n "${POCKETBASE_CHECKSUMS:-}" ]; then
  cp "$POCKETBASE_CHECKSUMS" "$tmp/checksums.txt"
else
  curl --fail --silent --show-error --location --retry 3 "$checksums_url" -o "$tmp/checksums.txt"
fi
python3 -I - "$lock" "$version" "$tmp/checksums.txt" <<'PY'
import json, re, sys
lock_path, version, sums = sys.argv[1:4]
lines = open(sums).read().splitlines()
found = {}
for arch in ("amd64", "arm64"):
    name = f"pocketbase_{version}_linux_{arch}.zip"
    hits = [m.group(1) for m in (re.match(rf"^([0-9a-f]{{64}})  {re.escape(name)}$", l) for l in lines) if m]
    if len(hits) != 1:
        sys.exit(f"add-pocketbase: no unique SHA-256 for {name} in checksums.txt")
    found[arch] = hits[0]
lock = json.load(open(lock_path))
lock["versions"][version] = found
lock["versions"] = dict(sorted(lock["versions"].items(), key=lambda kv: tuple(int(x) for x in kv[0].split("."))))
open(lock_path, "w").write(json.dumps(lock, indent=2) + "\n")
PY
amd=$(python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["versions"][sys.argv[2]]["amd64"])' "$lock" "$version")
arm=$(python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["versions"][sys.argv[2]]["arm64"])' "$lock" "$version")
if python3 -I -c 'import sys; sys.exit(0 if tuple(int(x) for x in sys.argv[2].split(".")) > tuple(int(x) for x in sys.argv[1].split(".")) else 1)' "$prev_newest" "$version"; then
  python3 -I - "$prev_newest" "$version" <<'PY'
import pathlib, sys
old, new = sys.argv[1:3]
paths = sorted(pathlib.Path("tests/fixtures/apps").glob("*/manifest.json")) + [pathlib.Path("examples/sample-app/manifest.json")]
for p in paths:
    text = p.read_text()
    if f'"pocketbase": "{old}"' in text:
        p.write_text(text.replace(f'"pocketbase": "{old}"', f'"pocketbase": "{new}"'))
        print(f"manifest -> {new}: {p}")
handoff = pathlib.Path("src/admin_handoff.rs")
text = handoff.read_text()
line = next(l for l in text.splitlines() if l.startswith("pub const TESTED_VERSIONS:"))
if f'"{new}"' not in line:
    handoff.write_text(text.replace(line, line.replace("];", f', "{new}"];')))
    print(f"TESTED_VERSIONS += {new}")
PY
fi
for arch in amd64 arm64; do scripts/fetch-pocketbase.sh "$arch"; done
e2e_rc=0
scripts/test.sh --suite e2e runtimes > "$tmp/e2e.txt" 2>&1 || e2e_rc=$?
e2e_total=$(grep -E '^TOTAL ' "$tmp/e2e.txt" | tail -1 || true)
full_rc=0
full_total="skipped (POCKETBASE_NO_FULL=1)"
if [ "${POCKETBASE_NO_FULL:-0}" != 1 ]; then
  scripts/test.sh > "$tmp/full.txt" 2>&1 || full_rc=$?
  full_total=$(grep -E '^TOTAL ' "$tmp/full.txt" | tail -1 || true)
fi
case "$(uname -m)" in
  x86_64|amd64) native=amd64; other=arm64 ;;
  aarch64|arm64) native=arm64; other=amd64 ;;
  *) native=$(uname -m); other=unknown ;;
esac
if [ "$e2e_rc" -eq 0 ] && [ "$full_rc" -eq 0 ]; then result=pass; else result=fail; fi
status="supported (in \`pocketbase.lock\`)"
if python3 -I -c 'import json,sys; d=json.load(open(sys.argv[1]))["versions"]; sys.exit(0 if sys.argv[2] == max(d, key=lambda v: tuple(int(x) for x in v.split("."))) else 1)' "$lock" "$version"; then
  status="$status, newest default"
fi
mkdir -p docs/reference/pocketbase-versions
cat > "docs/reference/pocketbase-versions/$version.md" <<EOF
# PocketBase $version

- Status: $status
- Date tested: $(date -u +%F)
- Source: https://ganigeorgiev.com/pocketbase/pocketbase/releases/tag/v$version
- Checksums (linux zip, from the release's checksums.txt):
  - amd64: $amd
  - arm64: $arm
- Architecture: $native native (e2e and full suite); $other checksum-verified only (not executed)
- Validation:
  - \`scripts/fetch-pocketbase.sh amd64\` / \`arm64\`: pass
  - \`scripts/test.sh --suite e2e runtimes\`: $([ "$e2e_rc" -eq 0 ] && echo pass || echo fail) — ${e2e_total:-no summary}
  - \`scripts/test.sh\`: $([ "$full_rc" -eq 0 ] && echo pass || echo fail) — ${full_total:-no summary}
- Result: $result
- Gaps: $other runtime not executed on this host.
EOF
echo "pocketbase $version: $result (docs/reference/pocketbase-versions/$version.md)"
if [ "$result" = pass ]; then
  echo "once approved, publish the verified zips to the mirror: scripts/publish-runtimes.sh"
fi
[ "$result" = pass ]
