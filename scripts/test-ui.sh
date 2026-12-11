#!/usr/bin/env bash
# Dashboard client unit tests (mock fetch; see tests/ui/api.test.cjs for what
# these do and do not prove). Exits 2 with a clear message when Node is absent
# rather than pretending the tests ran.
set -euo pipefail
cd "$(dirname "$0")/.."
if ! command -v node >/dev/null 2>&1; then
  echo "test-ui.sh: node is required for the dashboard unit tests (not installed)" >&2
  exit 2
fi
node --check src/dashboard/api.js
node --check src/dashboard/app.js
exec node --test tests/ui/*.test.cjs
