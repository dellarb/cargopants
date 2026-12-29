#!/usr/bin/env bash
# Test fixture for scripts/browser-test.sh: move every stored session of the
# disposable gateway under test into the idle-expired or absolutely-expired
# state, by editing its real database on the test volume. Never run against a
# real deployment; it only touches the volume named in AGE_VOLUME.
set -euo pipefail
kind="${1:?usage: age-sessions.sh idle|absolute}"
docker run --rm --user 10001:10001 -v "${AGE_VOLUME:?}:/data" \
  --entrypoint python3 "${AGE_IMAGE:?}" -I -c '
import datetime, sqlite3, sys
kind = sys.argv[1]
now = datetime.datetime.now(datetime.timezone.utc)
stamp = lambda d: d.strftime("%Y-%m-%dT%H:%M:%SZ")
if kind == "idle":
    # D10: a session goes idle after 24 hours without activity. Age it past that.
    col, val = "last_seen_at", now - datetime.timedelta(hours=25)
elif kind == "absolute":
    col, val = "expires_at", now - datetime.timedelta(seconds=5)
else:
    sys.exit("unknown kind " + kind)
c = sqlite3.connect("/data/platform.db", timeout=10)
n = c.execute("UPDATE sessions SET " + col + " = ?", (stamp(val),)).rowcount
c.commit()
if n < 1:
    sys.exit("no session rows to age")
print("aged " + str(n) + " session(s): " + kind)
' "$kind"
