#!/usr/bin/env python3
"""Layered report for scripts/test.sh: the single reporting path.

Reads one run folder's raw.log (the engines' complete unfiltered output,
bracketed by @@SUITE-*@@ markers written by the runner) and writes
summary.txt (L1, also printed to stdout by the runner), failures.txt (L2),
detail/<suite>/<test>.log (L3), tests.txt, history.tsv and meta.txt results.

Adaptation note: the engines here are cargo libtest and Python unittest,
invoked only through their existing wrappers (scripts/cargo.sh, check.sh,
e2e.sh). Neither emits BEGIN/TEST records, and libtest prints a test's line
only after it finishes, so per-test bracketing inside those engines is not
available without replacing the frameworks (out of scope). This parser is
therefore the one reporter: it brackets at suite/binary granularity for
Rust and at test granularity for Python (unittest prints the test id before
running it), synthesises TEST records, and guards drift by comparing engine
totals (libtest `test result:` lines, unittest `Ran N tests`, the e2e JSON
group counts) with its own count. On mismatch it prints COUNT MISMATCH and
the counts are unreliable.

Crash rules implemented here:
- A bracket (Rust binary with `running N` but no `test result:`, a Python
  test line with no result, a suite with no END marker) becomes ERROR,
  never a silent pass.
- A Python engine frame is attributed to a test only when its file basename
  matches the test module's file; otherwise the location stays unknown
  instead of borrowing the next file's parse error.
- A whole-file load failure (unittest _FailedTest, a Rust compile error with
  no test binary) is a standalone CRASH record, not folded into the
  preceding test.
"""
import json
import re
import sys
from collections import deque
from pathlib import Path

BEGIN = re.compile(r"^@@SUITE-BEGIN@@ (\S+)$")
END = re.compile(r"^@@SUITE-END@@ (\S+) rc=(\S+) wall=(\S+)$")
TIMEOUT = re.compile(r"^@@TIMEOUT@@ ")

RUST_RUNNING = re.compile(r"^running (\d+) tests?$")
RUST_BINARY = re.compile(r"^\s*(Running|Doc-tests)\b")
RUST_TEST = re.compile(r"^test (.+?) \.\.\. (ok|FAILED|ignored)(?: <([0-9.]+)s>)?$")
HOST_LOG = re.compile(r'\{"event":"host\.[^\n]*\}$')
RUST_RESULT = re.compile(
    r"^test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored;")
RUST_FINISHED = re.compile(r"finished in ([0-9.]+)s")
RUST_SECTION = re.compile(r"^---- (.+?) stdout ----$")
RUST_PANIC = re.compile(r"panicked at ([^\s:]+:\d+):\d+:(.*)$")
RUST_EMBEDDED_LOC = re.compile(r"^([^\s:]+:\d+:\d+):\s+(.*)$")
RUST_LOC = re.compile(r"-->\s+([^\s:]+:\d+:\d+)")
FINISHED_SECS = re.compile(r"Finished .* in ([0-9.]+)s")

PY_START = re.compile(r"^(\S+) \(([^()]+)\)(?: \.\.\.(.*))?$")
PY_RAN = re.compile(r"^Ran (\d+) tests? in ([0-9.]+)s$")
PY_SECTION = re.compile(r"^(FAIL|ERROR): (\S+) \(([^()]+)\)$")
PY_FRAME = re.compile(r'^\s*File "([^"]+)", line (\d+), in (\S+)$')
PY_SEPARATOR = re.compile(r"^-{10,}$|^={10,}$")
PY_TOKENS = {"ok": "PASS", "FAIL": "FAIL", "ERROR": "ERROR"}


def sanitize(test_id):
    name = re.sub(r"[^A-Za-z0-9._-]+", "_", test_id).strip("._") or "test"
    return name[:180]


class Record:
    def __init__(self, suite, test_id, status):
        self.suite = suite
        self.test_id = test_id
        self.status = status  # PASS FAIL ERROR SKIPPED
        self.location = "-"
        self.message = ""
        self.lines = []
        self.duration_s = None  # per-test wall time when the engine reports it


