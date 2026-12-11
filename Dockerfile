# syntax=docker/dockerfile:1
# Runtime image: gateway + launcher + pinned PocketBase + provisioning hook. Non-root, no
# capabilities needed, default seccomp. Build context must contain build/<arch>/pocketbase
# (scripts/fetch-pocketbase.sh verifies it against pocketbase.lock). All pinned base images
# are multi-arch indexes containing linux/arm64, and TARGETARCH (provided by BuildKit) selects
# the matching PocketBase, so the same Dockerfile builds natively on AMD64 and ARM64 hosts;
# cross-building an ARM64 image from an AMD64 host needs `docker buildx build --platform
# linux/arm64` (Phase 9; native sign-off pending, see docs/handoffs/phase-9.md).

FROM rust:1.90-slim-trixie@sha256:7fa728f3678acf5980d5db70960cf8491aff9411976789086676bdf0c19db39e AS build
RUN apt-get update && apt-get install -y --no-install-recommends libseccomp-dev \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY contract ./contract
RUN cargo build --release --locked
COPY launcher ./launcher
# Binary names come from the single naming module (`gateway names`), never from this file.
RUN set -eu; \
    eval "$(target/release/gateway names | sed 's/^/export /')"; \
    mkdir -p /out/bin /out/libexec /out/test; \
    gcc -O2 -Wall -Wextra -Werror launcher/launcher.c -lseccomp -o "/out/bin/${LAUNCHER_NAME}"; \
    install -m 0755 target/release/gateway /out/bin/gateway; \
    cp -r launcher/provision /out/libexec/provision; \
    cp -r launcher/cron /out/libexec/cron; \
    gcc -static -O2 -Wall -Wextra -Werror launcher/native-check.c -o /out/test/native-check; \
    gcc -O2 -Wall -Wextra -Werror -DREQUIRED_ABI=99 launcher/launcher.c -lseccomp -o /out/test/launcher-abi99

FROM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0 AS runtime
ARG TARGETARCH
RUN apt-get update && apt-get install -y --no-install-recommends libseccomp2 \
    && rm -rf /var/lib/apt/lists/* \
    && mkdir /data && chown 10001:10001 /data
COPY --from=build /out/bin/ /usr/local/bin/
COPY --from=build /out/libexec/ /usr/local/libexec/
# Public CA roots for workers with egress on (D35): the single bundle file only.
COPY --from=build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY build/${TARGETARCH}/pocketbase /usr/local/bin/pocketbase
USER 10001:10001
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/gateway"]

FROM runtime AS test
USER root
RUN apt-get update && apt-get install -y --no-install-recommends python3 \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /out/test/ /usr/local/bin/
COPY tests/e2e /opt/tests/e2e
COPY tests/fixtures /opt/tests/fixtures
USER 10001:10001
ENTRYPOINT ["python3", "-I", "/opt/tests/e2e/run.py"]
