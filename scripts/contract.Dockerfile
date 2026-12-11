# Pinned Python image for the contract gate (scripts/check.sh). Dependencies are
# installed at image-build time with the same --require-hashes pins the runner
# used before, so a warm Docker layer cache makes the gate itself ~0.5 s of
# engine time instead of re-downloading and re-installing on every run.
# The layer key includes requirements-contract.txt, so pin changes rebuild.
FROM python:3.13-slim@sha256:168d3a5d10f2152f8e8d77b6843ac82c22a846cfefeef7afdf9aa630404e82a7
COPY requirements-contract.txt /tmp/requirements-contract.txt
RUN python -m pip install -q --disable-pip-version-check --root-user-action=ignore \
    --require-hashes --only-binary=:all: -r /tmp/requirements-contract.txt
ENV PYTHONDONTWRITEBYTECODE=1
WORKDIR /src
