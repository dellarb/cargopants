#!/usr/bin/env bash
# Download the reviewed Office Oxide source pinned by office-oxide.lock, verify its SHA-256 and
# unpack it into build/office-oxide-src (the path the Office Oxide worker's Cargo.toml builds
# against). Fails on any mismatch. Nothing else is ever fetched.
# Usage: scripts/fetch-office-oxide.sh   (architecture-independent: the source is Rust)
set -euo pipefail
cd "$(dirname "$0")/.."
lock() { python3 -I -c 'import json,sys;print(json.load(open("office-oxide.lock"))[sys.argv[1]])' "$1"; }
revision=$(lock revision)
digest=$(lock sha256)
url=$(lock url | sed "s|{revision}|$revision|")
src="build/office-oxide-src/office_oxide-$revision"
out="build/office-oxide-src"
if [ -f "$out/Cargo.toml" ] && [ -f "$out/.sha256" ] && [ "$(cat "$out/.sha256")" = "$digest" ]; then
  echo "office-oxide $revision already present"; exit 0
fi
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
curl --fail --silent --show-error --location --retry 3 "$url" -o "$tmp/src.tar.gz"
echo "$digest  $tmp/src.tar.gz" | sha256sum -c -
rm -rf "$src" "$out"
mkdir -p "$out"
tar -xzf "$tmp/src.tar.gz" -C "$tmp"
# Install the crate as the directory the worker's Cargo.toml names; only the library crate,
# its manifest, lock and licence files are kept (the language bindings, CLI/MCP crates, tests,
# examples, docs and fuzz targets are not built or shipped).
mkdir -p "$out/src"
cp -r "$tmp/office_oxide-$revision/src/." "$out/src/"
for f in Cargo.toml LICENSE-MIT LICENSE-APACHE NOTICE TRADEMARKS.md; do
  install -m 0644 "$tmp/office_oxide-$revision/$f" "$out/$f"
done
# The upstream workspace manifest names members and examples that are not shipped here; the
# worker builds the library crate alone, so the workspace tables are dropped.
python3 -I - "$out/Cargo.toml" "$revision" <<'PY'
import re, sys
path, revision = sys.argv[1], sys.argv[2]
text = open(path).read()
# Keep only the library package, rewritten from the upstream manifest's own values: the
# language bindings, CLI, MCP server, examples, benches, fuzz targets and workspace tables
# are not shipped, and the worker sets its own upstream revision instead of the inherited one.
def value(key):
    m = re.search(r"^" + key + r"\s*=\s*(.+)$", text, flags=re.M)
    return m.group(1).strip() if m else None
version = value("version") or '"0.1.17"'
fields = {
    "description": '"The fastest Office document processing library: DOCX, XLSX, PPTX, DOC, XLS, PPT"',
    "version": version,
    "edition": value("edition") or '"2024"',
    "license": value("license") or '"MIT OR Apache-2.0"',
    "repository": value("repository") or '"https://github.com/yfedoseev/office_oxide"',
    "homepage": value("homepage") or '"https://oxide.fyi"',
    "documentation": value("documentation") or '"https://office.oxide.fyi/docs/getting-started/rust"',
    "rust-version": value("rust-version") or '"1.88"',
    "keywords": value("keywords") or '["office", "docx", "xlsx", "pptx"]',
    "categories": value("categories") or '["parsing", "text-processing"]',
}
head = "[package]\nname = \"office_oxide\"\n" + "".join(f"{k} = {v}\n" for k, v in fields.items())
head += "\n[lib]\nname = \"office_oxide\"\n# rlib only: the worker links the library natively; no cdylib/staticlib bindings are built.\ncrate-type = [\"rlib\"]\n\n"
# The [dependencies] and [features] tables are kept verbatim: the worker builds with
# default-features = false, so no optional binding (pyo3, wasm-bindgen, the default-password
# decryption crates) is compiled or shipped.
tail = text[text.index("[dependencies]"):]
if "[profile." in tail:
    tail = tail[: tail.find("[profile.")]
open(path, "w").write(head + tail.rstrip() + "\n")
PY
echo "$digest" > "$out/.sha256"
echo "office-oxide $revision source verified"
