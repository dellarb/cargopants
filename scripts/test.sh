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
#   scripts/test.sh                          fast required suite (all suites; the slow tier is --suite slow)
#   scripts/test.sh --suite rust [filter]    rust tests; filter passed verbatim
#                                            to cargo test (substring match)
#   scripts/test.sh --suite rust --exact <name>
#                                            exact-match form (libtest --exact)
#   scripts/test.sh --suite contract [arch]  arch passed verbatim to check.sh
#   scripts/test.sh --suite e2e [group ...]  groups passed verbatim to e2e.sh
#                                            (group names are already exact
#                                            selections; --exact is rust-only)
#   scripts/test.sh --suite slow [shard ...]  the minute-boundary tier (see below);
#                                            a shard name narrows it (default: all
#                                            the slow shards)
#   scripts/test.sh --last                   reprint newest summary, no run
#   scripts/test.sh --full <test-id>         show one test's detail log
#   scripts/test.sh --prune --keep N         delete all but newest N runs
#
# The parser in scripts/test_report.py is the single reporting path. Its
# crash/attribution rules are covered offline by tests/runner/harness.sh,
# which copies this runner and replaces only the execution step below with a
# fixture copy; run it after changing this file or the parser.
#
# Filters require --suite so a filter is never reinterpreted for the wrong
# engine. Bounds: each suite (fmt/clippy/rust lane, contract, and each e2e
# group) is wrapped in timeout(1); e2e additionally inherits e2e.sh's
# container limits (--memory 2g --pids-limit 2048 --read-only --cap-drop ALL
# --network none).
#
# Parallelism (full runs and --suite e2e): a full run overlaps three lanes.
# The e2e lane builds the test image once, then runs each group in its own
# container concurrently (below). Contract (light, static checks) runs
# alongside everything. The cargo lane (fmt, clippy, rust in that order:
# they share the cargo target dir, so they stay serial inside the lane)
# starts once the e2e image build finishes and then overlaps the e2e
# fan-out, whose long pole is wall-clock waiting (the scheduled shards),
# not CPU. Overlapping the *build* is avoided: a cold release compile
# would saturate the cores the Rust tests run on. The one test that
# previously made overlap unsafe — the log-flood rate-limiter test, whose
# admitted bytes grew with the loop's elapsed wall time under load — now
# injects a frozen clock into the sink bucket (src/logs.rs), so its
# admitted-bytes bound is a function of the burst alone; see
# run_parallel_phases. The e2e lane then runs each group
# in its own container concurrently (own PID/network/data namespaces,
# dynamically allocated ports, fresh temp dirs — the isolation the groups
# already had as separate run.py invocations, now also across containers).
# The phase4 group is fanned out as six shards (see tests/e2e/run.py):
# its four scheduled-job tests each wait out a wall-clock minute boundary,
# so serially they cost ~300 s of e2e wall; as separate containers those
# waits overlap and the group's cost becomes its longest single test.
# Those minute-boundary shards (and the backups scheduled/restore ones) are
# the slow tier, selected by --suite slow and left out of the default full
# run so a routine run is not bounded by a real UTC minute (see E2E_GROUPS_SLOW).
# The gateway, notifications, phase3, releases and backups groups are
# likewise fanned out as long-test + remainder shards (see E2E_GROUPS_FAST).
# Every test still runs exactly once. Groups/shards are launched
# longest-first (the due-minute shards and the long backups group first)
# so the semaphore fan-out approximates longest-processing-time scheduling
# instead of starting the longest test only after a slot frees. Selecting a
# whole group (e.g. `phase4`, `gateway`) explicitly, or TEST_PARALLEL=0 /
# TEST_E2E_JOBS=1 serial fallbacks, still runs the whole module serially in
# one container through the unchanged wrappers.
# Each suite writes a fragment that is appended to raw.log in canonical
# suite order afterwards, so the parser sees exactly the serial byte
# layout. Set TEST_PARALLEL=0 for the previous fully-sequential behaviour. E2E concurrency defaults to a host-aware degree: detected CPU
# count, capped by a memory guard (2 containers per GiB of RAM; the 2 GiB
# per-container cap is a ceiling, measured use is ~35-100 MiB), at least 1;
# override with TEST_E2E_JOBS=N. In a parallel full run the cargo lane is capped to a
# quarter of the detected cores (at least 1), at least 1; override with
# TEST_CARGO_JOBS=N. Serial and single-suite runs are uncapped. The Rust
# suite's own binaries run concurrently (TEST_RUST_BIN_JOBS, default
# detected cores / 2, at most 4) with TEST_RUST_TEST_THREADS per binary
# (default detected cores / 4); TEST_RUST_BIN_JOBS=1 restores the single
# serial cargo run. Environment: TEST_LOG_DIR (default .scratch/test-logs,
# gitignored), TEST_TIMEOUT (per-suite seconds, default 1800).
# Exit: 0 all pass, 1 any failure/error/count mismatch, 2 usage errors.
set -euo pipefail
cd "$(dirname "$0")/.."

