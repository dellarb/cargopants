#!/usr/bin/env bash
# Run fmt, clippy and the unit tests of one bundled extension worker crate (D95–D100) in the
# pinned Rust image (the same toolchain as scripts/cargo.sh). Each worker is its own crate
# with its own Cargo.lock; the e2e groups exercise the shipped binaries, this runs their own
# unit tests. The crate's directory is the container workdir so its Cargo.lock and fixtures
# resolve. Usage: scripts/extensions-test.sh [crate ...]   (default: every worker crate)
set -euo pipefail
cd "$(dirname "$0")/.."
image="platform-rust-ci:1.90"
[ -n "$(docker images -q "$image")" ] || docker build -q -t "$image" -f scripts/rust.Dockerfile scripts >&2
crates=("$@")
[ ${#crates[@]} -gt 0 ] || crates=(pdfium office-oxide mail-parser msg-parser rxing)
rc=0
for c in "${crates[@]}"; do
  echo "== extensions/$c"
  for cmd in "fmt --check" "clippy --locked --all-targets -- -D warnings" "test --locked"; do
    docker run --rm --user "$(id -u):$(id -g)" \
      -e CARGO_HOME=/work/target/cargo-home -e CARGO_TARGET_DIR="/work/target/$c-ci" -e HOME=/tmp \
      -v "$PWD:/work" -w "/work/extensions/$c" "$image" cargo $cmd || rc=1
  done
done
exit $rc