class SuiteResult:
    def __init__(self, name):
        self.name = name
        self.rc = None
        self.wall = 0.0
        self.engine_s = 0.0
        self.incomplete = False
        self.timeout = False
        self.records = []
        self.mismatch = []


def split_segments(lines):
    segments = []
    current = None
    for lineno, text in lines:
        m = BEGIN.match(text)
        if m:
            current = SuiteResult(m.group(1))
            current.lines = []
            segments.append(current)
            continue
        m = END.match(text)
        if m and current is not None and current.name == m.group(1):
            current.rc = int(m.group(2)) if m.group(2).isdigit() else 1
            try:
                current.wall = float(m.group(3))
            except ValueError:
                current.wall = 0.0
            current = None
            continue
        if TIMEOUT.match(text) and current is not None:
            current.timeout = True
            continue
        if current is not None:
            current.lines.append((lineno, text))
    for seg in segments:
        if seg.rc is None:
            seg.incomplete = True
    return segments


def first_location(lines):
    for _, text in lines:
        m = RUST_LOC.search(text) or RUST_PANIC.search(text)
        if m:
            return m.group(1)
    return "-"


def generic_suite_error(seg, label, location="-", message=""):
    rec = Record(seg.name, label, "ERROR")
    rec.location = location
    rec.message = message or f"suite {seg.name} exited rc={seg.rc}"
    tail = seg.lines[-40:] if seg.lines else []
    rec.lines = [t for _, t in tail]
    seg.records.append(rec)
    return rec


def without_host_log(lines):
    """Drop the host log's stdout mirror (D120), which bypasses libtest's capture and lands
    between a test's name and its status. Each entry ends its line, so the line continues
    on the next one."""
    out, held = [], ""
    for lineno, text in lines:
        text = held + text
        at = HOST_LOG.search(text)
        held = text[:at.start()] if at else ""
        if not at:
            out.append((lineno, text))
    if held:
        out.append((lines[-1][0], held))
    return out