usage() {
  awk 'NR == 1 { next } /^set -euo pipefail/ { exit } { sub(/^# ?/, ""); print }' "$0"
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

LOG_ROOT=${TEST_LOG_DIR:-.scratch/test-logs}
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
    removed=0; seen=0; kept=0
    while IFS= read -r d; do
      [ -d "$d" ] || continue
      seen=$((seen + 1))
      # Keep the newest KEEP runs. The latest symlink target is additionally
      # protected so --last keeps working even if its run dir sorts outside
      # the newest KEEP (for example after a clock step); it does not get an
      # extra slot, so --keep N really leaves N runs in the normal case.
      if [ "$seen" -le "$KEEP" ] || [ "$(basename "$d")" = "$keep_target" ]; then
        kept=$((kept + 1))
      else
        rm -rf -- "$d"; removed=$((removed + 1))
      fi
    done < <(ls -1d "$LOG_ROOT"/run-* 2>/dev/null | sort -r)
    echo "pruned $removed runs (kept $kept of $seen in $LOG_ROOT)"
    exit 0 ;;
esac

case "$SUITE" in
  all|rust|contract|e2e|slow) ;;
  *) fail_usage "--suite must be all, rust, contract, e2e or slow (got $SUITE)" ;;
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

PARALLEL=${TEST_PARALLEL:-1}
case "$PARALLEL" in 0|1) ;; *) fail_usage "TEST_PARALLEL must be 0 or 1" ;; esac

# Host-aware e2e concurrency: detected CPUs, capped by a memory guard. Each
# e2e container is capped at 2 GiB (e2e.sh) but a measured running group uses
# ~35-100 MiB (docker stats during a 12-group fan-out, 2026-12-23): the caps
# are a ceiling against one runaway group, not the running footprint. The
# guard below allows 2 containers per GiB of RAM (19 GiB -> 19, i.e. far more
# than the CPU count ever asks for), which on this host (6 CPUs, 19 GiB)
# leaves the degree at the 6 detected cores. It is NOT min(cpu, mem) with a
# 2 GiB-per-container assumption, which starved a 19 GiB / 6 CPU host down to
# 4 jobs: measured e2e wall fell from 70 s at 4 jobs to 51 s at 6 (2026-12-23),
# so the conservative cap was a real cost in the fast run.
# Detection is best-effort and non-fatal (unknown CPU -> 2, unknown RAM -> 1 job);
# TEST_E2E_JOBS overrides the detected degree outright.
#
# The e2e fan-out is not CPU-bound: most groups spend their wall time asleep
# on a minute boundary (scheduled jobs, scheduled backups) with the container
# idle, so the degree is the detected core count (a container that only
# sleeps costs no CPU) rather than a cores-minus-cargo reservation. The
# containers' 2 GiB caps still sum to at most half of RAM; the cargo lane
# then overlaps the fan-out with a separate, smaller thread/job allowance
# (TEST_CARGO_JOBS), which is about compile bursts, not the container count.
detect_cpu_jobs() {
  local n=""
  if command -v nproc >/dev/null 2>&1; then n=$(nproc 2>/dev/null || true); fi
  case "$n" in *[!0-9]*|'') n=$(getconf _NPROCESSORS_ONLN 2>/dev/null || true) ;; esac
  case "$n" in *[!0-9]*|'') n=2 ;; esac
  [ "$n" -ge 1 ] || n=1
  printf '%s' "$n"
}
# Memory guard for the e2e fan-out: 2 containers per GiB of RAM (measured
# footprint ~35-100 MiB each, so this is ~10-30x the real use and never OOMs a
# host with several groups in flight). A host with unknown RAM falls back to 1
# job; TEST_E2E_JOBS overrides outright.
detect_mem_jobs() {
  local kb=""
  [ -r /proc/meminfo ] && kb=$(awk '/^MemTotal:/ {print $2; exit}' /proc/meminfo 2>/dev/null || true)
  case "$kb" in *[!0-9]*|'') printf '1'; return ;; esac
  local jobs=$((kb / 2 / 1048576 * 2))
  [ "$jobs" -ge 1 ] || jobs=1
  printf '%s' "$jobs"
}
if [ -n "${TEST_E2E_JOBS:-}" ]; then
  case "$TEST_E2E_JOBS" in *[!0-9]*|'') fail_usage "TEST_E2E_JOBS must be a positive integer" ;; esac
  [ "$TEST_E2E_JOBS" -ge 1 ] || fail_usage "TEST_E2E_JOBS must be at least 1"
  E2E_JOBS=$TEST_E2E_JOBS
  E2E_JOBS_SOURCE=env
