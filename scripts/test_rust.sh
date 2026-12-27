#!/usr/bin/env bash
# Called in the pinned toolchain container. One private scratch tree per
# binary, with individual test directories created by tempfile as usual.
set -euo pipefail
jobs=$1 threads=$2 limit=$3
rustc -V
cargo -V
i=0
while read -r name exe; do
  i=$((i + 1))
  (
    export TMPDIR="/tmp/test-$i"
    mkdir "$TMPDIR"
    rc=0
    # Only the already-built libtest executable sees the timing switch.
    # Never set RUSTC_BOOTSTRAP on cargo or rustc.
    RUSTC_BOOTSTRAP=1 timeout -k 10s "${limit}s" "$exe" -Z unstable-options --report-time \
      --test-threads="$threads" 2>&1 |
      while IFS= read -r line || [ -n "$line" ]; do
        printf '%s %s\n' "$EPOCHREALTIME" "$line"
      done > "/report/$i.lines" || rc=$?
    echo "$rc" > "/report/$i.rc"
  ) &
  if (( i >= jobs )); then wait -n || true; fi
done < /report/plan
wait
