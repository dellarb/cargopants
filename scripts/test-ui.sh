#!/usr/bin/env bash
# Dashboard unit tests use the common timing, diagnostics and history.
set -euo pipefail
cd "$(dirname "$0")/.."
exec scripts/test.sh --suite ui "$@"
