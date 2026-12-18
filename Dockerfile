# syntax=docker/dockerfile:1
# Runtime image: gateway + launcher + the PocketBase runtime catalogue + provisioning hook + the
# bundled trusted extensions (D95; build/<arch>/pdfium holds the checksum-verified PDFium library,
# scripts/fetch-pdfium.sh, and build/office-oxide-src the checksum-verified Office Oxide source,
# scripts/fetch-office-oxide.sh, compiled into the native office-oxide-worker; D97 adds the
# native mail-parser-worker and msg-parser-worker crates from their pinned crates.io releases,
# extensions/mail-parser and extensions/msg-parser; D100 adds the native rxing-worker crate
# from its pinned crates.io release, extensions/rxing). Root entry for the
# bootstrap only; the gateway then keeps five Docker-default capabilities to run each app as its
# own uid (D49) and every worker has none; default seccomp; Landlock optional. Build context must contain
# build/<arch>/runtimes/<version>/pocketbase for every version in pocketbase.lock (D84;
# scripts/fetch-pocketbase.sh verifies each against the lock). All pinned base images
# are multi-arch indexes containing linux/arm64, and TARGETARCH (provided by BuildKit) selects
# the matching PocketBase, so the same Dockerfile builds natively on AMD64 and ARM64 hosts;
# cross-building an ARM64 image from an AMD64 host needs `docker buildx build --platform
# linux/arm64` (Phase 9; native sign-off pending, see docs/handoffs/phase-9.md).

FROM rust:1.90-slim-trixie@sha256:7fa728f3678acf5980d5db70960cf8491aff9411976789086676bdf0c19db39e AS build
# TARGETARCH (automatic under BuildKit) keys the cargo cache mounts below, so
# amd64 and arm64 artifacts never share a target directory.
ARG TARGETARCH
RUN apt-get update && apt-get install -y --no-install-recommends libseccomp-dev python3 python3-pip \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY Cargo.toml Cargo.lock pocketbase.lock ./
COPY src ./src
COPY contract ./contract
# Persistent BuildKit caches: the crate registry and the cargo target dir
# survive across builds on this builder, so a source-only change recompiles
# this crate instead of every dependency (~150 s cold -> seconds warm).
# `sharing=locked` serialises concurrent builds on the same cache rather
# than letting two cargos share one target dir. Clear with
# `docker builder prune` if a cache is ever suspected poisoned; cargo's
# own fingerprints re-verify everything.
COPY launcher ./launcher
COPY extensions ./extensions
COPY extensions/python/requirements.txt ./extensions/python/requirements.txt
# D96: the checksum-verified Office Oxide source (scripts/fetch-office-oxide.sh) the
# office-oxide-worker crate builds against; the worker is a native executable in /out.
COPY build/office-oxide-src ./build/office-oxide-src
# One RUN: cache-mount contents are not committed to the image layer, so the
# binary must be consumed (named, installed) in the same step that builds it.
# Binary names come from the single naming module (`gateway names`), never from this file.
RUN --mount=type=cache,id=platform-cargo-registry-${TARGETARCH},target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=platform-cargo-target-${TARGETARCH},target=/src/target,sharing=locked \
    set -eu; \
    cargo build --release --locked; \
    eval "$(target/release/gateway names | sed 's/^/export /')"; \
    mkdir -p /out/bin /out/libexec /out/test /out/libexec/extensions/pdfium /out/libexec/extensions/office-oxide /out/libexec/extensions/mail-parser /out/libexec/extensions/msg-parser /out/libexec/extensions/rxing; \
    cargo build --release --locked --manifest-path extensions/pdfium/Cargo.toml --target-dir /src/target/extensions; \
    install -m 0755 target/extensions/release/pdfium-worker /out/libexec/extensions/pdfium/pdfium-worker; \
    cargo build --release --locked --manifest-path extensions/office-oxide/Cargo.toml --target-dir /src/target/extensions/office-oxide; \
    install -m 0755 target/extensions/office-oxide/release/office-oxide-worker /out/libexec/extensions/office-oxide/office-oxide-worker; \
    cargo build --release --locked --manifest-path extensions/mail-parser/Cargo.toml --target-dir /src/target/extensions/mail-parser; \
    install -m 0755 target/extensions/mail-parser/release/mail-parser-worker /out/libexec/extensions/mail-parser/mail-parser-worker; \
    cargo build --release --locked --manifest-path extensions/msg-parser/Cargo.toml --target-dir /src/target/extensions/msg-parser; \
    install -m 0755 target/extensions/msg-parser/release/msg-parser-worker /out/libexec/extensions/msg-parser/msg-parser-worker; \
    cargo build --release --locked --manifest-path extensions/rxing/Cargo.toml --target-dir /src/target/extensions/rxing; \
    install -m 0755 target/extensions/rxing/release/rxing-worker /out/libexec/extensions/rxing/rxing-worker; \
    mkdir -p /out/libexec/extensions/python/site-packages; \
    cp -R extensions/python/worker /out/libexec/extensions/python/worker; \
    install -m 0755 extensions/python/document-worker /out/libexec/extensions/python/document-worker; \
    python3 -m pip install --disable-pip-version-check --no-cache-dir --require-hashes --only-binary=:all: \
        --target=/out/libexec/extensions/python/site-packages -r extensions/python/requirements.txt; \
    gcc -O2 -Wall -Wextra -Werror "-DPUBLIC_URL_ENV=\"${PUBLIC_URL_ENV}\"" launcher/launcher.c -lseccomp -o "/out/bin/${LAUNCHER_NAME}"; \
    install -m 0755 target/release/gateway /out/bin/gateway; \
    cp -r launcher/provision /out/libexec/provision; \
    cp -r launcher/cron /out/libexec/cron; \
    gcc -static -O2 -Wall -Wextra -Werror launcher/native-check.c -o /out/test/native-check; \
    gcc -static -O2 -Wall -Wextra -Werror launcher/extension-probe.c -o /out/test/extension-probe; \
    gcc -O2 -Wall -Wextra -Werror -DREQUIRED_ABI=99 "-DPUBLIC_URL_ENV=\"${PUBLIC_URL_ENV}\"" launcher/launcher.c -lseccomp -o /out/test/launcher-abi99