def parse_rust(seg):
    seg.lines = without_host_log(seg.lines)
    lines = seg.lines
    texts = [t for _, t in lines]
    # Failure sections (_grouped at the end by libtest), keyed by test name.
    sections = {}
    i = 0
    while i < len(lines):
        m = RUST_SECTION.match(texts[i])
        if not m:
            i += 1
            continue
        name = m.group(1)
        body = []
        i += 1
        while i < len(lines) and not RUST_SECTION.match(texts[i]) \
                and not RUST_RESULT.match(texts[i]) \
                and not (texts[i] == "failures:" and body and _is_name_list(texts, i)):
            body.append(lines[i])
            i += 1
        sections[name] = body
    # Per-binary walk.
    binaries = []  # dicts: label, expected, parsed [(name,status)], result tuple
    cur = None
    pending = deque()
    finished_total = 0.0
    for idx, (lineno, text) in enumerate(lines):
        if RUST_BINARY.match(text) or text.startswith("   Doc-tests"):
            label = text.strip()
            # e.g. "Running tests/api.rs (target/debug/deps/api-abc)"
            m = re.search(r"\(([^)]+)\)\s*$", label)
            target = m.group(1) if m else label
            src = re.search(r"(src/\S+|tests/\S+)", label)
            b = {"label": src.group(1) if src else target.rsplit("/", 1)[-1],
                   "expected": None, "parsed": {}, "result": None,
                   "lineno": lineno, "order": []}
            binaries.append(b)
            if cur is not None and cur["result"] is None:
                # Cargo can announce several binaries before buffered libtest
                # output catches up. Consume their results in announcement order.
                pending.append(b)
            else:
                cur = b
            continue
        m = RUST_RUNNING.match(text)
        if m and cur is not None:
            cur["expected"] = int(m.group(1))
            continue
        m = RUST_TEST.match(text)
        if m and cur is not None:
            name = m.group(1)
            status = {"ok": "PASS", "FAILED": "FAIL", "ignored": "SKIPPED"}[m.group(2)]
            rec = Record(seg.name, name, status)
            if m.group(3):
                rec.duration_s = float(m.group(3))
            rec.lines = [text]
            if name in cur["parsed"]:
                name2 = name + "#dup"
                rec.test_id = name2
            cur["parsed"][rec.test_id] = rec
            cur["order"].append(rec)
            seg.records.append(rec)
            continue
        m = RUST_RESULT.match(text)
        if m and cur is not None and cur["result"] is None:
            cur["result"] = (int(m.group(1)), int(m.group(2)), int(m.group(3)))
            fm = RUST_FINISHED.search(text)
            if fm:
                finished_total += float(fm.group(1))
            if pending:
                cur = pending.popleft()
            continue
    seg.engine_s = finished_total

    # Enrich failures from sections.
    for rec in seg.records:
        body = sections.get(rec.test_id)
        if body is None:
            continue
        rec.lines = [t for _, t in body]
        loc, msg = "-", ""
        seen_panic = False
        for _, t in body:
            pm = RUST_PANIC.search(t)
            if pm:
                seen_panic = True
                loc = pm.group(1)
                if pm.group(2).strip():
                    msg = pm.group(2).strip()
                continue
            s = t.strip()
            if not s:
                continue
            em = RUST_EMBEDDED_LOC.match(s)
            if em and "expected" in em.group(2):
                # check_eq() embeds the caller's location in its message;
                # that wins over the panic site inside the helper.
                loc = ":".join(em.group(1).split(":")[:2])
                msg = em.group(2).strip()
                continue
            if seen_panic and not msg and not s.startswith("-->"):
                msg = s
        if not msg:
            for _, t in body:
                s = t.strip()
                if s and "panicked at" not in s and not s.startswith("NOTE "):
                    msg = s
                    break
        rec.location = loc
        rec.message = msg[:300]
        rec.lines = ["test %s ... %s" % (rec.test_id, rec.status)] + rec.lines

    # Binary-level crash / count drift.
    for b in binaries:
        parsed_pass = sum(1 for r in b["order"] if r.status == "PASS")
        parsed_fail = sum(1 for r in b["order"] if r.status == "FAIL")
        parsed_skip = sum(1 for r in b["order"] if r.status == "SKIPPED")
        if b["result"] is None:
            if b["expected"]:
                rec = Record(seg.name, "CRASH:" + b["label"], "ERROR")
                rec.location = "-"
                rec.message = ("test binary ended without a result "
                               "(%d/%d tests reported) — runner died inside this binary"
                               % (len(b["order"]), b["expected"]))
                # Last frame: only report a location from this binary's tail.
                tail = lines[b["lineno"] - 1:]
                loc = first_location(tail)
                if loc != "-":
                    rec.location = loc
                for _, t in tail:
                    if "process didn't exit successfully" in t or "signal:" in t:
                        rec.message += ": " + t.strip()[:200]
                        break
                start = next((k for k, (ln, _) in enumerate(lines) if ln == b["lineno"]), 0)
                rec.lines = [t for _, t in lines[start:start + 60]]
                seg.records.append(rec)
                # The engine never printed a result line, so its own total is
                # unknown; the drift is the announced test count against the
                # records actually seen. Flag it so the counts are marked
                # unreliable even though the ERROR already fails the run.
                if b["expected"] != len(b["order"]):
                    seg.mismatch.append(
                        "%s: engine announced %d tests, parser counted %d "
                        "(runner died before reporting the rest)"
                        % (b["label"], b["expected"], len(b["order"])))
        else:
            want = b["result"]
            got = (parsed_pass, parsed_fail, parsed_skip)
            if want != got:
                seg.mismatch.append(
                    "%s: engine result passed=%d failed=%d ignored=%d, parser counted "
                    "passed=%d failed=%d skipped=%d" % (b["label"], *want, *got))
    if not binaries:
        errors = [t for t in texts if re.match(r"error(\[|:)", t)]
        if errors:
            rec = Record(seg.name, "CRASH:compile", "ERROR")
            rec.location = first_location(lines)
            rec.message = errors[0][:300]
            rec.lines = texts[:80]
            seg.records.append(rec)
    return seg


