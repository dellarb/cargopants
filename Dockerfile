# syntax=docker/dockerfile:1
# Runtime image: gateway + launcher + provisioning hook. It ships no PocketBase (D137): the
# gateway downloads each pinned version when first needed and caches it under /data.
# D103: no bundled extension workers, runtime libraries or their licences are in the image
# (the bundled extension runtime was removed). Root entry for the
# bootstrap only; the gateway then keeps five Docker-default capabilities to run each app as its
# own uid (D49) and every worker has none; default seccomp; Landlock optional.
# All pinned base images are multi-arch indexes containing linux/arm64, and TARGETARCH
# (provided by BuildKit) selects the matching PocketBase, so the same Dockerfile builds
# natively on AMD64 and ARM64 hosts; cross-building an ARM64 image from an AMD64 host needs
# `docker buildx build --platform linux/arm64`; ARM64 is untested on real hardware.

# Only the target architecture's verified connector enters the runtime.
FROM scratch AS connector-amd64
ADD --checksum=sha256:758796d8fdea3c095a6899865e50a7a80b99d12d63a6e0e881ac14dcb1da51c2 https://github.com/cloudflare/cloudflared/releases/download/2026.12.2/cloudflared-linux-amd64 /cloudflared
FROM scratch AS connector-arm64
ADD --checksum=sha256:4dcab96c353485a9b7f3919c2762f2875560553469460c821a696b6f16e2d947 https://github.com/cloudflare/cloudflared/releases/download/2026.12.2/cloudflared-linux-arm64 /cloudflared
FROM connector-${TARGETARCH} AS connector
ADD --checksum=sha256:58d1e17ffe5109a7ae296caafcadfdbe6a7d176f0bc4ab01e12a689b0499d8bd https://raw.githubusercontent.com/cloudflare/cloudflared/2026.12.2/LICENSE /LICENSE

