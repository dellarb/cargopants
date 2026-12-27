#!/usr/bin/env bash
# Offline harness for scripts/test.sh and scripts/test_report.py.
#
# It copies the real runner, replaces ONLY its execution step (the region
# between the `--- execution step start/end ---` markers) with a step that
# copies a fixture to raw.log, and asserts the output files the card
# requires for each fixture. No engine, container or network is touched, so
# a design defect is found here rather than in the repository's own suite.
#
# Fixtures (tests/runner/fixtures):
#   clean.raw     a genuine captured segment, trimmed to 3 passing tests
#   crash.raw     a mid-run assertion failure with source location
#   death.raw     a bracket opened but never closed: the runner died
#   drift.raw     the engine's own total disagrees with the records seen
#   interleaved.raw  a zero-test binary's Running line arrives back to back with the
#                    next binary's, before either has printed test output
#   suite-error.raw  the suite was killed before its END marker arrived
#
# Usage: tests/runner/harness.sh [fixture ...]   (default: all)
# Exit: 0 all assertions hold, 1 a design defect, 2 usage/setup error.
set -euo pipefail
cd "$(dirname "$0")/../.."

REPO=$PWD
RUNNER=$REPO/scripts/test.sh
FIXTURES=$REPO/tests/runner/fixtures
WORK=$(mktemp -d "${TMPDIR:-/tmp}/runner-harness.XXXXXX")
trap 'rm -rf -- "$WORK"' EXIT

[ -f "$RUNNER" ] || { echo "harness: missing $RUNNER" >&2; exit 2; }
[ -f "$REPO/scripts/test_report.py" ] || { echo "harness: missing test_report.py" >&2; exit 2; }

# A runner that reports a suite failure must not abort the harness.
run_fixture() {
  local fixture=$1 out_dir log_root rc=0
  out_dir=$WORK/$fixture
  log_root=$out_dir/logs
  mkdir -p "$out_dir/scripts"
  cp "$REPO/scripts/test_report.py" "$REPO/scripts/test_resources.sh" "$out_dir/scripts/"

  # Copy the runner and swap only the execution step for a fixture copy.
  awk -v fx="$FIXTURES/$fixture.raw" '
    /^# --- execution step start/ {
      print
      # The runner truncates raw.log just before calling run_suites, so the
      # fixture copy must be the execution step itself, not sit before it.
      print "run_suites() { cp " fx " \"$RAW_LOG\"; }"
      skipping = 1
      next
    }
    /^# --- execution step end ---/ { skipping = 0; print; next }
    skipping { next }
    { print }
  ' "$RUNNER" > "$out_dir/scripts/test.sh"
  chmod +x "$out_dir/scripts/test.sh"

  # The copied runner cds to its own parent; keep git/logs inside the sandbox.
  ( cd "$out_dir" && TEST_LOG_DIR="$log_root" scripts/test.sh ) > "$out_dir/stdout.txt" 2>&1 || rc=$?
  printf '%s' "$rc" > "$out_dir/rc"
}

# assert_contains <file> <regex> <label>; records a failure instead of exiting
FAILS=0
assert_contains() {
  local file=$1 pattern=$2 label=$3
  if [ ! -f "$file" ]; then
    echo "  FAIL $label: missing $file"; FAILS=$((FAILS + 1)); return
  fi
  if ! grep -Eq -- "$pattern" "$file"; then
    echo "  FAIL $label: no /$pattern/ in $(basename "$file")"; FAILS=$((FAILS + 1)); return
  fi
  echo "  ok   $label"
}
assert_not_contains() {
  local file=$1 pattern=$2 label=$3
  if [ -f "$file" ] && grep -Eq -- "$pattern" "$file"; then
    echo "  FAIL $label: unexpected /$pattern/ in $(basename "$file")"; FAILS=$((FAILS + 1)); return
  fi
  echo "  ok   $label"
}
assert_file() {
  local path=$1 label=$2
  if [ -e "$path" ]; then echo "  ok   $label"; else
    echo "  FAIL $label: missing ${path##*/}"; FAILS=$((FAILS + 1)); fi
}

