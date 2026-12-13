# Test-suite performance

How the full suite (`scripts/test.sh`) spends its wall time, what was
changed to reduce it, what deliberately stays serial, and what still needs
a human decision. Numbers are from this development host unless stated:
6 CPUs, 20,480,004 kB RAM, x86_64, Docker 29.10.1, Rust 1.90 (pinned
image), disk on `/dev/sdc`. Other tenants share the host, so absolute
times vary run to run; the comparisons below are same-host, warm-cache
unless stated. Per-run detail (including every number here) is in
`build/test-logs/`: `meta.txt` records SHA, dirty state, detected sizing
and per-suite walls; `history.tsv` is the append-only ledger;
`tests.txt` now carries per-test seconds for e2e tests.

## Baseline (before this work)

Warm full run on the unchanged tree (commit `b5ce349`, clean):

| Suite | Wall | Engine | Notes |
| --- | --- | --- | --- |
| fmt | 1.1 s | 0.00 s | gate only |
| clippy | 9.1 s | 8.4 s | mostly recompilation this run |
| rust | 29.5 s | 15.0 s | 199 tests; rebuild component 14.5 s |
| contract | 3.0 s | 0.7 s | 27 tests |
| e2e | 148.3 s | 500.9 s (sum over 4 lanes) | 63 tests |
| **Total** | **188.1 s** | | a clean run the previous day: 174.6 s |

Time buckets, from per-group seconds in the e2e JSON reports:

- **Longest single e2e shard**: `phase4-scheduled-gated` 143.0 s, then
  `-default` 122.6 s and `-monitor` 112.8 s. Everything else summed to
  ~125 s spread over the remaining lanes. The e2e wall was the gated
  shard, whose cost is a wall-clock minute lottery (due minute chosen
  61–115 s out) plus a 35 s PocketBase job. No parallelism degree helps
  a single test; only shortening that test's own waits does.
- **Serial cargo lane first**: fmt+clippy+rust ran alone before e2e
  started (18–40 s depending on rebuild), solely because the log-flood
  test's admitted bytes grew with elapsed wall time under load.
- **Image rebuild after any source change**: 154 s measured for
  `E2E_BUILD_ONLY=1 scripts/e2e.sh` after a one-file change — the image
  build recompiled every dependency in release mode because the cargo
  target was not cached across builds.

## Changes