else
  # The e2e fan-out degree stays at the detected CPU count (at least 1).
  # Measured on a 6-CPU / 19 GiB host under real host load: 4 jobs gave
  # 68-72 s with 0-1 failures, 6 jobs 46-54 s with 2-5 failures and 8 jobs
  # 37-40 s with 4-5 failures — the extra containers starve PocketBase's
  # provisioning step past its 15 s deadline (500 provisioning_failed), so a
  # higher default buys seconds by making the suite flaky. Proof is the
  # constraint: the degree is capped at the detected cores, and the memory
  # guard (detect_mem_jobs) only lowers it on a small-RAM host.
  # TEST_E2E_JOBS overrides outright.
  E2E_JOBS=$(detect_cpu_jobs)
  mem_jobs=$(detect_mem_jobs)
  [ "$mem_jobs" -lt "$E2E_JOBS" ] && E2E_JOBS=$mem_jobs
  E2E_JOBS_SOURCE=detected
fi

# Cargo-lane concurrency in the parallel full run: a fixed fraction of the
# detected cores, at least 1 (a quarter, floor 1, so a 6-core host runs the
# cargo lane with 1-2 jobs and still finishes well inside the e2e wall).
# The lane overlaps the e2e fan-out (which is mostly asleep), so the cap is
# about not saturating the host during boot bursts, not about subtracting
# the container count. TEST_CARGO_JOBS overrides outright; serial/standalone
# runs are uncapped.
if [ -n "${TEST_CARGO_JOBS:-}" ]; then
  case "$TEST_CARGO_JOBS" in *[!0-9]*|'') fail_usage "TEST_CARGO_JOBS must be a positive integer" ;; esac
  [ "$TEST_CARGO_JOBS" -ge 1 ] || fail_usage "TEST_CARGO_JOBS must be at least 1"
  CARGO_JOBS=$TEST_CARGO_JOBS
  CARGO_JOBS_SOURCE=env
else
  CARGO_JOBS=$(( $(detect_cpu_jobs) / 4 ))
  [ "$CARGO_JOBS" -ge 1 ] || CARGO_JOBS=1
  CARGO_JOBS_SOURCE=detected
fi

# Rust lane degree: binaries in flight and libtest --test-threads. Both are
# host-aware (a fraction of the detected cores, floor 1) and overridable
# (TEST_RUST_BIN_JOBS, TEST_RUST_TEST_THREADS) so a run can be matched to a
# host or serialised for a comparison.
if [ -n "${TEST_RUST_BIN_JOBS:-}" ]; then
  case "$TEST_RUST_BIN_JOBS" in *[!0-9]*|'') fail_usage "TEST_RUST_BIN_JOBS must be a positive integer" ;; esac
  [ "$TEST_RUST_BIN_JOBS" -ge 1 ] || fail_usage "TEST_RUST_BIN_JOBS must be at least 1"
  RUST_BIN_JOBS=$TEST_RUST_BIN_JOBS
else
  RUST_BIN_JOBS=$(( $(detect_cpu_jobs) / 2 ))
  [ "$RUST_BIN_JOBS" -ge 1 ] || RUST_BIN_JOBS=1
  [ "$RUST_BIN_JOBS" -le 4 ] || RUST_BIN_JOBS=4
fi
if [ -n "${TEST_RUST_TEST_THREADS:-}" ]; then
  case "$TEST_RUST_TEST_THREADS" in *[!0-9]*|'') fail_usage "TEST_RUST_TEST_THREADS must be a positive integer" ;; esac
  [ "$TEST_RUST_TEST_THREADS" -ge 1 ] || fail_usage "TEST_RUST_TEST_THREADS must be at least 1"
  RUST_TEST_THREADS=$TEST_RUST_TEST_THREADS
