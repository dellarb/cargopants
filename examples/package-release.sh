#!/usr/bin/env bash
# Package a project folder as a release archive (manifest.json at the root,
# no pb_data). Usage: examples/package-release.sh [output.zip|output.tar.gz|output.tar] [folder]
# The folder defaults to examples/sample-app.
# Requires python3 (standard library only). The same tree always produces
# the same content hash, in any of the three formats, so re-packaging is
# idempotent on the platform.
set -euo pipefail
cd "$(dirname "$0")/.."
out="${1:-examples/release.zip}"
src="${2:-examples/sample-app}"
python3 - "$out" "$src" <<'PY'
import io
import sys
from pathlib import Path

root = Path(sys.argv[2])
out = Path(sys.argv[1])
files = sorted(p for p in root.rglob("*") if p.is_file())
name = out.name.lower()
if name.endswith((".tar.gz", ".tgz", ".tar")):
    import tarfile

    mode = "w:gz" if name.endswith((".tar.gz", ".tgz")) else "w"
    with tarfile.open(out, mode) as t:
        for path in files:
            data = path.read_bytes()
            info = tarfile.TarInfo(path.relative_to(root).as_posix())
            info.size = len(data)
            info.mode = 0o644
            info.mtime = 0
            info.uid = info.gid = 0
            info.uname = info.gname = ""
            t.addfile(info, io.BytesIO(data))
else:
    import zipfile

    with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
        for path in files:
            z.write(path, path.relative_to(root).as_posix())
print(f"wrote {out} ({out.stat().st_size} bytes) from {len(files)} files")
PY
