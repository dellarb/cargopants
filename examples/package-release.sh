#!/usr/bin/env bash
# Package examples/example-app as a release ZIP (manifest.json at the root,
# no pb_data). Usage: examples/package-release.sh [output.zip]
# Requires python3 (standard library only). The same tree always produces
# the same content hash, so re-packaging is idempotent on the platform.
set -euo pipefail
cd "$(dirname "$0")/.."
out="${1:-examples/release.zip}"
python3 - "$out" <<'PY'
import sys
import zipfile
from pathlib import Path

root = Path("examples/example-app")
out = Path(sys.argv[1])
files = sorted(p for p in root.rglob("*") if p.is_file())
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
    for path in files:
        z.write(path, path.relative_to(root).as_posix())
print(f"wrote {out} ({out.stat().st_size} bytes) from {len(files)} files")
PY