FROM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0 AS runtime
ARG TARGETARCH
RUN apt-get update && apt-get install -y --no-install-recommends libseccomp2 python3 \
    && rm -rf /var/lib/apt/lists/* \
    && install -d -m 0700 -o 10001 -g 10001 /data
COPY --from=build /out/bin/ /usr/local/bin/
COPY --from=build /out/libexec/ /usr/local/libexec/
# Public CA roots for workers with egress on (D35): the single bundle file only.
COPY --from=build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
# D95: the bundled extension runtime library and its third-party notices, root-owned and read-only
# next to the worker the build stage installed; the gateway checks both before every call.
COPY --chmod=0755 build/${TARGETARCH}/pdfium/libpdfium.so /usr/local/libexec/extensions/pdfium/libpdfium.so
COPY --chmod=0644 build/${TARGETARCH}/pdfium/LICENSE /usr/local/share/licenses/pdfium/LICENSE
COPY build/${TARGETARCH}/pdfium/licenses/ /usr/local/share/licenses/pdfium/third-party/
# D95: the Office Oxide worker is a native Rust executable built above from the pinned source
# (build/office-oxide-src, scripts/fetch-office-oxide.sh); its licences ship beside PDFium's.
COPY --chmod=0644 build/office-oxide-src/LICENSE-MIT /usr/local/share/licenses/office-oxide/LICENSE-MIT
COPY --chmod=0644 build/office-oxide-src/LICENSE-APACHE /usr/local/share/licenses/office-oxide/LICENSE-APACHE
COPY --chmod=0644 build/office-oxide-src/NOTICE /usr/local/share/licenses/office-oxide/NOTICE
# D97: the email workers are native Rust executables built from pinned crates.io releases
# (extensions/mail-parser, extensions/msg-parser); their upstream licence texts ship beside
# Office Oxide's.
COPY --chmod=0644 extensions/mail-parser/licenses/Apache-2.0.txt /usr/local/share/licenses/mail-parser/Apache-2.0.txt
COPY --chmod=0644 extensions/mail-parser/licenses/MIT.txt /usr/local/share/licenses/mail-parser/MIT.txt
COPY --chmod=0644 extensions/msg-parser/licenses/LICENSE-MIT /usr/local/share/licenses/msg-parser/LICENSE-MIT
# D100: the rxing worker is a native Rust executable built from the pinned rxing crates.io
# release (extensions/rxing); its upstream licence (Apache-2.0, as is ZXing's, which it
# reimplements) ships beside the others.
COPY --chmod=0644 extensions/rxing/licenses/LICENSE-APACHE-2.0.txt /usr/local/share/licenses/rxing/LICENSE-APACHE-2.0.txt
# D101: the document workers are one Python program (extensions/python/document-worker) run by the
# image's python3 with the pinned, hashed engines installed beside it (site-packages under the
# worker's own directory, covered by the launcher's rule on that directory); their upstream
# licence texts ship beside the others.
COPY --chmod=0644 extensions/python/licenses/ /usr/local/share/licenses/python-document/
# D84: every catalogue runtime, root-owned and read-only to every app identity; the gateway
# refuses to start if one is missing or writable by anyone but root.
COPY --chmod=0755 build/${TARGETARCH}/runtimes/ /usr/local/libexec/pocketbase/
# The entry point starts as root ONLY for the gateway's early bootstrap
# (src/bootstrap.rs): it initializes a fresh empty /data, drops to
# 10001:10001 keeping only the supervisor capabilities (CHOWN, DAC_OVERRIDE,
# KILL, SETGID, SETUID; D49) and verifies the drop before any listener binds
# or worker launches. Every worker runs as its app's own uid with no
# capabilities. Compose grants exactly the bootstrap + supervisor set and
# drops all others. Never widen this.
USER 0:0
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/gateway"]

FROM runtime AS test
USER root
RUN apt-get update && apt-get install -y --no-install-recommends python3 \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /out/test/ /usr/local/bin/
# Give the gateway an alternate sibling launcher for the provisioning failure regression.
RUN mkdir -p /opt/abi99/bin \
    && ln /usr/local/bin/gateway /opt/abi99/bin/gateway \
    && ln -s /usr/local/bin/launcher-abi99 "/opt/abi99/bin/$(gateway names | sed -n 's/^LAUNCHER_NAME=//p')" \
    && ln -s /usr/local/libexec /opt/abi99/libexec
COPY tests/e2e /opt/tests/e2e
COPY tests/fixtures /opt/tests/fixtures
# The harness starts as root like the runtime entry point, so each gateway it starts
# bootstraps and drops to 10001 with only the supervisor capabilities (D49).
USER 0:0
ENTRYPOINT ["python3", "-I", "/opt/tests/e2e/run.py"]
