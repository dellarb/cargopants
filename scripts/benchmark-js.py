#!/usr/bin/env python3
"""Release AOT probe: child spawn-to-first response, warm IPC, Linux RSS/PSS."""
import argparse
import json
import math
import os
from pathlib import Path
import platform
import select
import statistics
import subprocess
import tempfile
import time

def sample(pid):
    status = Path(f"/proc/{pid}/status").read_text()
    rollup = Path(f"/proc/{pid}/smaps_rollup").read_text()
    fields = {}
    for line in (status + "\n" + rollup).splitlines():
        key, _, value = line.partition(":")
        if key in ("VmRSS", "VmHWM", "Pss"):
            fields[key] = int(value.split()[0])
    return fields

def line(proc):
    if not select.select([proc.stdout], [], [], 15)[0]:
        raise TimeoutError("worker response exceeded 15 seconds")
    data = proc.stdout.readline()
    if not data:
        raise RuntimeError(f"worker exited: {proc.poll()}")
    return data.decode().strip()

def invoke(proc, expected):
    start = time.perf_counter_ns()
    proc.stdin.write(b"invoke\n")
    actual = line(proc)
    if actual != f'response={{"counter":{expected}}}':
        raise RuntimeError(f"incorrect response: {actual}")
    return (time.perf_counter_ns() - start) / 1e6

def stats(values):
    ordered = sorted(values)
    return {"n": len(values), "median": round(statistics.median(values), 3),
            "p95": round(ordered[math.ceil(0.95 * len(values)) - 1], 3),
            "max": round(max(values), 3)}

def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary", type=Path)
    parser.add_argument("--workers", type=int, default=20)
    parser.add_argument("--warm", type=int, default=30)
    parser.add_argument("--output", type=Path, default=Path("benchmark-js.json"))
    args = parser.parse_args()
    if args.workers < 1 or args.warm < 1:
        parser.error("positive sample counts required")
    cold, ready, warm, rss, pss, peak, pre_rss = [], [], [], [], [], [], []
    binary = args.binary.resolve()
    with tempfile.TemporaryDirectory(prefix="esky-bench-") as root:
        for index in range(args.workers):
            directory = Path(root) / str(index)
            directory.mkdir()
            start = time.perf_counter_ns()
            # Unbuffered pipes ensure select() observes every response line.
            proc = subprocess.Popen([str(binary), "js-benchmark-worker", str(directory)],
                                    stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0)
            try:
                if not line(proc).startswith("engine_load_us=") or line(proc) != "ready":
                    raise RuntimeError("worker readiness protocol failed")
                ready.append((time.perf_counter_ns() - start) / 1e6)
                pre_rss.append(sample(proc.pid)["VmRSS"])
                # Measure actual first response without including /proc sampling time.
                first = invoke(proc, 1)
                cold.append(ready[-1] + first)
                for request in range(2, args.warm + 2):
                    warm.append(invoke(proc, request))
                memory = sample(proc.pid)
                rss.append(memory["VmRSS"])
                pss.append(memory["Pss"])
                peak.append(memory["VmHWM"])
                proc.stdin.write(b"exit\n")
                if proc.wait(timeout=5) != 0:
                    raise RuntimeError("worker failed to exit cleanly")
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait()
                proc.stdin.close()
                proc.stdout.close()
    report = {
        "architecture": platform.machine(), "cpu_count": os.cpu_count(),
        "platform": platform.platform(), "binary_bytes": binary.stat().st_size,
        "workload": "sequential fresh worker processes; new synthetic SQLite DB; fixed JS increment; no HTTP or container",
        "ready_ms": stats(ready), "cold_first_response_ms": stats(cold),
        "warm_ipc_ms": stats(warm), "idle_before_first_rss_kib": stats(pre_rss),
        "idle_after_warm_rss_kib": stats(rss), "idle_after_warm_pss_kib": stats(pss),
        "peak_rss_kib": stats(peak),
        "targets": {"cold_p95_ms": 500, "warm_p95_ms": 50, "idle_rss_kib": 50_000_000 / 1024},
        "diagnostic_only": True,
    }
    args.output.write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report, indent=2))

if __name__ == "__main__":
    main()
