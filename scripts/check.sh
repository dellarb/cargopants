#!/usr/bin/env bash
# Run the Phase 0 contract gate in a pinned Python container.
# Usage: scripts/check.sh [linux/amd64|linux/arm64]   (default: host arch)
set -euo pipefail
cd "$(dirname "$0")/.."
image="python:3.13-slim@sha256:168d3a5d10f2152f8e8d77b6843ac82c22a846cfefeef7afdf9aa630404e82a7"
platform=()
[ $# -ge 1 ] && platform=(--platform "$1")
docker run --rm "${platform[@]}" --network bridge -v "$PWD:/src:ro" -w /src "$image" sh -ec '
  uname -m
  python -m pip install -q --disable-pip-version-check --root-user-action=ignore \
    --require-hashes --only-binary=:all: -r scripts/requirements-contract.txt
  export PYTHONDONTWRITEBYTECODE=1
  python -m unittest discover -s tests -v 2>&1
  python scripts/contract_checks.py check
'