# TEST IMAGE ONLY (the runtime target never builds this stage): every catalogue runtime, so the
# offline e2e suite can seed a gateway's cache. Built from pocketbase.lock alone. A runtime already
# fetched into the build context (build/<arch>/runtimes/<version>/pocketbase) and matching the
# lock's SHA-256 is reused without touching the network; anything missing or mismatched is
# downloaded, SHA-256 checked against the same lock, and fails the build on any mismatch.
# The download is a BuildKit cache mount so a cold-context rebuild reuses the zip.
FROM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0 AS runtimes
ARG TARGETARCH
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl python3 \
    && rm -rf /var/lib/apt/lists/*
# The pattern makes build/ optional: it is not in Git, so a fresh clone has none.
COPY pocketbase.lock buil[d] /ctx/
RUN --mount=type=cache,id=pocketbase-downloads-${TARGETARCH},target=/pb-cache \
    set -eu; \
    mkdir -p /out; \
    python3 -I - <<'PY'
import hashlib, json, os, subprocess, sys, tempfile, zipfile
arch = os.environ["TARGETARCH"]
lock = json.load(open("/ctx/pocketbase.lock"))

def sha_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()

# pocketbase.lock pins the upstream release SHA-256, which is the digest of the release zip
# (the same value upstream's checksums.txt publishes), not of the extracted binary.
for version, digests in lock["versions"].items():
    digest = digests[arch]
    cached = f"/ctx/{arch}/runtimes/{version}/pocketbase"
    out = f"/out/{version}/pocketbase"
    os.makedirs(os.path.dirname(out), exist_ok=True)
    # The host fetcher (scripts/fetch-pocketbase.sh) writes the zip's SHA-256 beside the
    # extracted binary as .sha256 and has already verified it. Compare that marker to the lock
    # digest; hashing the extracted binary can never match, which forced a re-download each build.
    marker = f"/ctx/{arch}/runtimes/{version}/.sha256"
    marked = os.path.isfile(marker) and open(marker).read().strip() == digest
    if os.path.isfile(cached) and (marked or sha_file(cached) == digest):
        with open(cached, "rb") as src, open(out, "wb") as dst:
            while chunk := src.read(1 << 20):
                dst.write(chunk)
        print(f"pocketbase {version} ({arch}): local build context, SHA-256 verified")
        continue
    urls = [lock[k].replace("{version}", version).replace("{arch}", arch) for k in ("mirror", "url")]
    dirs = [d for d in ("/pb-cache", tempfile.gettempdir()) if os.path.isdir(d) and os.access(d, os.W_OK)]
    if not dirs:
        sys.exit("no writable directory for the PocketBase download")
    name = urls[0].rsplit("/", 1)[-1]
    zip_path = next((os.path.join(d, name) for d in dirs
                     if os.path.isfile(os.path.join(d, name)) and sha_file(os.path.join(d, name)) == digest), None)
    if zip_path is None:
        partial = os.path.join(dirs[0], name + ".part")
        for url in urls:
            got = subprocess.run(["curl", "--fail", "--silent", "--show-error", "--location", "--retry", "3", url, "-o", partial])
            if got.returncode == 0 and sha_file(partial) == digest:
                break
            print(f"pocketbase {version} ({arch}): no verified download from {url}", file=sys.stderr)
        else:
            sys.exit(f"pocketbase {version} ({arch}): SHA-256 verified download failed from every location")
        zip_path = os.path.join(dirs[0], name)
        os.replace(partial, zip_path)
    with zipfile.ZipFile(zip_path) as z, z.open("pocketbase") as src, open(out, "wb") as dst:
        while chunk := src.read(1 << 20):
            dst.write(chunk)
    os.chmod(out, 0o755)
    print(f"pocketbase {version} ({arch}): downloaded, SHA-256 verified")

PY

FROM rust:1.90-slim-trixie@sha256:7fa728f3678acf5980d5db70960cf8491aff9411976789086676bdf0c19db39e AS build
# TARGETARCH (automatic under BuildKit) keys the cargo cache mounts below, so
# amd64 and arm64 artifacts never share a target directory.
ARG TARGETARCH
RUN apt-get update && apt-get install -y --no-install-recommends libseccomp-dev python3 \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY Cargo.toml Cargo.lock pocketbase.lock ./
COPY src ./src
COPY contract ./contract
COPY examples/sample-app ./examples/sample-app
# Persistent BuildKit caches: the crate registry and the cargo target dir
# survive across builds on this builder, so a source-only change recompiles
# this crate instead of every dependency (~150 s cold -> seconds warm).
# `sharing=locked` serialises concurrent builds on the same cache rather
# than letting two cargos share one target dir. Clear with
# `docker builder prune` if a cache is ever suspected poisoned; cargo's
# own fingerprints re-verify everything.
COPY launcher ./launcher
COPY LICENSE THIRD_PARTY_NOTICES.md ./
COPY scripts/cli_licenses.py ./scripts/
# One RUN: cache-mount contents are not committed to the image layer, so the
# binary must be consumed (named, installed) in the same step that builds it.
# Binary names come from the single naming module (`gateway names`), never from this file.
RUN --mount=type=cache,id=platform-cargo-registry-${TARGETARCH},target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=platform-cargo-target-${TARGETARCH},target=/src/target,sharing=locked \
    set -eu; \
    cargo build --release --locked; \
    eval "$(target/release/gateway names | sed 's/^/export /')"; \
    mkdir -p /out/bin /out/libexec /out/test; \
    gcc -O2 -Wall -Wextra -Werror "-DPUBLIC_URL_ENV=\"${PUBLIC_URL_ENV}\"" launcher/launcher.c -lseccomp -o "/out/bin/${LAUNCHER_NAME}"; \
    install -m 0755 target/release/gateway /out/bin/gateway; \
    cp -r launcher/provision /out/libexec/provision; \
    cp -r launcher/cron /out/libexec/cron; \
    gcc -static -O2 -Wall -Wextra -Werror launcher/native-check.c -o /out/test/native-check; \
    gcc -O2 -Wall -Wextra -Werror -DREQUIRED_ABI=99 "-DPUBLIC_URL_ENV=\"${PUBLIC_URL_ENV}\"" launcher/launcher.c -lseccomp -o /out/test/launcher-abi99; \
    mkdir -p "/out/doc/${BINARY_NAME}"; \
    cp LICENSE THIRD_PARTY_NOTICES.md "/out/doc/${BINARY_NAME}/"; \
    cargo metadata --locked --format-version 1 > /tmp/metadata.json; \
    python3 -I scripts/cli_licenses.py < /tmp/metadata.json > "/out/doc/${BINARY_NAME}/THIRD_PARTY_LICENSES.txt"

FROM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0 AS runtime
ARG TARGETARCH
RUN apt-get update && apt-get install -y --no-install-recommends libseccomp2 restic \
    && rm -rf /var/lib/apt/lists/* \
    && install -d -m 0700 -o 10001 -g 10001 /data
COPY --from=connector --chmod=0755 /cloudflared /usr/local/bin/cloudflared
COPY --from=connector --chmod=0644 /LICENSE /usr/share/doc/cloudflared/LICENSE
COPY --from=build /out/bin/ /usr/local/bin/
COPY --from=build /out/libexec/ /usr/local/libexec/
# Project licence, third-party notices and the Rust crates' licence texts.
COPY --from=build /out/doc/ /usr/share/doc/
# Public CA roots for workers with egress on (D35): the single bundle file only.
COPY --from=build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=build /usr/share/doc/ca-certificates/copyright /usr/share/doc/ca-certificates/copyright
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
RUN apt-get update && apt-get install -y --no-install-recommends python3 restic-rest-server \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /out/test/ /usr/local/bin/
COPY --from=runtimes --chmod=0755 /out/ /opt/seed/runtimes/${TARGETARCH}/
# Give the gateway an alternate sibling launcher for the provisioning failure regression.
RUN mkdir -p /opt/abi99/bin \
    && ln /usr/local/bin/gateway /opt/abi99/bin/gateway \
    && ln -s /usr/local/bin/launcher-abi99 "/opt/abi99/bin/$(gateway names | sed -n 's/^LAUNCHER_NAME=//p')" \
    && ln -s /usr/local/libexec /opt/abi99/libexec
COPY tests/e2e /opt/tests/e2e
COPY --chmod=0755 tests/e2e/cloudflared /usr/local/bin/cloudflared
COPY tests/fixtures /opt/tests/fixtures
COPY examples/Caddyfile examples/Caddyfile.wildcard /opt/tests/
# The harness starts as root like the runtime entry point, so each gateway it starts
# bootstraps and drops to 10001 with only the supervisor capabilities (D49).
USER 0:0
ENTRYPOINT ["python3", "-I", "/opt/tests/e2e/run.py"]
