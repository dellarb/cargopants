#!/usr/bin/env bash
# Test fixture for scripts/console-browser-test.sh: change one thing in the disposable
# gateway's real database on the test volume, to force a console situation the product
# otherwise avoids. Never run against a real deployment; it only touches AGE_VOLUME.
#   console-db.sh drop-identity <app>   remove the app's managed identity row, so the
#                                       automatic console login cannot start
set -euo pipefail
action="${1:?usage: console-db.sh drop-identity <app>}"
app="${2:?usage: console-db.sh drop-identity <app>}"
docker run --rm --user 10001:10001 -v "${AGE_VOLUME:?}:/data" \
  --entrypoint python3 "${AGE_IMAGE:?}" -I -c '
import sqlite3, sys
action, app = sys.argv[1], sys.argv[2]
if action != "drop-identity":
    sys.exit("unknown action " + action)
c = sqlite3.connect("/data/platform.db", timeout=10)
n = c.execute("DELETE FROM delegated_admin WHERE app_id = ?", (app,)).rowcount
c.commit()
if n != 1:
    sys.exit("no managed identity row for " + app)
print("dropped the managed identity of " + app)
' "$action" "$app"