# Every run, however it ends, must leave the run-folder contract in place.
assert_run_folder() {
  local d=$1 rc
  rc=$(cat "$d/rc")
  assert_file "$d/logs/latest" "latest link exists"
  local run=$d/logs/$(readlink "$d/logs/latest")
  echo "$run" > "$d/run_dir"
  for f in summary.txt failures.txt raw.log tests.txt meta.txt; do
    assert_file "$run/$f" "run folder has $f"
  done
  assert_file "$run/detail" "run folder has detail/"
  assert_file "$d/logs/history.tsv" "append-only history.tsv"
  assert_contains "$run/meta.txt" '^git_sha=' "meta records git sha"
  assert_contains "$run/meta.txt" '^git_dirty=' "meta records dirty state"
  assert_contains "$run/summary.txt" '^RESULT (PASS|FAIL)$' "summary states a result"
  assert_contains "$d/stdout.txt" 'Read failures.txt first' "stdout carries the read-from-disk rule"
}

check_clean() {
  local d=$WORK/clean run rc
  run_fixture clean
  echo "clean:"
  assert_run_folder "$d"
  rc=$(cat "$d/rc")
  run=$(cat "$d/run_dir")
  [ "$rc" = 0 ] || { echo "  FAIL exit code $rc, expected 0"; FAILS=$((FAILS + 1)); }
  assert_contains "$run/summary.txt" '^TOTAL pass=3 fail=0 error=0' "3 passes, no failures"
  assert_contains "$run/summary.txt" '^RESULT PASS$' "RESULT PASS printed"
  assert_not_contains "$run/summary.txt" 'COUNT MISMATCH' "no count mismatch"
  assert_contains "$run/tests.txt" 'access::tests::admin_ui_values' "tests.txt lists a test"
  assert_contains "$run/tests.txt" '^rust' "tests.txt row carries the suite name"
  assert_file "$run/detail/rust/access_tests_admin_ui_values.log" "per-test detail log written"
}

check_crash() {
  local d=$WORK/crash run rc
  run_fixture crash
  echo "crash:"
  assert_run_folder "$d"
  rc=$(cat "$d/rc")
  run=$(cat "$d/run_dir")
  [ "$rc" = 1 ] || { echo "  FAIL exit code $rc, expected 1"; FAILS=$((FAILS + 1)); }
  assert_contains "$run/summary.txt" '^TOTAL pass=1 fail=1 error=0' "one pass, one failure"
  assert_contains "$run/summary.txt" '^RESULT FAIL$' "RESULT FAIL printed"
  assert_contains "$run/summary.txt" 'Phase3|phase3|boom_in_the_middle' "summary names the failure inline"
  assert_contains "$run/failures.txt" 'boom_in_the_middle' "failures.txt names the test"
  assert_contains "$run/failures.txt" 'tests/phase3\.rs:42' "failure carries the source line"
  assert_contains "$run/failures.txt" 'expected 3, got 4' "failure carries the assertion message"
  assert_contains "$run/detail/rust/access_tests_boom_in_the_middle.log" 'panicked at' "detail log keeps the engine text"
  assert_contains "$run/detail/rust/access_tests_boom_in_the_middle.log" 'NOTE access::tests::boom_in_the_middle' "note() lands in that test's log"
  assert_contains "$run/summary.txt" 'rust:access::tests::boom_in_the_middle tests/phase3\.rs:42' "summary names failure and line inline"
}

check_death() {
  local d=$WORK/death run rc
  run_fixture death
  echo "runner death:"
  assert_run_folder "$d"
  rc=$(cat "$d/rc")  run=$(cat "$d/run_dir")
  [ "$rc" = 1 ] || { echo "  FAIL exit code $rc, expected 1"; FAILS=$((FAILS + 1)); }
  assert_contains "$run/summary.txt" '^TOTAL pass=1 fail=0 error=1' "unclosed bracket is an error, not a pass"
  assert_contains "$run/summary.txt" '^RESULT FAIL$' "RESULT FAIL printed"
  assert_contains "$run/failures.txt" 'CRASH:src/lib\.rs' "dead binary is a standalone CRASH record"
  assert_contains "$run/failures.txt" 'tests/sessions\.rs:118' "error carries the engine's last frame"
  assert_contains "$run/summary.txt" 'COUNT MISMATCH' "short record set is flagged as drift"
  assert_file "$run/detail/rust/CRASH_src_lib.rs.log" "crash gets its own detail log"
}

