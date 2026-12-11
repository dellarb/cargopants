#!/usr/bin/env bash
# Layered-output test runner: execute the suites once, write all detail to a
# per-run folder on disk, and print only a short summary to stdout.
#
# Core rule: never re-run the suite to see more output. Read the run folder
# (failures.txt first), or use --last / --full <test> against the newest run.
#
# Suites (existing entry points, unchanged and still callable directly):
#   fmt      scripts/cargo.sh fmt --all --check
#   clippy   scripts/cargo.sh clippy --locked --all-targets -- -D warnings
#   rust     scripts/cargo.sh test --locked [filter]
#   contract scripts/check.sh [arch]
#   e2e      scripts/e2e.sh [group ...]
#
# Usage:
#   scripts/test.sh                          full required suite (all suites)
#   scripts/test.sh --suite rust [filter]    rust tests; filter passed verbatim
#                                            to cargo test (substring match)
#   scripts/test.sh --suite rust --exact <name>
#                                            exact-match form (libtest --exact)
#   scripts/test.sh --suite contract [arch]  arch passed verbatim to check.sh
#   scripts/test.sh --suite e2e [group ...]  groups passed verbatim to e2e.sh
#                                            (group names are already exact
#                                            selections; --exact is rust-only)
#   scripts/test.sh --last                   reprint newest summary, no run
#   scripts/test.sh --full <test-id>         show one test's detail log
#   scripts/test.sh --prune --keep N         delete all but newest N runs
#
# Filters require --suite so a filter is never reinterpreted for the wrong
# engine. Bounds: suites run sequentially (never concurrently) and each is
# wrapped in timeout(1); e2e additionally inherits e2e.sh's container limits
# (--memory 2g --pids-limit 512 --read-only --cap-drop ALL --network none).
# Environment: TEST_LOG_DIR (default build/test-logs, gitignored),
#              TEST_TIMEOUT (per-suite seconds, default 1800).
# Exit: 0 all pass, 1 any failure/error/count mismatch, 2 usage errors.
set -euo pipefail
cd "$(dirname "$0")/.."

usage() {
  sed -n '2,40p' "$0" | sed 's/^# \{0,1\}//'
}

MODE=run
SUITE=all
EXACT=0
KEEP=""
TEST_ID=""
FILTER=()
while [ $# -gt 0 ]; do
  case "$1" in
    --suite)
      [ $# -ge 2 ] || { echo "test.sh: --suite needs a value" >&2; exit 2; }
      SUITE=$2; shift 2 ;;
    --exact) EXACT=1; shift ;;
    --last) MODE=last; shift ;;
    --full)
      [ $# -ge 2 ] || { echo "test.sh: --full needs a test id" >&2; exit 2; }
      MODE=full; TEST_ID=$2; shift 2 ;;
    --prune) MODE=prune; shift ;;
    --keep)
      [ $# -ge 2 ] || { echo "test.sh: --keep needs a value" >&2; exit 2; }
      KEEP=$2; shift 2 ;;
    --help|-h) usage; exit 0 ;;
    --)
      shift
      while [ $# -gt 0 ]; do FILTER+=("$1"); shift; done ;;
    *) FILTER+=("$1"); shift ;;
  esac
done

