"""Keep Cargo diagnostics and schedule long binaries early inside the toolchain image."""
import json
import sys
from pathlib import Path

executables = []
for line in sys.stdin:
    if not line.startswith("{"):
        print(line, end="")
        continue
    message = json.loads(line)
    if message.get("reason") == "compiler-artifact" and message["profile"]["test"] and message["executable"]:
        name = message["target"]["name"]
        executables.append((name, message["executable"]))

# Measured long binaries first. Keep the original executable path under /work.
order = ["phase3", "platform_gateway", "releases", "backups", "notifications", "api"]
executables.sort(key=lambda pair: order.index(pair[0]) if pair[0] in order else len(order))
if not executables:
    sys.exit("Cargo reported no test executables")
Path(sys.argv[1]).write_text("".join(f"{name} {exe}\n" for name, exe in executables))
