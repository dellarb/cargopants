#!/usr/bin/env bash
# Synthetic schema-6 to schema-7 upgrade using local test images. Build the
# baseline test stage from 669d303 and the current one with scripts/e2e.sh.
set -euo pipefail
volume=$(docker volume create)
trap 'docker volume rm "$volume" >/dev/null' EXIT
run=(docker run --rm -i --network none --read-only --init --security-opt no-new-privileges:true
     --cap-drop ALL -v "$volume:/data" -w /opt/tests/e2e --entrypoint python3)
old() { "${run[@]}" --user 10001:10001 "${BASELINE_IMAGE:-platform-test-baseline}" -; }
current() {
  "${run[@]}" --user 0:0 --cap-add CHOWN --cap-add DAC_OVERRIDE --cap-add KILL \
    --cap-add FOWNER --cap-add SETGID --cap-add SETPCAP --cap-add SETUID "${TEST_IMAGE:-platform-test}" -
}
old <<'PY'
from harness import *
g = Gateway("/data", log=Path("/data/test.log")).start()
try:
    g.create_app("sample", "sample.example.test")
    g.stop()
    seed_release(g.data, "sample", "1")
    g.start()
    assert g.host("sample.example.test", path="/api/health")[0] == 200
finally:
    g.stop()
data = g.data / "apps/sample/pb_data"
assert (data / "data.db").stat().st_uid == 10001
(data / "marker").write_text("preserve me")
PY
current <<'PY'
from harness import *
g = Gateway("/data", log=Path("/data/test.log"))
data = g.data / "apps/sample/pb_data"
key = (g.data / NAMES["ENCRYPTION_KEY_FILE"]).read_bytes()
for _ in range(2):
    g.start()
    try:
        with g.db() as db:
            uid, = db.execute("SELECT uid FROM apps WHERE id='sample'").fetchone()
        assert uid == APP_ID_MIN
        for f in (data, data / "data.db", data / "marker"):
            assert (f.stat().st_uid, f.stat().st_gid) == (uid, uid)
        assert (data / "marker").read_text() == "preserve me"
        assert (g.data / NAMES["ENCRYPTION_KEY_FILE"]).read_bytes() == key
        assert g.host("sample.example.test", path="/api/health")[0] == 200
    finally:
        g.stop()
PY
old <<'PY'
from harness import *
rc, log = Gateway("/data", log=Path("/data/rollback.log")).start(expect_failure=True)
assert rc and "refusing to run an older build" in log, log
print("PASS upgrade, repeat startup, ownership, data, key and older-build refusal")
PY