LOG_ROOT=${TEST_LOG_DIR:-build/test-logs}
case "$LOG_ROOT" in
  /*) ;;
  *) LOG_ROOT="$PWD/$LOG_ROOT" ;;
esac

fail_usage() { echo "test.sh: $*" >&2; exit 2; }

case "$MODE" in
  last)
    [ "$SUITE" = all ] && [ "${#FILTER[@]}" -eq 0 ] && [ "$EXACT" -eq 0 ] \
      || fail_usage "--last takes no suite, filter or --exact"
    target=$(readlink "$LOG_ROOT/latest" 2>/dev/null) || fail_usage "no previous run in $LOG_ROOT"
    [ -f "$LOG_ROOT/$target/summary.txt" ] || fail_usage "no summary for latest run $target"
    cat "$LOG_ROOT/$target/summary.txt"
    exit 0 ;;
  full)
    [ "$SUITE" = all ] && [ "${#FILTER[@]}" -eq 0 ] && [ "$EXACT" -eq 0 ] \
      || fail_usage "--full takes no suite, filter or --exact"
    target=$(readlink "$LOG_ROOT/latest" 2>/dev/null) || fail_usage "no previous run in $LOG_ROOT"
    tests="$LOG_ROOT/$target/tests.txt"
    [ -f "$tests" ] || fail_usage "no tests.txt for latest run $target"
    matches=$(awk -F'\t' -v want="$TEST_ID" \
      '$2 == want || ($1 ":" $2) == want { print $5 }' "$tests")
    [ -n "$matches" ] || fail_usage "no test $TEST_ID in run $target (see $LOG_ROOT/$target/tests.txt)"
    n=$(printf '%s\n' "$matches" | wc -l)
    [ "$n" -eq 1 ] || { echo "test.sh: $TEST_ID is ambiguous, use <suite>:<test-id>:" >&2
                        printf '%s\n' "$matches" >&2; exit 2; }
    cat "$LOG_ROOT/$target/$matches"
    exit 0 ;;
  prune)
    [ "$SUITE" = all ] && [ "${#FILTER[@]}" -eq 0 ] && [ "$EXACT" -eq 0 ] \
      || fail_usage "--prune takes no suite, filter or --exact"
    [ -n "$KEEP" ] || fail_usage "--prune needs --keep N"
    case "$KEEP" in *[!0-9]*|'') fail_usage "--keep must be a positive integer" ;; esac
    [ "$KEEP" -ge 1 ] || fail_usage "--keep must be at least 1 (the latest run is always kept)"
    [ -d "$LOG_ROOT" ] || { echo "pruned 0 runs"; exit 0; }
    keep_target=$(readlink "$LOG_ROOT/latest" 2>/dev/null || true)
    removed=0; seen=0
    while IFS= read -r d; do
      [ -d "$d" ] || continue
      seen=$((seen + 1))
      if [ "$seen" -gt "$KEEP" ] && [ "$(basename "$d")" != "$keep_target" ]; then
        rm -rf -- "$d"; removed=$((removed + 1))
      fi
    done < <(ls -1d "$LOG_ROOT"/run-* 2>/dev/null | sort -r)
    echo "pruned $removed runs (kept $KEEP newest in $LOG_ROOT)"
    exit 0 ;;
esac

case "$SUITE" in
  all|rust|contract|e2e) ;;
  *) fail_usage "--suite must be all, rust, contract or e2e (got $SUITE)" ;;
esac
if [ "$EXACT" -eq 1 ]; then
  [ "$SUITE" = rust ] || fail_usage "--exact is only for --suite rust (e2e groups and contract arch are already exact)"
  [ "${#FILTER[@]}" -ge 1 ] || fail_usage "--exact needs a test name filter"
fi
if [ "$SUITE" = all ] && [ "${#FILTER[@]}" -gt 0 ]; then
  fail_usage "filters need --suite (rust: test-name filter, contract: arch, e2e: group names)"
fi
TIMEOUT_S=${TEST_TIMEOUT:-1800}
case "$TIMEOUT_S" in *[!0-9]*|'') fail_usage "TEST_TIMEOUT must be a positive integer" ;; esac
[ "$TIMEOUT_S" -ge 1 ] || fail_usage "TEST_TIMEOUT must be at least 1"

RUN_ID="$(date -u +%Y%m%dT%H%M%S)-$$"
RUN_DIR="$LOG_ROOT/run-$RUN_ID"
RAW_LOG="$RUN_DIR/raw.log"
mkdir -p "$RUN_DIR/detail"
# The newest run is linked immediately, so even a killed run is inspectable.
ln -sfn "$(basename "$RUN_DIR")" "$LOG_ROOT/latest"

GIT_SHA=$(git rev-parse HEAD 2>/dev/null || echo unknown)
GIT_BRANCH=$(git rev-parse --abbrev-ref HEAD 2>/dev/null || echo unknown)
GIT_DIRTY=no
if [ -n "$(git status --porcelain 2>/dev/null)" ]; then GIT_DIRTY=yes; fi
{
  echo "run_id=$RUN_ID"
  echo "run_dir=$RUN_DIR"
  echo "started=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  echo "git_sha=$GIT_SHA"
  echo "git_branch=$GIT_BRANCH"
  echo "git_dirty=$GIT_DIRTY"
  echo "host_arch=$(uname -m)"
  echo "kernel=$(uname -r)"
  echo "command=scripts/test.sh suite=$SUITE exact=$EXACT filters=${FILTER[*]:-}"
  echo "suites=${SUITE}"
  echo "timeout_per_suite_s=$TIMEOUT_S"
} > "$RUN_DIR/meta.txt"

run_one() {
  # run_one <suite-name> <command...>
  local name=$1; shift
  printf '@@SUITE-BEGIN@@ %s\n' "$name" >> "$RAW_LOG"
  local start=$EPOCHREALTIME rc=0
  timeout -k 30s "${TIMEOUT_S}s" "$@" >> "$RAW_LOG" 2>&1 || rc=$?
  local end=$EPOCHREALTIME wall
  wall=$(awk -v s="$start" -v e="$end" 'BEGIN{printf "%.2f", e-s}')
  if [ "$rc" -eq 124 ] || [ "$rc" -eq 137 ]; then
    printf '@@TIMEOUT@@ %s killed after %ss; check for leftover containers (docker ps)\n' \
      "$name" "$TIMEOUT_S" >> "$RAW_LOG"
  fi
  printf '@@SUITE-END@@ %s rc=%s wall=%s\n' "$name" "$rc" "$wall" >> "$RAW_LOG"
}

# --- execution step start (offline harness replaces between these markers) ---
run_suites() {
  if [ "$SUITE" = all ]; then
    run_one fmt scripts/cargo.sh fmt --all --check
    run_one clippy scripts/cargo.sh clippy --locked --all-targets -- -D warnings
  fi
  case "$SUITE" in
    all|rust)
      if [ "$EXACT" -eq 1 ]; then
        run_one rust scripts/cargo.sh test --locked "${FILTER[@]}" -- --exact
      elif [ "${#FILTER[@]}" -gt 0 ]; then
        run_one rust scripts/cargo.sh test --locked "${FILTER[@]}"
      else
        run_one rust scripts/cargo.sh test --locked
      fi ;;
  esac
  case "$SUITE" in
    all|contract)
      if [ "${#FILTER[@]}" -gt 0 ] && [ "$SUITE" = contract ]; then
        run_one contract scripts/check.sh "${FILTER[@]}"
      else
        run_one contract scripts/check.sh
      fi ;;
  esac
  case "$SUITE" in
    all|e2e)
      if [ "${#FILTER[@]}" -gt 0 ] && [ "$SUITE" = e2e ]; then
        run_one e2e scripts/e2e.sh "${FILTER[@]}"
      else
        run_one e2e scripts/e2e.sh
      fi ;;
  esac
}
# --- execution step end ---

: > "$RAW_LOG"
run_suites

parser_rc=0
python3 "$(dirname "$0")/test_report.py" "$RUN_DIR" || parser_rc=$?
if [ -f "$RUN_DIR/summary.txt" ]; then
  cat "$RUN_DIR/summary.txt"
else
  echo "test.sh: report generation failed (rc=$parser_rc); raw log: $RAW_LOG" >&2
  exit 1
fi
exit "$parser_rc"