else
  RUST_TEST_THREADS=$(( $(detect_cpu_jobs) / 4 ))
  [ "$RUST_TEST_THREADS" -ge 1 ] || RUST_TEST_THREADS=1
fi

HOST_MEM_KB=$(awk '/^MemTotal:/ {print $2; exit}' /proc/meminfo 2>/dev/null || true)
[ -n "$HOST_MEM_KB" ] || HOST_MEM_KB=unknown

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
  echo "parallel=$PARALLEL"
  echo "host_cpus=$(detect_cpu_jobs)"
  echo "host_mem_kb=$HOST_MEM_KB"
  echo "e2e_jobs=$E2E_JOBS"
  echo "e2e_jobs_source=$E2E_JOBS_SOURCE"
  echo "cargo_jobs=$CARGO_JOBS"
  echo "cargo_jobs_source=$CARGO_JOBS_SOURCE"
  echo "rust_bin_jobs=$RUST_BIN_JOBS"
  echo "rust_test_threads=$RUST_TEST_THREADS"
} > "$RUN_DIR/meta.txt"

wall_s() { awk -v s="$1" -v e="$2" 'BEGIN{printf "%.2f", e-s}'; }

run_one_to() {
  # run_one_to <suite-name> <outfile> <command...>: run one suite bounded by
  # TEST_TIMEOUT, bracketing its output in the @@ markers in <outfile>.
  # Always returns 0: the suite's rc lives in the END marker, so a failing
  # suite never aborts a lane under `set -e` before its marker is written.
  local name=$1 out=$2; shift 2
  printf '@@SUITE-BEGIN@@ %s\n' "$name" >> "$out"
  local start=$EPOCHREALTIME rc=0
  timeout -k 30s "${TIMEOUT_S}s" "$@" >> "$out" 2>&1 || rc=$?
  local wall; wall=$(wall_s "$start" "$EPOCHREALTIME")
  if [ "$rc" -eq 124 ] || [ "$rc" -eq 137 ]; then
    printf '@@TIMEOUT@@ %s killed after %ss; check for leftover containers (docker ps)\n' \
      "$name" "$TIMEOUT_S" >> "$out"
  fi
  printf '@@SUITE-END@@ %s rc=%s wall=%s\n' "$name" "$rc" "$wall" >> "$out"
}