check_drift() {
  local d=$WORK/drift run rc
  run_fixture drift
  echo "count drift:"
  assert_run_folder "$d"
  rc=$(cat "$d/rc")
  run=$(cat "$d/run_dir")
  [ "$rc" = 1 ] || { echo "  FAIL exit code $rc, expected 1"; FAILS=$((FAILS + 1)); }
  assert_contains "$run/summary.txt" 'COUNT MISMATCH' "missing tests are flagged as drift"
  assert_contains "$run/summary.txt" '^RESULT FAIL$' "RESULT FAIL printed despite rc=0"
  # The passing test must not absorb the missing one, nor the other way round.
  # Column 3 is the status; grep -E has no \t, so allow any single separator.
  assert_contains "$run/tests.txt" '^rust.access::tests::admin_ui_values.PASS' "the test that ran stays a pass"
}

# A zero-test binary between two others must not be charged with the next
# binary's tests (a real log has src/main.rs between src/lib.rs and tests/api.rs).
check_interleaved() {
  local d=$WORK/interleaved run rc
  run_fixture interleaved
  echo "interleaved binaries:"
  assert_run_folder "$d"
  rc=$(cat "$d/rc")
  run=$(cat "$d/run_dir")
  [ "$rc" = 0 ] || { echo "  FAIL exit code $rc, expected 0"; FAILS=$((FAILS + 1)); }
  assert_contains "$run/summary.txt" '^TOTAL pass=3 fail=0 error=0' "both binaries' tests are counted once"
  assert_contains "$run/summary.txt" '^RESULT PASS$' "RESULT PASS printed"
  assert_not_contains "$run/summary.txt" 'COUNT MISMATCH' "a zero-test result is not charged to its successor"
  assert_contains "$run/tests.txt" '^rust.api::tests::scopes_are_enforced.PASS' "tests stay with the binary that ran them"
}

# A suite killed before its END marker is an ERROR, never a silent pass.
check_suite_error() {
  local d=$WORK/suite-error run rc
  run_fixture suite-error
  echo "suite error (no END marker):"
  assert_run_folder "$d"
  rc=$(cat "$d/rc")
  run=$(cat "$d/run_dir")
  [ "$rc" = 1 ] || { echo "  FAIL exit code $rc, expected 1"; FAILS=$((FAILS + 1)); }
  assert_contains "$run/summary.txt" '^TOTAL pass=1 fail=0 error=[12]' "killed suite is an error"
  assert_contains "$run/summary.txt" '^RESULT FAIL$' "RESULT FAIL printed"
  assert_contains "$run/failures.txt" 'SUITE-INCOMPLETE' "failures.txt records the incomplete suite"
  # The test that did report keeps its PASS; it is not blamed for the crash.
  assert_contains "$run/tests.txt" '^rust.access::tests::admin_ui_values.PASS' "reported test keeps its PASS"
}

# --last and --full read the newest run without re-running.
check_readback() {
  local d=$WORK/readback run dir_before dir_after
  run_fixture crash
  echo "readback (--last, --full):"
  d=$WORK/crash
  assert_run_folder "$d"
  run=$(cat "$d/run_dir")
  dir_before=$(ls -1d "$d"/logs/run-* | wc -l)
  ( cd "$d" && TEST_LOG_DIR="$d/logs" scripts/test.sh --last ) > "$d/last.txt" 2>&1 || true
  dir_after=$(ls -1d "$d"/logs/run-* | wc -l)
  assert_contains "$d/last.txt" '^RESULT FAIL$' "--last reprints the summary"
  [ "$dir_before" = "$dir_after" ] \
    && echo "  ok   --last started no new run" \
    || { echo "  FAIL --last created a run ($dir_before -> $dir_after)"; FAILS=$((FAILS + 1)); }
  ( cd "$d" && TEST_LOG_DIR="$d/logs" scripts/test.sh --full access::tests::boom_in_the_middle ) \
    > "$d/full.txt" 2>&1 || true
  assert_contains "$d/full.txt" 'panicked at' "--full shows one test's log"
  ( cd "$d" && TEST_LOG_DIR="$d/logs" scripts/test.sh --full rust:access::tests::boom_in_the_middle ) \
    > "$d/full2.txt" 2>&1 || true
  assert_contains "$d/full2.txt" 'panicked at' "--full accepts <suite>:<test-id>"
  # An unknown id is a usage error, not an empty success.
  local rc_unknown=0
  ( cd "$d" && TEST_LOG_DIR="$d/logs" scripts/test.sh --full no_such_test ) \
    > "$d/full3.txt" 2>&1 || rc_unknown=$?
  [ "$rc_unknown" = 2 ] \
    && echo "  ok   --full rejects an unknown id (rc=2)" \
    || { echo "  FAIL --full unknown id rc=$rc_unknown, expected 2"; FAILS=$((FAILS + 1)); }
}