def _is_name_list(texts, i):
    j = i + 1
    while j < len(texts) and texts[j].strip() == "":
        j += 1
    return j < len(texts) and texts[j].startswith("    ") and ".." not in texts[j]


def py_expected_file(test_id):
    top = test_id.split(".")[0]
    return top + ".py"


def py_terminal(text):
    """Return status if this line completes a pending unittest record."""
    t = text.strip()
    if t in PY_TOKENS:
        return PY_TOKENS[t]
    if t.startswith("skipped "):
        return "SKIPPED"
    # `... skipped '<reason>'`: unittest appends the reason after the token,
    # and stdout/stderr interleaving can leave it inline at the end of the
    # docstring line (after a mid-test NOTE) rather than on its own line.
    if re.search(r"\.\.\. skipped(?:\s|$|'|\")", t):
        return "SKIPPED"
    for tok, status in (("... ok", "PASS"), ("... FAIL", "FAIL"),
                        ("... ERROR", "ERROR"), ("... skipped", "SKIPPED")):
        if t.endswith(tok):
            return status
    return None


def parse_python(seg):
    lines = seg.lines
    texts = [t for _, t in lines]
    # Failure/error sections first (grouped after the run by unittest).
    sections = {}
    i = 0
    while i < len(lines):
        m = PY_SECTION.match(texts[i])
        if not m:
            i += 1
            continue
        full_id = m.group(3)
        body = []
        i += 1
        # Skip the separator line unittest prints under the header.
        if i < len(lines) and PY_SEPARATOR.match(texts[i].strip()):
            i += 1
        while i < len(lines) and not PY_SECTION.match(texts[i]) \
                and not PY_RAN.match(texts[i]):
            if body and PY_SEPARATOR.match(texts[i].strip()):
                break
            body.append(lines[i])
            i += 1
        sections[full_id] = (m.group(1), body)
    seg.engine_s = sum(float(m.group(2)) for m in (PY_RAN.match(t) for t in texts) if m)

    records = {}
    order = []
    pending = None  # (record, expected_file)
    block_count = 0

    def new_record(test_id, status):
        if "_FailedTest" in test_id:
            top = test_id.split(".")[0]
            rec = Record(seg.name, "CRASH:load:" + top, "ERROR")
            rec.location = "-"
            rec.message = "whole-file load failure (standalone, not folded into a prior test)"
        else:
            rec = Record(seg.name, test_id, status)
        records.setdefault(rec.test_id, []).append(rec)
        order.append(rec)
        seg.records.append(rec)
        return rec

    def finish_pending(status, lineno):
        nonlocal pending
        if pending is None:
            return
        rec, _ = pending
        rec.status = status
        if status == "ERROR" and rec.location == "-" and "_FailedTest" not in rec.test_id:
            rec.message = "test started but no result was reported (runner died inside it)"
            rec.location = "raw.log:%d" % lineno
        pending = None

    for lineno, text in lines:
        m = PY_RAN.match(text)
        if m:
            if pending is not None:
                finish_pending("ERROR", lineno)
            ran_n = int(m.group(1))
            if ran_n != block_count:
                seg.mismatch.append(
                    "unittest block: engine Ran %d tests, parser counted %d"
                    % (ran_n, block_count))
            block_count = 0
            continue
        if pending is not None:
            status = py_terminal(text)
            if status is not None and not text.startswith(("test_", "Ran ")):
                pending[0].lines.append(text)
                finish_pending(status, lineno)
                block_count += 1
                continue
        m = PY_START.match(text)
        # Verbose unittest lines always look like:
        #   test_x (module.Class.test_x) ... result
        # Require that shape so summary lines such as "FAILED (failures=1)"
        # are never mistaken for a test start.
        if m and not PY_SECTION.match(text) and m.group(1).startswith("test") \
                and "." in m.group(2):
            if pending is not None:
                finish_pending("ERROR", lineno)
                block_count += 1
            method, full_id, rest = m.group(1), m.group(2), m.group(3)
            # Skip summary headers like "FAIL: ..." (already excluded) and
            # loader lines that are sections for _FailedTest handled below.
            if rest is not None:
                status = py_terminal("..." + rest)
            else:
                status = None
            if "_FailedTest" in full_id:
                status = "ERROR"
            rec = new_record(full_id, status or "RUNNING")
            rec.lines = [text]
            if status is None:
                pending = (rec, py_expected_file(full_id))
            else:
                block_count += 1
            continue
        if pending is not None:
            pending[0].lines.append(text)
    if pending is not None:
        finish_pending("ERROR", lines[-1][0] if lines else 0)
        block_count += 1

    # Enrich from sections; attribute a frame only from the test's own file.
    for full_id, (kind, body) in sections.items():
        status = "FAIL" if kind == "FAIL" else "ERROR"
        want_file = py_expected_file(full_id)
        frames = []
        for ln, t in body:
            fm = PY_FRAME.match(t)
            if fm:
                frames.append((fm.group(1), int(fm.group(2))))
        location = "-"
        for path, num in reversed(frames):
            if Path(path).name == want_file:
                location = "%s:%d" % (Path(path).name, num)
                break
        message = ""
        for _, t in body:
            ts = t.strip()
            if re.match(r"^[A-Za-z_.]+(Error|Exception|Failure|Warning):", ts) \
                    or ts.startswith("AssertionError"):
                message = ts[:300]
                break
        if not message:
            for _, t in reversed(body):
                ts = t.strip()
                if ts and not PY_SEPARATOR.match(ts) and not PY_FRAME.match(t) \
                        and not ts.startswith("Traceback"):
                    message = ts[:300]
                    break
        tid = full_id
        if "_FailedTest" in tid:
            tid = "CRASH:load:" + tid.split(".")[0]
            if location == "-" and frames:
                path, num = frames[-1]
                location = "%s:%d" % (Path(path).name, num)
        recs = records.get(tid) or records.get(full_id)
        if recs:
            rec = recs[0]
            if "_FailedTest" not in full_id:
                rec.status = status
            rec.location = location
            if message:
                rec.message = message
            rec.lines = rec.lines + [t for _, t in body]
        else:
            rec = Record(seg.name, tid, status)
            rec.location = location
            rec.message = message or "failure section without a test line"
            rec.lines = [t for _, t in body]
            seg.records.append(rec)
            order.append(rec)

    # E2E JSON report cross-check (groups present only in the e2e suite).
    # The serial runner prints one report object for all groups; the parallel
    # e2e lane prints one report per group container. Sum every report
    # object (identified by run.py's full shape, so payloads that merely
    # contain a "groups" key are not mistaken for reports).
    joined = "\n".join(texts)
    groups_total = None
    reports = 0
    test_seconds = {
        name: float(seconds) for seconds, name in
        re.findall(r"(?m)^([0-9.]+)s[ \t]+\w+ \(([^)]+)\)", joined)
    } if seg.name == "contract" else {}
    for idx, ch in enumerate(joined):
        if ch != "{":
            continue
        try:
            obj, _ = json.JSONDecoder().raw_decode(joined[idx:])
        except Exception:
            continue
        if isinstance(obj, dict) and "groups" in obj and "passed" in obj \
                and "architecture" in obj and isinstance(obj["groups"], dict):
            if groups_total is None:
                groups_total = 0
            groups_total += sum(g.get("tests", 0) for g in obj["groups"].values()
                                 if isinstance(g, dict))
            for g in obj["groups"].values():
                if isinstance(g, dict) and isinstance(g.get("test_seconds"), dict):
                    test_seconds.update(g["test_seconds"])
            reports += 1
    # run.py's TimedResult reports per-test wall times in the JSON above;
    # file them onto the matching records (tests.txt column 4). Engines that
    # report none leave the column "-".
    for rec in seg.records:
        secs = test_seconds.get(rec.test_id)
        if isinstance(secs, (int, float)):
            rec.duration_s = float(secs)
    if groups_total is not None and groups_total != len(
            [r for r in seg.records if not r.test_id.startswith("CRASH")]):
        seg.mismatch.append(
            "e2e JSON groups total %d tests, parser counted %d"
            % (groups_total, len([r for r in seg.records
                                  if not r.test_id.startswith("CRASH")])))
    # Any record left RUNNING (no terminal line anywhere) is an ERROR.
    for rec in seg.records:
        if rec.status == "RUNNING":
            rec.status = "ERROR"
            rec.message = "test started but no result was reported (runner died inside it)"
    return seg