run_rust_lane_parallel() {
  # run_rust_lane_parallel <outfile>: run the whole Rust suite (`cargo test
  # --locked`, no filter) as one @@ rust segment, but execute the test
  # binaries cargo built concurrently instead of one serial cargo run.
  #
  # Why: cargo test runs one integration binary after another and libtest's
  # --test-threads only parallelises tests inside a binary. The suite's slow
  # units are one test per binary (api 4 s, notifications 11 s, phase3 6 s,
  # the unit binary 2.7 s), so serial cargo costs their sum (~84 s) on any
  # core count. Each binary's tests already isolate themselves (a fresh
  # tempfile::tempdir per test, or std::env::temp_dir), so overlapping
  # binaries that cargo would otherwise run back-to-back is safe.
  #
  # Compilation is still cargo's single entry point through scripts/cargo.sh
  # (`cargo test --no-run`), so the build output, the locked resolution and
  # clippy/fmt are unchanged. The raw.log layout is the libtest text cargo
  # prints for the same binaries (a `Running <exe>` line and the binary's own
  # output, in cargo's crate order, with a final aggregate `test result:`
  # line so the parser's engine-total check sees the same totals).
  #
  # RUST_BIN_JOBS (env, default CARGO_JOBS) bounds the binaries in flight;
  # RUST_TEST_THREADS (env, default 2) is libtest's --test-threads value.
  local out=$1
  printf '@@SUITE-BEGIN@@ rust\n' >> "$out"
  local start=$EPOCHREALTIME
  local no_run_out build_rc=0
  no_run_out=$(mktemp "$RUN_DIR/rust-norun.XXXXXX")
  timeout -k 30s "${TIMEOUT_S}s" scripts/cargo.sh test --locked --no-run > "$no_run_out" 2>&1 || build_rc=$?
  cat "$no_run_out" >> "$out"
  rm -f "$no_run_out"
  if [ "$build_rc" -ne 0 ]; then
    printf '@@SUITE-END@@ rust rc=%s wall=%s\n' "$build_rc" "$(wall_s "$start" "$EPOCHREALTIME")" >> "$out"
    return 0
  fi
  # The binaries and their run order: the unit binary first, then the
  # integration binaries in cargo's crate order (alphabetical).
  local plan
  local rust_suffix=""
  plan=$(timeout -k 30s "${TIMEOUT_S}s" scripts/cargo.sh test --locked --no-run --message-format=json 2>/dev/null \
    | TARGET_DIR="$PWD/target" python3 -c 'import json,os,sys
seen=[]
for line in sys.stdin:
    try: m=json.loads(line)
    except Exception: continue
    if m.get("reason")=="compiler-artifact" and m.get("profile",{}).get("test") and m.get("executable"):
        name=m.get("target",{}).get("name","")
        args=m.get("profile",{}).get("test_args") or []
        # cargo ran inside the Rust image and named /work/target/...; the
        # same file is the checkout target dir on this host (scripts/cargo.sh
        # bind-mounts the checkout at /work).
        exe=m["executable"]
        i=exe.find("/target/")
        if i >= 0:
            exe=os.environ["TARGET_DIR"] + exe[i+len("/target"):]
        if os.path.isabs(exe) and os.access(exe, os.X_OK):
            key=(0 if name=="platform_gateway" else 1, name)
            seen.append((key, name, exe, " ".join(args)))
for _, name, exe, args in sorted(seen):
    print(f"{name}\t{exe}\t{args}")' )
  if [ -z "$plan" ]; then
    # Fall back to cargo itself when the JSON build did not name binaries.
    local wall_rc=0
    timeout -k 30s "${TIMEOUT_S}s" scripts/cargo.sh test --locked -- --test-threads="$RUST_TEST_THREADS" >> "$out" 2>&1 || wall_rc=$?
    printf '@@SUITE-END@@ rust rc=%s wall=%s\n' "$wall_rc" "$(wall_s "$start" "$EPOCHREALTIME")" >> "$out"
    return 0
  fi
  local fragdir; fragdir=$(mktemp -d "$RUN_DIR/rust-frag.XXXXXX")
  : > "$fragdir/totals"
  local i=0 name exe test_args
  while IFS=$'\t' read -r name exe test_args; do
    [ -n "$exe" ] || continue
    i=$((i + 1))
    (
      set +e
      local targs=()
      [ -n "$test_args" ] && IFS=' ' read -r -a targs <<< "$test_args"
      # A "Running" line is printed now so a crash before libtest's own
      # "running N tests" line is still bracketed as that binary. The
      # binary's own output follows verbatim.
      printf '     Running %s (%s)\n' "$name" "$exe" > "$fragdir/$(printf '%03d' $i)"
      # TZ=UTC: the host timezone is part of the suite's input (cron
      # schedules are read in it; scripts/cargo.sh's image has no
      # /etc/localtime so it always read UTC). Run the binaries the same way
      # so the suite is independent of the reviewing host's clock settings.
      TZ=UTC timeout -k 10s "${TIMEOUT_S}s" "$exe" "${targs[@]}" --test-threads="$RUST_TEST_THREADS" \
        >> "$fragdir/$(printf '%03d' $i)" 2>&1
      echo $? > "$fragdir/$(printf '%03d' $i).rc"
    ) &
    if [ "$i" -ge "$RUST_BIN_JOBS" ]; then wait -n || true; fi
  done <<< "$plan"
  wait
  local agg_rc=0 n=0 totals_pass=0 totals_fail=0 totals_ign=0
  while IFS=$'\t' read -r name exe test_args; do
    [ -n "$exe" ] || continue
    n=$((n + 1))
    local f; f=$(printf '%s/%03d' "$fragdir" "$n")
    cat "$f" >> "$out" 2>/dev/null || true
    printf '\n' >> "$out"
    local brc=1; [ -f "$f.rc" ] && brc=$(cat "$f.rc")
    [ "$agg_rc" -eq 0 ] && agg_rc=$brc
    # Sum each binary's libtest result line for the aggregate line below.
    awk '/^test result: / { p=$4; f=$6; i=$8; print p, f, i }' "$f" 2>/dev/null >> "$fragdir/totals"
  done <<< "$plan"
  totals_pass=$(awk '{p+=$1} END{print p+0}' "$fragdir/totals")
  totals_fail=$(awk '{f+=$2} END{print f+0}' "$fragdir/totals")
  totals_ign=$(awk '{i+=$3} END{print i+0}' "$fragdir/totals")
  printf 'test result: %s. %s passed; %s failed; %s ignored;\n' \
    "$([ "$totals_fail" -eq 0 ] && echo ok || echo FAILED)" "$totals_pass" "$totals_fail" "$totals_ign" >> "$out"
  rm -rf -- "$fragdir"
  printf '@@SUITE-END@@ rust rc=%s wall=%s\n' "$agg_rc" "$(wall_s "$start" "$EPOCHREALTIME")" >> "$out"
}
run_one() {
  # run_one <suite-name> <command...>
  local name=$1; shift
  run_one_to "$name" "$RAW_LOG" "$@"
}

# --- execution step start (offline harness replaces between these markers) ---
# Launch order for the fan-out (also the order fragments are concatenated
# into raw.log; the parser is order-insensitive within the segment).
# Longest predicted groups/shards first (longest-processing-time packing
# against the E2E_JOBS semaphore), from the measured group seconds in
# run-20261223T173029-82738 (and earlier runs): the two real-restic shards
# (~36 s, ~24 s), the ~24-26 s groups, then the seconds-long tail. The
# fan-out launches in list order, so a long shard placed late starts only
# after a slot frees and alone sets the makespan: with the measured times
# below the LPT makespan is ~47 s at 6 jobs against ~69 s for an unsorted
# order (measured 2026-12-23). Keep this list sorted by predicted seconds.
# Shard names are from run.py SHARDS; the shards of each module (phase4,
# gateway, notifications, phase3, releases, backups) partition that module
# exactly once, which the per-run test count in summary.txt verifies.
#
# The minute-boundary shards are deliberately NOT in the default full run:
# they each wait out a real UTC minute (a `* * * * *` schedule, or a
# scheduled job's 30 s wake lead), so they alone set the run's wall at
# ~120-180 s while everything else finishes in under a minute. They are the
# `slow` suite (`scripts/test.sh --suite slow`), run when a change touches
# the cron/scheduler seam (src/cron.rs, src/backup.rs, src/lifecycle.rs's
# reconciler/wake logic, src/resources.rs's scheduled_jobs/next_wake_at, the
# e2e harness/runner, or the release/backups flow) — see the README and
# CONTRIBUTING for the rule. The fast full run still runs every other test
# exactly once; `--suite e2e <name>` still selects any slow shard by name.
# tests/runner/harness.sh's slow-tier guard asserts this partition equals the
# minute-aligned tests (a new wall-clock test cannot land in the default run
# by accident, nor a slow test be promoted out of the tier unnoticed).
E2E_GROUPS_SLOW=(phase4-scheduled-reconcile backups-scheduled phase4-scheduled-gated phase4-scheduled-timezone phase4-scheduled-close backups-restore phase4-scheduled-monitor phase4-scheduled-native-log phase4-scheduled-default)
E2E_GROUPS_FAST=(backups-restic-recovery phase3-rest backups-restic-identity phase10 gateway-pb2 notifications-delivery phase4-memory platform gateway-rest phase5 phase3-eviction releases-interrupted phase4-egress releases-rest runtimes launcher hostnames mail clientaddress stockcompat backups-rest dashboard notifications-rest)
E2E_GROUPS_ALL=("${E2E_GROUPS_SLOW[@]}" "${E2E_GROUPS_FAST[@]}")

run_e2e_to() {
  # run_e2e_to <outfile> [group ...]: the e2e suite as one @@ segment.
  # The test image is built once (E2E_BUILD_ONLY), then each group runs in
  # its own container (E2E_SKIP_BUILD) with at most E2E_JOBS concurrently.
  # Groups are isolated by container (PID/network namespaces, a fresh tmpfs
  # /data, dynamically allocated loopback ports), so the /proc scans and
  # per-group temp dirs inside the tests cannot see each other — the same
  # isolation the serial single-container run relied on between groups.
  # Group outputs are concatenated in canonical order into <outfile>.
  local out=$1; shift
  local groups=("$@")
  [ "${#groups[@]}" -gt 0 ] || groups=("${E2E_GROUPS_FAST[@]}")
  local jobs=$E2E_JOBS
  [ "$jobs" -le "${#groups[@]}" ] || jobs=${#groups[@]}
  printf '@@SUITE-BEGIN@@ e2e\n' >> "$out"
  local start=$EPOCHREALTIME build_rc=0
  E2E_BUILD_ONLY=1 timeout -k 30s "${TIMEOUT_S}s" scripts/e2e.sh >> "$out" 2>&1 || build_rc=$?
  # Signal "build finished" so the cargo lane (full runs) can start
  # overlapping the fan-out below without overlapping the build itself.
  if [ "$build_rc" -eq 0 ] && [ -n "${E2E_BUILD_DONE_FLAG:-}" ]; then
    : > "$E2E_BUILD_DONE_FLAG"
  fi
  if [ "$build_rc" -ne 0 ]; then
    printf '@@SUITE-END@@ e2e rc=%s wall=%s\n' "$build_rc" "$(wall_s "$start" "$EPOCHREALTIME")" >> "$out"
    return 0
  fi
  local fragdir; fragdir=$(mktemp -d "$RUN_DIR/e2e-frag.XXXXXX")
  local running=0 g
  for g in "${groups[@]}"; do
    ( E2E_SKIP_BUILD=1 timeout -k 30s "${TIMEOUT_S}s" scripts/e2e.sh "$g" \
        > "$fragdir/$g.log" 2>&1; echo $? > "$fragdir/$g.rc" ) &
    running=$((running + 1))
    if [ "$running" -ge "$jobs" ]; then wait -n || true; running=$((running - 1)); fi
  done
  wait
  local agg_rc=0 timed_out=0
  for g in "${groups[@]}"; do
    [ -f "$fragdir/$g.log" ] && cat "$fragdir/$g.log" >> "$out"
    local grc=1
    [ -f "$fragdir/$g.rc" ] && grc=$(cat "$fragdir/$g.rc")
    case "$grc" in *[!0-9]*|'') grc=1 ;; esac
    if [ "$grc" -eq 124 ] || [ "$grc" -eq 137 ]; then timed_out=1; fi
    [ "$agg_rc" -eq 0 ] && agg_rc=$grc
  done
  if [ "$timed_out" -eq 1 ]; then
    printf '@@TIMEOUT@@ e2e killed after %ss; check for leftover containers (docker ps)\n' "$TIMEOUT_S" >> "$out"
  fi
  printf '@@SUITE-END@@ e2e rc=%s wall=%s\n' "$agg_rc" "$(wall_s "$start" "$EPOCHREALTIME")" >> "$out"
  rm -rf -- "$fragdir"
}

run_parallel_phases() {
  # Full run, three lanes overlapping (fragments are appended to raw.log in
  # canonical suite order afterwards, so the parser input is identical in
  # layout to the sequential run):
  #   e2e lane: build once, then the per-group fan-out.
  #   contract lane: a light static-check container alongside everything.
  #   cargo lane: fmt -> clippy -> rust, serial inside the lane (shared
  #     cargo target dir / lock), starting when the e2e *build* finishes
  #     (E2E_BUILD_DONE_FLAG) and overlapping the fan-out. It does not
  #     overlap the build: a cold release compile saturates every core.
  #     Overlapping the fan-out became safe when the log-flood test in
  #     src/logs.rs stopped depending on wall-clock speed: it previously
  #     admitted 4,412,905 bytes under load (measured 2026-12-11) because
  #     the bucket refills with elapsed time; it now injects a frozen
  #     clock, so admitted bytes equal the burst under any load. The
  #     scheduled e2e shards that dominate fan-out wall time are mostly
  #     asleep at a minute boundary, so the cargo lane's CPU bursts do
  #     not materially slow them. The lane is also capped to the cores
  #     left over by the e2e degree (CARGO_JOBS), so its compile bursts
  #     cannot saturate the host under the containers. TEST_PARALLEL=0
  #     keeps the old fully serial behaviour for comparison.
  local fragdir; fragdir=$(mktemp -d "$RUN_DIR/frag.XXXXXX")
  local pid_cargo pid_contract pid_e2e
  export E2E_BUILD_DONE_FLAG="$fragdir/e2e-build.done"
  run_e2e_to "$fragdir/e2e.log" &
  pid_e2e=$!
  run_one_to contract "$fragdir/contract.log" scripts/check.sh &
  pid_contract=$!
  (
    while [ ! -e "$E2E_BUILD_DONE_FLAG" ] && kill -0 "$pid_e2e" 2>/dev/null; do
      sleep 0.2
    done
    run_one_to fmt "$fragdir/fmt.log" scripts/cargo.sh fmt --all --check
    CARGO_BUILD_JOBS=$CARGO_JOBS run_one_to clippy "$fragdir/clippy.log" scripts/cargo.sh clippy --locked --all-targets -- -D warnings
    CARGO_BUILD_JOBS=$CARGO_JOBS run_rust_lane_parallel "$fragdir/rust.log"
  ) &
  pid_cargo=$!
  # Best-effort: on interrupt, stop the lane shells (their timeout/docker
  # children share the terminal's process group and receive the signal
  # directly; check `docker ps` for leftovers afterwards, as before).
  trap "kill $pid_cargo $pid_contract $pid_e2e 2>/dev/null || true" INT TERM
  wait "$pid_cargo" || true
  wait "$pid_contract" || true
  wait "$pid_e2e" || true
  trap - INT TERM
  unset E2E_BUILD_DONE_FLAG
  cat "$fragdir/fmt.log" "$fragdir/clippy.log" "$fragdir/rust.log" \
      "$fragdir/contract.log" "$fragdir/e2e.log" >> "$RAW_LOG"
  rm -rf -- "$fragdir"
}

run_suites() {
  if [ "$SUITE" = all ] && [ "$PARALLEL" -eq 1 ]; then
    run_parallel_phases
    return 0
  fi
  if [ "$SUITE" = all ]; then
    run_one fmt scripts/cargo.sh fmt --all --check
    run_one clippy scripts/cargo.sh clippy --locked --all-targets -- -D warnings
  fi
  case "$SUITE" in
    all|rust)
      if [ "$EXACT" -eq 1 ]; then
        run_one rust scripts/cargo.sh test --locked "${FILTER[@]}" -- --exact --test-threads="$RUST_TEST_THREADS"
      elif [ "${#FILTER[@]}" -gt 0 ]; then
        run_one rust scripts/cargo.sh test --locked "${FILTER[@]}" -- --test-threads="$RUST_TEST_THREADS"
      elif [ -n "${TEST_RUST_BIN_JOBS:-}" ] && [ "${TEST_RUST_BIN_JOBS:-1}" -eq 1 ]; then
        run_one rust scripts/cargo.sh test --locked -- --test-threads="$RUST_TEST_THREADS"
      else
        run_rust_lane_parallel "$RAW_LOG"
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
      local n_groups=${#FILTER[@]}
      [ "$n_groups" -gt 0 ] || n_groups=${#E2E_GROUPS_FAST[@]}
      if [ "$PARALLEL" -eq 1 ] && [ "$E2E_JOBS" -gt 1 ] && [ "$n_groups" -gt 1 ]; then
        run_e2e_to "$RAW_LOG" "${FILTER[@]}"
      elif [ "${#FILTER[@]}" -gt 0 ] && [ "$SUITE" = e2e ]; then
        run_one e2e scripts/e2e.sh "${FILTER[@]}"
      else
        run_one e2e scripts/e2e.sh
      fi ;;
    slow)
      # The minute-boundary tier: the same e2e fan-out, restricted to the
      # shards whose tests wait on a real UTC minute (E2E_GROUPS_SLOW). A
      # filter narrows the tier by shard name; with none the whole tier runs.
      local slow_groups=("${E2E_GROUPS_SLOW[@]}")
      [ "${#FILTER[@]}" -gt 0 ] && slow_groups=("${FILTER[@]}")
      local n_slow=${#slow_groups[@]}
      if [ "$PARALLEL" -eq 1 ] && [ "$E2E_JOBS" -gt 1 ] && [ "$n_slow" -gt 1 ]; then
        run_e2e_to "$RAW_LOG" "${slow_groups[@]}"
      else
        run_one e2e scripts/e2e.sh "${slow_groups[@]}"
      fi ;;
  esac
}
# --- execution step end ---

: > "$RAW_LOG"
RUN_START=$EPOCHREALTIME
run_suites
printf 'runner_wall_s=%s\n' "$(wall_s "$RUN_START" "$EPOCHREALTIME")" >> "$RUN_DIR/meta.txt"

parser_rc=0
python3 "$(dirname "$0")/test_report.py" "$RUN_DIR" || parser_rc=$?
if [ -f "$RUN_DIR/summary.txt" ]; then
  cat "$RUN_DIR/summary.txt"
else
  echo "test.sh: report generation failed (rc=$parser_rc); raw log: $RAW_LOG" >&2
  exit 1
fi
exit "$parser_rc"
