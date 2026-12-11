"""Runs the e2e groups and writes a JSON report. Usage: run.py [group ...] (default: all)."""
import json
import os
import platform
import sys
import time
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))

GROUPS = {"launcher": "test_launcher", "gateway": "test_gateway", "platform": "test_platform", "releases": "test_releases", "phase3": "test_phase3", "phase4": "test_phase4", "phase5": "test_phase5", "dashboard": "test_dashboard"}


def main():
    wanted = sys.argv[1:] or list(GROUPS)
    report = {"architecture": platform.machine(), "kernel": platform.release(), "groups": {}}
    ok = True
    for name in wanted:
        suite = unittest.defaultTestLoader.loadTestsFromName(GROUPS[name])
        started = time.time()
        result = unittest.TextTestRunner(verbosity=2, buffer=False).run(suite)
        report["groups"][name] = {
            "tests": result.testsRun, "failures": len(result.failures), "errors": len(result.errors),
            "skipped": len(result.skipped), "seconds": round(time.time() - started, 1),
        }
        ok &= result.wasSuccessful()
    report["passed"] = ok
    print(json.dumps(report, indent=2), flush=True)
    out = os.environ.get("E2E_REPORT")
    if out:
        Path(out).write_text(json.dumps(report, indent=2) + "\n")
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
