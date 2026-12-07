#!/usr/bin/env python3
"""Exercise ten simultaneous active workers and kill/restart one of them."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import runpy
import subprocess
import tempfile

helpers = runpy.run_path(str(Path(__file__).with_name("benchmark-js.py")))
sample, line, invoke, stats = (helpers[name] for name in ("sample", "line", "invoke", "stats"))

def start(binary, directory):
    proc = subprocess.Popen([str(binary), "js-benchmark-worker", str(directory)],
                            stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0)
    try:
        if not line(proc).startswith("engine_load_us=") or line(proc) != "ready":
            raise RuntimeError("worker readiness protocol failed")
        return proc
    except BaseException:
        stop(proc)
        raise

def stop(proc):
    if proc.poll() is None:
        proc.kill()
        proc.wait(timeout=5)
    proc.stdin.close()
    proc.stdout.close()

def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary", type=Path)
    parser.add_argument("--output", type=Path, default=Path("benchmark-concurrent.json"))
    args = parser.parse_args()
    binary = args.binary.resolve()
    workers = []
    with tempfile.TemporaryDirectory(prefix="esky-concurrent-") as root:
        dirs = [Path(root) / str(i) for i in range(10)]
        for directory in dirs:
            directory.mkdir()
        try:
            with ThreadPoolExecutor(max_workers=10) as pool:
                # Collect successes individually so a failed start cannot orphan children.
                futures = [pool.submit(start, binary, directory) for directory in dirs]
                failures = []
                for future in futures:
                    try:
                        workers.append(future.result())
                    except Exception as error:
                        failures.append(error)
                if failures:
                    raise RuntimeError(f"worker startup failed: {failures}")
                latencies = []
                for request in range(1, 31):
                    latencies.extend(pool.map(lambda proc: invoke(proc, request), workers))
                memory = [sample(proc.pid) for proc in workers]
                original = workers[0]
                original.kill()
                original.wait(timeout=5)
                if original.returncode >= 0:
                    raise RuntimeError("expected worker to terminate via signal")
                # Neighbouring workers must remain alive and retain their own DB values.
                survivors = list(pool.map(lambda proc: invoke(proc, 31), workers[1:]))
                stop(original)
                # Restart the failed worker with the same synthetic database.
                replacement = start(binary, dirs[0])
                workers[0] = replacement
                invoke(replacement, 31)
                list(pool.map(lambda proc: invoke(proc, 32), workers))
                for proc in workers:
                    proc.stdin.write(b"exit\n")
                    if proc.wait(timeout=5) != 0:
                        raise RuntimeError("worker exit failed")
                report = {
                    "active_workers": 10,
                    "concurrent_warm_ipc_ms": stats(latencies),
                    "idle_rss_sum_kib": sum(m["VmRSS"] for m in memory),
                    "idle_pss_sum_kib": sum(m["Pss"] for m in memory),
                    "worker_idle_rss_kib": stats([m["VmRSS"] for m in memory]),
                    "survivor_invocation_ms": stats(survivors),
                    "worker_kill_detected": True,
                    "other_workers_survived": True,
                    "restart_preserved_database": True,
                    "workload": "fixed JS increment capability, 10 child processes, IPC not HTTP; external test supervisor",
                }
                args.output.write_text(json.dumps(report, indent=2) + "\n")
                print(json.dumps(report, indent=2))
        finally:
            for proc in workers:
                stop(proc)

if __name__ == "__main__":
    main()
