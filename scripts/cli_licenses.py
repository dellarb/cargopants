"""Concatenate the licence files of the CLI's dependencies. Reads `cargo metadata` JSON on stdin."""

import json
import sys
from pathlib import Path

for package in sorted(json.load(sys.stdin)["packages"], key=lambda p: (p["name"], p["version"])):
    if package["source"] is None:
        continue
    manifest = package["manifest_path"]
    # scripts/cargo.sh reports paths inside its container, where the checkout is /work.
    if manifest.startswith("/work/"):
        manifest = manifest.removeprefix("/work/")
    print(f"=== {package['name']} {package['version']} ({package['license']}) ===")
    print(package["repository"] or "")
    for file in sorted(Path(manifest).parent.iterdir()):
        if file.is_file() and file.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE")):
            print(f"--- {file.name} ---")
            print(file.read_text(errors="replace"))