def parse_gate(seg):
    texts = [t for _, t in seg.lines]
    m = None
    for t in texts:
        fm = FINISHED_SECS.search(t)
        if fm:
            m = fm
    if m:
        seg.engine_s = float(m.group(1))
    return seg


def main():
    if len(sys.argv) != 2:
        print("usage: test_report.py <run-dir>", file=sys.stderr)
        return 2
    run_dir = Path(sys.argv[1])
    meta = {}
    meta_path = run_dir / "meta.txt"
    if meta_path.exists():
        for line in meta_path.read_text().splitlines():
            if "=" in line:
                k, v = line.split("=", 1)
                meta[k] = v
    raw = (run_dir / "raw.log").read_text(errors="replace").splitlines()
    lines = list(enumerate(raw, 1))
    segments = split_segments(lines)

    all_records = []
    failures = []
    mismatch_lines = []
    for seg in segments:
        if seg.name == "rust":
            parse_rust(seg)
        elif seg.name == "ui":
            for _, line in seg.lines:
                match = re.fullmatch(r"([✔✖]) (.+) \(([0-9.]+)ms\)", line)
                if match:
                    mark, name, ms = match.groups()
                    rec = Record("ui", name, "PASS" if mark == "✔" else "FAIL")
                    rec.lines = [line]
                    rec.duration_s = float(ms) / 1000
                    if mark == "✖":
                        rec.message = line
                        rec.lines = [text for _, text in seg.lines]
                    seg.records.append(rec)
                elif line.startswith("ℹ tests ") and int(line.split()[-1]) != len(seg.records):
                    seg.mismatch.append(f"{line}, parsed {len(seg.records)}")
            if not seg.records:
                generic_suite_error(seg, "SUITE-ERROR", message="no Node test results")
        elif seg.name == "browser":
            lane = ""
            for _, line in seg.lines:
                if line.startswith("== lane "):
                    lane = line.split()[2].rstrip(":")
                elif line.startswith(("PASS ", "FAIL ")):
                    result, step = line.split(" ", 1)
                    rec = Record("browser", f"{lane}.{step}", result)
                    rec.lines = [line]
                    if result == "FAIL":
                        rec.message = step
                        rec.lines = [text for _, text in seg.lines]
                    seg.records.append(rec)
            if not seg.records and seg.rc == 0:
                generic_suite_error(seg, "SUITE-ERROR", message="no browser test results")
        elif seg.name in ("contract", "e2e"):
            parse_python(seg)
        else:
            parse_gate(seg)
        if seg.incomplete:
            rec = Record(seg.name, "SUITE-INCOMPLETE", "ERROR")
            rec.message = "suite ended without an END marker (runner died mid-suite)"
            rec.location = "raw.log:%d" % (seg.lines[-1][0] if seg.lines else 0)
            rec.lines = [t for _, t in seg.lines[-40:]]
            seg.records.append(rec)
        failed_or_error = any(r.status in ("FAIL", "ERROR") for r in seg.records)
        if seg.rc not in (0, None) and not failed_or_error and seg.name != "rust":
            # Nonzero exit with no attributed failure (e.g. contract_checks
            # findings after a green unittest block, a gate failure):
            # never silently pass it.
            loc = first_location(seg.lines)
            msg = ""
            for _, t in seg.lines:
                if re.search(r"error", t, re.I) and "test result" not in t:
                    msg = t.strip()[:300]
                    break
            if not msg:
                for _, t in reversed(seg.lines):
                    if t.strip():
                        msg = t.strip()[:300]
                        break
            label = "gate" if seg.name in ("fmt", "clippy") else "SUITE-ERROR"
            rec = Record(seg.name, label, "ERROR")
            rec.location = loc
            if seg.timeout:
                msg = (f"suite {seg.name} timed out after {seg.wall:.0f}s "
                       f"(rc={seg.rc}); see raw.log tail, check for leftover containers")
            rec.message = msg or f"suite {seg.name} exited rc={seg.rc}"
            rec.lines = [t for _, t in seg.lines[-60:]]
            seg.records.append(rec)
        if seg.rc not in (0, None) and not failed_or_error and seg.name == "rust":
            generic_suite_error(seg, "SUITE-ERROR")
        for mm in seg.mismatch:
            mismatch_lines.append(f"{seg.name}: {mm}")
        all_records.extend(seg.records)

    # A supplied filter that matched no tests must not read as a pass:
    # cargo exits 0 with `running 0 tests` for a non-matching --exact name.
    cmd = meta.get("command", "")
    m = re.search(r"suite=(\S+).*filters=(.*)$", cmd)
    if m and m.group(1) == "rust" and m.group(2).strip():
        for seg in segments:
            if seg.name == "rust" and seg.rc == 0 and not seg.records:
                rec = Record(seg.name, "SUITE-ERROR", "ERROR")
                rec.message = ("filter %r matched no tests (0 executed)"
                               % m.group(2).strip())
                rec.location = "-"
                rec.lines = [t for _, t in seg.lines[-20:]]
                seg.records.append(rec)
                all_records.append(rec)

    totals = {"PASS": 0, "FAIL": 0, "ERROR": 0, "SKIPPED": 0}
    for rec in all_records:
        totals[rec.status] = totals.get(rec.status, 0) + 1
        if rec.status in ("FAIL", "ERROR"):
            failures.append(rec)

    detail_rel = {}
    used_paths = {}
    for rec in all_records:
        base = sanitize(rec.test_id)
        path_rel = f"detail/{rec.suite}/{base}.log"
        n = used_paths.get(path_rel, 0) + 1
        used_paths[path_rel] = n
        if n > 1:
            path_rel = f"detail/{rec.suite}/{base}-{n}.log"
        detail_rel[id(rec)] = path_rel
        out = run_dir / path_rel
        out.parent.mkdir(parents=True, exist_ok=True)
        header = f"# BEGIN {rec.suite}:{rec.test_id}\n# TEST {rec.status} {rec.test_id}\n"
        body = "\n".join(rec.lines) + ("\n" if rec.lines else "")
        extra = ""
        if rec.location != "-":
            extra = f"# location {rec.location}\n"
        if rec.message:
            extra += f"# {rec.message}\n"
        out.write_text(header + extra + body)

    def _dur(r):
        return f"{r.duration_s:.3f}" if r.duration_s is not None else "-"

    (run_dir / "tests.txt").write_text("".join(
        f"{r.suite}\t{r.test_id}\t{r.status}\t{_dur(r)}\t{detail_rel[id(r)]}\n"
        for r in all_records))

    if failures:
        (run_dir / "failures.txt").write_text("".join(
            f"{r.suite}\t{r.test_id}\t{r.location}\t{r.message}\n" for r in failures))
    else:
        (run_dir / "failures.txt").write_text("# no failures\n")

    passed = (totals["FAIL"] == 0 and totals["ERROR"] == 0 and not mismatch_lines
              and all(seg.rc in (0, None) and not seg.incomplete for seg in segments)
              and not any(seg.timeout for seg in segments))
    result = "PASS" if passed else "FAIL"

    summary = []
    summary.append(f"RUN {meta.get('run_id', run_dir.name)} {run_dir}")
    summary.append(f"GIT {meta.get('git_sha', 'unknown')} branch={meta.get('git_branch', 'unknown')} dirty={meta.get('git_dirty', 'unknown')}")
    wall_total = 0.0
    for seg in segments:
        wall_total += seg.wall
    # Parallel lanes overlap in time, so the sum of suite walls overstates
    # the run. When the runner recorded its own elapsed time, that is the
    # total (per-suite walls above remain each suite's own elapsed time).
    try:
        runner_wall = float(meta.get("runner_wall_s", ""))
    except ValueError:
        runner_wall = None
    if runner_wall is not None and runner_wall > 0:
        wall_total = runner_wall
    for seg in segments:
        c = {"PASS": 0, "FAIL": 0, "ERROR": 0, "SKIPPED": 0}
        for r in seg.records:
            c[r.status] = c.get(r.status, 0) + 1
        non_engine = max(0.0, seg.wall - seg.engine_s)
        note = ""
        if seg.timeout:
            note = " TIMEOUT"
        elif seg.incomplete:
            note = " INCOMPLETE"
        summary.append(
            f"SUITE {seg.name} rc={seg.rc if seg.rc is not None else '?'} "
            f"pass={c['PASS']} fail={c['FAIL']} error={c['ERROR']} skipped={c['SKIPPED']} "
            f"wall={seg.wall:.2f}s engine={seg.engine_s:.2f}s build/cache+startup~{non_engine:.2f}s{note}")
    summary.append(f"TOTAL pass={totals['PASS']} fail={totals['FAIL']} "
                   f"error={totals['ERROR']} skipped={totals['SKIPPED']} wall={wall_total:.2f}s")
    if mismatch_lines:
        summary.append("COUNT MISMATCH (counts unreliable):")
        for mm in mismatch_lines:
            summary.append(f"  {mm}")
    summary.append(f"RESULT {result}")
    if failures:
        summary.append("First failures (see failures.txt):")
        for rec in failures[:5]:
            summary.append(f"  {rec.suite}:{rec.test_id} {rec.location}: {rec.message}")
    summary.append(f"Details: {run_dir}/detail  Failures: {run_dir}/failures.txt  "
                   f"Tests: {run_dir}/tests.txt  Raw: {run_dir}/raw.log")
    summary.append("Read failures.txt first; never re-run to see more. "
                   "Use --full <test-id> for one test's log.")
    (run_dir / "summary.txt").write_text("\n".join(summary) + "\n")

    with meta_path.open("a") as f:
        import datetime
        f.write(f"finished={datetime.datetime.now(datetime.timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ')}\n")
        for line in raw:
            if re.fullmatch(r"(?:rustc |cargo |Python |v)\d+\.\d+\.\d+(?: \([^)]+\))?", line):
                f.write(f"toolchain={line}\n")
        f.write(f"result={result}\n")
        f.write(f"count_mismatch={'yes' if mismatch_lines else 'no'}\n")
        for seg in segments:
            f.write(f"suite_{seg.name}_rc={seg.rc} suite_{seg.name}_wall_s={seg.wall:.2f} "
                    f"suite_{seg.name}_engine_s={seg.engine_s:.2f}\n")

    log_root = run_dir.parent
    history = log_root / "history.tsv"
    import time as _time
    row = "\t".join([
        meta.get("run_id", run_dir.name), str(int(_time.time())),
        meta.get("git_sha", "unknown"), meta.get("git_branch", "unknown"),
        meta.get("git_dirty", "unknown"),
        f"pass={totals['PASS']}", f"fail={totals['FAIL']}", f"error={totals['ERROR']}",
        f"skipped={totals['SKIPPED']}", result, f"{wall_total:.2f}",
        meta.get("command", ""), run_dir.name,
    ]) + "\n"
    with history.open("a") as f:
        import fcntl
        fcntl.flock(f, fcntl.LOCK_EX)
        if not history.stat().st_size:
            f.write("run_id\tepoch\tgit_sha\tbranch\tdirty\tpass\tfail\terror\t"
                    "skipped\tresult\twall_s\tcommand\trun_dir\n")
        f.write(row)
    return 0 if passed else 1


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Exception as exc:  # never mask a parser crash as a pass
        print(f"test_report: parser error: {exc!r}", file=sys.stderr)
        sys.exit(1)