# --prune --keep N removes old runs but always keeps the newest one.
check_prune() {
  local d=$WORK/prune n i after
  run_fixture clean
  d=$WORK/clean
  assert_run_folder "$d" >/dev/null
  # Realistic, sortable run dir names: run-<UTC timestamp>-<pid>. Older
  # ids sort below the fixture run, as a real run folder would.
  local i
  for i in 0 1 2; do mkdir -p "$d/logs/run-1999010${i}T000000-1"; done
  n=$(ls -1d "$d"/logs/run-* | wc -l)
  echo "prune (--keep):"
  ( cd "$d" && TEST_LOG_DIR="$d/logs" scripts/test.sh --prune --keep 2 ) > "$d/prune.txt" 2>&1 || true
  after=$(ls -1d "$d"/logs/run-* | wc -l)
  [ "$after" = 2 ] \
    && echo "  ok   --prune --keep 2 left 2 of $n runs" \
    || { echo "  FAIL --prune --keep 2 left $after of $n runs"; FAILS=$((FAILS + 1)); }
  assert_file "$d/logs/latest/summary.txt" "prune keeps the latest run"
  ( cd "$d" && TEST_LOG_DIR="$d/logs" scripts/test.sh --prune ) > "$d/prune2.txt" 2>&1 || true
  assert_contains "$d/prune2.txt" '--keep' "--prune without --keep is a usage error"
}