1. **Dockerfile: persistent BuildKit cache mounts** for the crate
   registry and cargo target dir in the build stage (keyed by
   `TARGETARCH`, `sharing=locked`). The install step moved into the same
   `RUN` because cache-mount contents are not committed to image layers.
   Measured rebuild after a source change: **154 s -> 41 s** (the main
   crate's own release compile+LTO is most of what remains). The first
   build on a fresh builder still pays full cold cost (~123 s measured
   while populating the cache); later source-only changes reuse it.
   Clear a suspected cache with `docker builder prune`.
2. **Injectable clock in the log sink** (`src/logs.rs`): `LineSink` takes
   a clock (`Instant::now` in production, unchanged behaviour); the
   log-flood test injects a frozen one, so token refill during the flood
   is exactly zero and the existing admitted-bytes bound (< 4 MiB)
   asserts the burst cap under any load instead of a timing accident.
   No assertion was loosened. This removes the documented reason the
   cargo lane had to run alone.
3. **`scripts/test.sh`: three overlapping lanes.** E2e lane (build, then
   fan-out), contract lane, and the cargo lane starting when the e2e
   *build* finishes (signalled via a flag file) and overlapping the
   fan-out — whose long pole is sleeping at minute boundaries, not CPU.
   The cargo lane does not overlap the image build, where a cold release
   compile would saturate the cores. In the parallel lane only, cargo
   concurrency is capped to cores left over by the detected e2e degree
   (compile jobs and libtest threads; here 6 - 4 = 2, so the rust suite
   runs 23.5 s instead of 15 s but is hidden under the e2e wall).
   Serial (`TEST_PARALLEL=0`) and single-suite runs are uncapped and
   unchanged in behaviour. Overrides: `TEST_E2E_JOBS`, `TEST_CARGO_JOBS`.
4. **Scheduled e2e tests: earliest safe due minute.**
   `tests/e2e/test_phase4.py` gains `due_after(seconds)` (earliest minute
   boundary at least that far out) with per-test floors derived from
   measured setup times (notes in the run log: gated/monitor setup is
   0.4–0.5 s, default 3.9 s, under full parallel load): gated 40 s floor
   (10 s wake budget, >20x measured setup; overrun fails the
   lead/dormant assertions loudly), default/monitor 35 s. Job durations
   trimmed inside their assertion margins (gated 35 s -> 30 s -> 10 s, the
   late-wake phase moved to the `close` shard; still running at that
   shard's due+5 s check inside the 20 s hold from D36; `close` runs 30 s
   to cross the hold on its marker; default 15 s -> 5 s; monitor 8 s ->
   3 s). Fixed `sleep(3)` stay-awake checks
   became 2 s poll loops over the same worker pid (past the 1 s idle
   timeout these tests configure). The product constants behind these
   tests (30 s wake lead, 20 s hold) are pinned by D36 and were not
   touched.
5. **Per-test e2e timings**: `tests/e2e/run.py` records each test's wall
   time (`TimedResult`) into the JSON report; `scripts/test_report.py`
   files it into `tests.txt` column 4. Rust/contract keep `-` (stable
   libtest and plain unittest report no per-test times; per-binary and
   per-suite times remain in `meta.txt`).
6. **Parser fix** (`scripts/test_report.py`): a skipped test whose
   `... skipped '<reason>'` lands inline on its docstring line (stdout
   and stderr interleave nondeterministically into one log) was counted
   as an error with a count mismatch. The terminal matcher now accepts
   the inline form. Validated by re-parsing the captured failing run:
   it now reports PASS with the skip counted.
7. **Run metadata**: `meta.txt` now also records detected CPUs, RAM and
   the cargo-lane degree (with sources), next to the existing SHA,
   dirty state, e2e degree and per-suite walls.

## After

Warm full runs on the final code: **113.3 s, 117.2 s and 127.6 s**,
all PASS with unchanged counts (288 pass + 1 environment
skip = 289 records; the skip is the stock-Caddy HTTPS case, skipped when
no Caddy binary is supplied, as before). Across all post-change full
runs the wall ranged 103–135 s; the variance is the scheduled shards'
minute lottery (due floor + uniform 0–60 s excess), now floored at
35–40 s instead of 61 s. Per-group seconds on the last run: gated
114.3, default 88.8, monitor 85.3, gateway 22.1, phase3 21.9,
notifications 19.3, everything else <= 13.4. The cargo lane (25 s
capped) finishes well inside the e2e wall; contract (2.6 s) is noise.

## Round 2: the scheduled shards' own waiting

Round 1 left the suite at 103-135 s with one group, `phase4-scheduled-gated`,
as the whole e2e wall. The bucket analysis is simple once per-test seconds
exist: three of the 68 e2e tests were the suite. Measured again at
`75bb458` (clean, warm): full run 134.7 s, e2e 134.7 s, engine 357.9 s
over 4 lanes; gated 131.2 s, default 45.9 s, monitor 42.1 s. Gated also
cost 132 s run *alone* with no contention, so the fan-out was not the
cause: its own waits were.

Where gated's 131 s went (from its `setup_seconds` / `wake_lead_seconds`
notes plus its assertions): setup 0.5 s; a lottery wait for the due
minute; a 30 s wake lead; a 30 s PocketBase job; the 20 s hold (D36) plus
~6 s to the due+26 check; and finally a **second, independent lottery**,
the minute tick that reports the runtime-registered `dyn` job as
`always-on-fallback`, waited on *after* all of the above (up to 70 s).

Four changes, none of which removes or weakens an assertion:

1. **gated: overlap the fallback wait.** The `dyn` app is now deployed
   before the primary app's wake wait instead of after the job, so the
   minute tick that reports its late registration lands inside the 60 s
   the test already spends (lead + job). Every assertion on it stays
   where it was, after the job; only the deploy moved. The final
   `assert_stays_up(dyn)` now checks that the worker survived the whole
   job window rather than a few seconds, which is strictly stronger.
2. **gated: due floor 40 s -> 33 s.** The floor only has to outrun setup
   before the wake at due-30. The worst setup across every retained run
   folder is 1.5 s, so 33 s leaves a 3 s (2x) budget, and an overrun fails
   the dormant/lead assertions loudly rather than silently.
