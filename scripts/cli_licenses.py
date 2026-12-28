"""Concatenate the licence files of a crate's dependencies (CLI and server). Reads `cargo metadata` JSON on stdin."""

import json
import sys
from pathlib import Path

# For crates that publish no licence file: the MIT terms, under the crate's listed authors.
MIT = """Permission is hereby granted, free of charge, to any person obtaining a copy of this software and
associated documentation files (the "Software"), to deal in the Software without restriction,
including without limitation the rights to use, copy, modify, merge, publish, distribute,
sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or
substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT
NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM,
DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT
OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
"""

for package in sorted(json.load(sys.stdin)["packages"], key=lambda p: (p["name"], p["version"])):
    if package["source"] is None:
        continue
    manifest = package["manifest_path"]
    # scripts/cargo.sh reports paths inside its container, where the checkout is /work.
    if manifest.startswith("/work/"):
        manifest = manifest.removeprefix("/work/")
    print(f"=== {package['name']} {package['version']} ({package['license']}) ===")
    print(package["repository"] or "")
    files = [
        file
        for file in sorted(Path(manifest).parent.iterdir())
        if file.is_file() and file.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE"))
    ]
    for file in files:
        print(f"--- {file.name} ---")
        print(file.read_text(errors="replace"))
    if not files:
        assert "MIT" in (package["license"] or ""), f"{package['name']}: no licence text to include"
        print("--- MIT terms (the crate publishes no licence file) ---")
        print(f"Copyright (c) {', '.join(package['authors']) or 'the ' + package['name'] + ' authors'}")
        print(MIT)