# The slow tier must be exactly the minute-aligned e2e tests, and the
# fast/slow partition must cover every run.py shard once: a new wall-clock
# test cannot land in the default run by accident, and a slow test cannot be
# promoted out of the tier unnoticed. Pure bash/awk: the harness stays
# offline and dependency-free.
check_tier() {
  local d=$1
  echo "slow tier:"
  local script=$REPO/scripts/test.sh
  local slow fast all_shards want dupes missing s
  slow=$(sed -n 's/^E2E_GROUPS_SLOW=(\(.*\))$/\1/p' "$script")
  fast=$(sed -n 's/^E2E_GROUPS_FAST=(\(.*\))$/\1/p' "$script")
  [ -n "$slow" ] && [ -n "$fast" ] \
    && echo "  ok   E2E_GROUPS_SLOW/FAST are defined" \
    || { echo "  FAIL E2E_GROUPS_SLOW/FAST missing"; FAILS=$((FAILS + 1)); }
  # Every shard named in run.py SHARDS (the fan-out names, quoted keys at
  # four-space indent inside the SHARDS block) is in exactly one tier.
  all_shards=$(sed -n '/^SHARDS = {/,/^}/s/^    "\([a-z0-9-]*\)":.*/\1/p' "$REPO/tests/e2e/run.py")
  [ -n "$all_shards" ] \
    && echo "  ok   run.py SHARDS names are readable" \
    || { echo "  FAIL could not read run.py SHARDS"; FAILS=$((FAILS + 1)); }
  dupes=$(printf '%s\n' $slow $fast | sort | uniq -d)
  [ -z "$dupes" ] \
    && echo "  ok   no shard appears in both tiers" \
    || { echo "  FAIL shard in both tiers: $dupes"; FAILS=$((FAILS + 1)); }
  missing=$(for s in $all_shards; do case " $slow $fast " in *" $s "*) ;; *) echo "$s";; esac; done)
  [ -z "$missing" ] \
    && echo "  ok   every run.py shard is in a tier" \
    || { echo "  FAIL shard in no tier: $missing"; FAILS=$((FAILS + 1)); }
  # The slow tier is exactly the minute-aligned tests: the phase4
  # ScheduledJobs tests calling due_after() and the backups tests that
  # schedule a `* * * * *` archive (self.schedule()/wait_for_archive()).
  want=$(awk '/^class ScheduledJobs/{inc=1} /^class /&&!/^class ScheduledJobs/{inc=0}
      inc && /    def test_/{name=$0; sub(/^    def /,"",name); sub(/\(.*/,"",name)}
      inc && /due_after\(/{
        if (name ~ /^test_default_off/) print "phase4-scheduled-default";
        else if (name ~ /^test_wake_monitor/) print "phase4-scheduled-monitor";
        else if (name ~ /^test_sleep_allowed/) print "phase4-scheduled-gated";
        else if (name ~ /^test_a_native_log/) print "phase4-scheduled-native-log";
        else if (name ~ /^test_a_schedule_started/) print "phase4-scheduled-close";
        else if (name ~ /^test_runtime_jobs/) print "phase4-scheduled-reconcile";
        else if (name ~ /^test_a_cron_timezone/) print "phase4-scheduled-timezone";
      }' "$REPO/tests/e2e/test_phase4.py"; \
    awk '/^class LocalBackups/{inc=1} /^class /&&!/^class LocalBackups/{inc=0}
      inc && /    def test_/{name=$0; sub(/^    def /,"",name); sub(/\(.*/,"",name)}
      inc && /^            .*(self\.schedule\(|wait_for_archive\()/ && !/enabled=False/ && !(name in seen){
        seen[name] = 1;
        print (name == "test_scheduled_backup_and_restore_round_trip" ? "backups-scheduled" : "backups-restore")
      }' "$REPO/tests/e2e/test_backups.py")
  [ "$(printf '%s\n' $slow | sort)" = "$(printf '%s\n' $want | sort)" ] \
    && echo "  ok   slow tier is exactly the minute-aligned tests" \
    || { echo "  FAIL slow tier ($slow) != minute-aligned tests ($want)"; FAILS=$((FAILS + 1)); }
  # A new method must not silently fall out of a sharded module.
  python3 - <<'PYTHON'
import ast
from pathlib import Path

root = Path("tests/e2e")
tree = ast.parse((root / "run.py").read_text())
shards = next(ast.literal_eval(node.value) for node in tree.body
              if isinstance(node, ast.Assign) and node.targets[0].id == "SHARDS")
classes = ast.parse((root / "test_runtimes.py").read_text()).body
expected = sorted(f"{cls.name}.{method.name}" for cls in classes if isinstance(cls, ast.ClassDef)
                  for method in cls.body if isinstance(method, ast.FunctionDef) and method.name.startswith("test_"))
actual = sorted(name for module, names in shards.values() if module == "test_runtimes" for name in names)
if actual != expected:
    raise SystemExit(f"runtime shards differ from test discovery: {actual} vs {expected}")
PYTHON
  # --suite validation accepts `slow` and rejects an unknown name.
  local rc=0
  ( cd "$d" && TEST_LOG_DIR="$d/logs" "$REPO/scripts/test.sh" --suite nope ) > /dev/null 2>&1 || rc=$?
  [ "$rc" = 2 ] && echo "  ok   --suite rejects an unknown name" \
    || { echo "  FAIL --suite unknown name rc=$rc, expected 2"; FAILS=$((FAILS + 1)); }
  grep -q 'all|rust|contract|e2e|slow' "$script" \
    && echo "  ok   --suite accepts slow" \
    || { echo "  FAIL --suite does not accept slow"; FAILS=$((FAILS + 1)); }
}

WANT=("$@")
[ "${#WANT[@]}" -gt 0 ] || WANT=(clean crash death drift interleaved suiteerror readback prune tier)
for w in "${WANT[@]}"; do
  case $w in
    clean) check_clean ;;
    crash) check_crash ;;
    death) check_death ;;
    drift) check_drift ;;
    interleaved) check_interleaved ;;
    suiteerror) check_suite_error ;;
    prune) check_prune ;;
    readback) check_readback ;;
    tier) check_tier "$WORK" ;;
    *) echo "harness: unknown fixture $w" >&2; exit 2 ;;
  esac
done

echo
if [ "$FAILS" -eq 0 ]; then
  echo "harness: PASS (${WANT[*]})"
  exit 0
fi
echo "harness: FAIL ($FAILS assertion(s))"
exit 1