3. **default: due floor 35 s -> 10 s.** Its own comment already noted that
   an overrun is benign (the job-start wait tolerates a negative remaining
   time). The worst setup is 4.7 s, so 10 s is >2x.
4. **monitor: due floor 35 s -> 5 s.** The worst setup is 1.0 s; the
   worker is ready from activation, so any floor past setup keeps the lead
   positive.

Measured after (same host, warm, clean tree), full runs:
**111.6 s, 115.6 s, 119.9 s, 121.4 s**, all PASS with 324 pass + 1 skip
(325 records, unchanged). Per-group on the last run: gated 109.9,
default 24.5, monitor 21.0, gateway 23.4, phase3 22.5, notifications 24.3,
releases 13.9, platform 13.6, phase10 13.4, phase5 11.8, phase4-memory
10.2, everything else <= 5.2. The e2e engine total fell from 357.9 s to
299-319 s.

The e2e wall is one shard again, and that shard is deterministic except
for the minute lottery: 30 s lead (D36 constant) + 30 s job + 20 s hold
(D36) + ~6 s to the due+26 check = ~86 s fixed, plus 0-30 s of lottery
from the due floor. The job cannot be shortened: the assertion at due+26
needs it still running and the start offset is 0-3 s, so 29 s is the true
minimum, a ~1 s gain not worth narrowing the margin. That fixed 86 s is
the floor for this suite as written.

## What stays serial, and why

- **Cargo lane internals** (fmt, clippy, rust in order): they share one
  cargo target directory/build lock. Unchanged.
- **Cargo test binaries run one after another** (cargo's own behaviour).
  Parallelising built binaries would need a new output format for the
  report parser; with the lane overlapped under e2e it would save ~0 s
  of wall. Deferred, not forced.
- **The four scheduled tests** remain wall-clock-bound: they prove a
  real PocketBase job fires at a real due minute, wake 30 s before it
  (D36), stay up past the 20 s hold only via the running marker, and —
  `phase4-scheduled-close` — close as soon as that job ends instead of on
  a 300 s idle timeout.
  The waits overlap across shards; within one test they are the
  behaviour under test.
- **`TEST_PARALLEL=0` / `TEST_E2E_JOBS=1`**: the previous fully serial
  behaviour, kept as the debugging baseline. Verified still working
  (single-group runs).
- **phase10 was tried serialised** (alone after the fan-out) and
  reverted: it failed just the same in serial trials, so the change
  would have cost ~9 s for no determinism. See below.

## Known flake needing a product decision

`test_phase10...test_scoped_api_identity_and_portability` intermittently
fails at its export step with a 409 `managed_identity_conflict` (the
delegated-admin snapshot sanitisation in `src/delegated.rs` could not
get a successful managed-identity provision from the snapshot). It
fails fast (~2.7 s into the test), in every arrangement tried —
concurrent fan-out, small fan-outs, standalone, and serial-after-fan-out
— and the identical assertion (different line number) appears in
pre-change run folders on this host, so it predates this work. During
this session it hit in roughly a third of full runs, correlated with
nothing obvious (cargo capping and CPU-saturation probes did not move
it; it passes standalone more often than under full load). No test was
retried, skipped or weakened to hide it. The likely seat is a
product-level snapshot/provisioning consistency race in the export
path; fixing that is a product decision for a human, not a runner
change. Until then, expect occasional full-suite failures of this one
test; its detail log is filed by the usual `--full` path.

## Deferred / human decisions

- **CI image-build cache**: the Dockerfile cache mounts persist on one
  builder. Hosted CI runners are fresh per job, so CI still pays the
  cold build each run. Exporting the cache to the CI cache store is a
  CI change, left for a human.
- **Notifications group (19 s)**: its mock `stall` endpoint sleeps 30 s
  to outlast the delivery client timeout. It is off the critical path;
  left alone rather than risk the timeout semantics.
- **Gateway/phase3 groups (~22 s each)**: further sharding would save
  nothing while the gated shard exceeds 100 s. Revisit only if the
  scheduled tests ever shrink below them.
- **Rust per-test timings**: unavailable from stable libtest. If they
  are ever needed, that is a runner-format change, not a flag.
