<p align="center"><img src="docs/brand/marketing/readme-banner.svg" alt="Cargo Pants: a pocket for every app"></p>

<p align="center">
  <img src="https://img.shields.io/badge/status-in%20development-orange.svg" alt="In development">
</p>

# Cargo Pants

**Self-hosted PocketBase: run multiple stock PocketBase apps on one server with one Docker container.**
Each app gets its own hostname, data directory and isolated PocketBase process.
Use the dashboard or REST API to deploy releases, manage access and restore backups.

## Quick start

Needs [Linux AMD64 or ARM64](docs/production.md#prerequisites) with Docker and
Compose 2.24+.

1. **Prepare a directory:**

   ```sh
   mkdir cargopants && cd cargopants
   ```

2. **Create a `compose.yaml`:**

   ```yaml
   services:
     platform:
       image: ghcr.io/dellarb/cargopants:latest
       ports:
         - "8080:8080"
       volumes:
         - ./data:/data
       environment:
         MANAGEMENT_HOST: manage.example.com
         MANAGEMENT_KEY: change-me-to-a-long-random-secret
   ```

   `MANAGEMENT_HOST` is the hostname you open the dashboard on, and
   `MANAGEMENT_KEY` is the sign-in key. This trial runs plain HTTP, which is
   the default.

3. **Start Cargo Pants:**

   ```sh
   docker compose up -d
   ```

   Then add `127.0.0.1 manage.example.com` to `/etc/hosts` and open
   `http://manage.example.com:8080/`. Sign in with the management key and choose
   **Apps → New app** to create `notes`, then
   [deploy the sample app](examples/README.md#deploy-from-the-dashboard).

The image is published for `linux/amd64` and `linux/arm64` as `latest` (the
newest release).

Keep `./data` and your `compose.yaml` across restarts: the data directory holds
every app and the encryption key.

The image contains no PocketBase. The first deploy of a version downloads it from this
project's [mirror](https://github.com/dellarb/cargopants-runtimes) (or, if that fails,
PocketBase's official site), checks its pinned SHA-256 and keeps it in `./data`, so
the server needs outbound HTTPS once per version. After that it runs offline.

## Hardened install

For a server, copy the repository's [hardened Compose file](compose.yaml)
instead of the snippet above. It is the same service with the production
settings already in place: the port published on `127.0.0.1` only, memory, CPU,
log and health-check limits, a read-only root filesystem with dropped
capabilities, a private `/dev/shm`, no new privileges, and
`COOKIE_SECURE: "true"` so the dashboard session cookie is Secure-only.

```sh
mkdir -p /srv/platform && cd /srv/platform
cp /path/to/checkout/compose.yaml .
(umask 077
 echo "PLATFORM_IMAGE=ghcr.io/dellarb/cargopants:latest" > .env
 echo "MANAGEMENT_HOST=manage.example.com" >> .env
 echo "MANAGEMENT_KEY=$(openssl rand -hex 32)" >> .env)
docker compose pull
docker compose up -d --wait
```

Then put an HTTPS [reverse proxy](docs/reverse-proxy.md) in front of
`127.0.0.1:8080` and open `https://manage.example.com`. The
[production guide](docs/production.md#install) covers the rest: backups,
upgrades and rollback.

### What `compose.yaml` does for you

The hardened file carries the production defaults so you do not have to write
them. You can leave every one in place.

| Setting | Value | Why |
| --- | --- | --- |
| `ports` | `127.0.0.1:8080:8080` | Loopback only: the proxy on this host connects, the internet cannot. |
| `read_only` | `true` | The root filesystem is read-only; only `/data` and the private `/dev/shm` are writable. |
| `cap_drop` / `cap_add` | `ALL`, then `CHOWN`, `DAC_OVERRIDE`, `FOWNER`, `KILL`, `SETGID`, `SETPCAP`, `SETUID` | Root is used only to bootstrap empty storage; the gateway then serves as UID 10001 with the supervisor capabilities, workers as separate app users with none. |
| `user` | `0:0` | Root only for that bootstrap; the binary drops privileges itself before serving. |
| `security_opt` | `no-new-privileges:true` | No process can gain privileges through setuid or similar. |
| `tmpfs` | `/dev/shm:rw,noexec,nosuid,nodev,size=64m,mode=0700` | A private `/dev/shm` instead of the shared world-writable one; no other tmpfs, so `/tmp` stays read-only. |
| `mem_limit` / `memswap_limit` | `${PLATFORM_MEM_LIMIT:-3g}` | Bounds memory for the gateway and every app, with no swap growth beyond it. |
| `cpus` | `${PLATFORM_CPUS:-2}` | Bounds CPU for the gateway and every app. |
| `pids_limit` | `${PLATFORM_PIDS_LIMIT:-2048}` | Bounds threads for the container; one app is capped at 256 itself. |
| `ulimits.nofile` | `65536` | Room for many open realtime streams (two descriptors each). |
| `stop_grace_period` | `30s` | Lets the gateway stop workers before Docker kills it. |
| `logging` | `json-file`, `10m` × `5` | Bounds container logs on disk. |
| `healthcheck` | `gateway healthcheck` every 30s | Fails when the management hostname's discovery document is not served. |
| `restart` | `unless-stopped` | Restarts after a host reboot; stays stopped when you stop it. |

### Environment variables

Set these in `.env` (mode `0600`) next to `compose.yaml`. The hardened file
already sets a safe value for the ones marked **set in the file** — override
only to change the default.

| Variable | Recommended | What it does |
| --- | --- | --- |
| `MANAGEMENT_HOST` | **required** | The hostname you open the dashboard and API on. |
| `MANAGEMENT_KEY` | **required** | The sign-in key, applied on every start; a new value replaces the old key. |
| `PLATFORM_IMAGE` | `ghcr.io/dellarb/cargopants:latest` | Image to run. Pin a version tag or digest for hand-managed upgrades. |
| `PLATFORM_DATA_PATH` | `./data` (default) | Host directory mounted at `/data`: every app, the platform DB and the encryption key. Back it up. |
| `PLATFORM_HTTP_PORT` | `8080` (default) | Loopback port the reverse proxy connects to. |
| `PLATFORM_ENV_FILE` | `.env` (default) | Path of the env file passed to the container. |
| `COOKIE_SECURE` | `true` (**set in the file**) | Makes the dashboard session and native-admin grant cookies `Secure` and `__Host-` named. Required behind HTTPS; `false` is for plain-HTTP trials only. |
| `TRUSTED_PROXIES` | `gateway` (**set in the file**) | Believes `X-Forwarded-For` from the container's default gateway, so apps see each visitor's real address. Safe only while the port stays on `127.0.0.1`; set it empty to switch off, or list your proxy's address if it is elsewhere. |
| `APPS_CUSTOM_RUNTIME` | `false` (**set in the file**) | `true` lets Host settings and each app's switch permit custom PocketBase releases. |
| `ISOLATION` | `auto` (default) | Worker isolation policy: `auto`, `standard` or `strict`. |
| `ENCRYPTION_KEY` | unset (generated file) | Optional operator-supplied 32-byte base64url key for secrets at rest. When set it is authoritative and never written to disk. |
| `MANAGEMENT_LISTEN` | unset (shared) | Optional separate listener for the management hostname only, e.g. `0.0.0.0:8081` for a private proxy. |
| `PLATFORM_MEM_LIMIT` | `3g` (default) | Memory for the gateway and all apps: about 512 MiB plus 256 MiB per awake app. |
| `PLATFORM_CPUS` | `2` (default) | CPUs for the gateway and all apps. |
| `PLATFORM_PIDS_LIMIT` | `2048` (default) | Threads for the gateway and all apps: allow 128 plus 32 per awake app. |
| `LISTEN` | `0.0.0.0:8080` (default) | Container listener for app and management traffic; matches the published port and must not overlap `MANAGEMENT_LISTEN`. |
| `DATA_DIR` | `/data` (default) | Data directory inside the container; matches the bind mount. |

All variables the gateway reads are in the
[naming table](docs/naming.md#operator-environment-variables). Settings that
change at runtime (max awake apps, request size, log retention, unknown-host
redirects) live in the dashboard, not in the env file.

## Build from source

From a fresh checkout on Linux AMD64 with Docker, Compose 2.24+ and OpenSSL:

```sh
docker compose build
(umask 077
 echo "MANAGEMENT_HOST=manage.example.test" > .env
 echo "MANAGEMENT_KEY=$(openssl rand -hex 32)" >> .env)
docker compose up -d
```

[Compose](compose.yaml) builds the local `cargopants:runtime` image and already
sets `COOKIE_SECURE=true`; set `PLATFORM_IMAGE` in `.env` to run a published
image instead. For a server with DNS and HTTPS, use the
[production guide](docs/production.md#install).

## Documentation

- [Host and app keys](docs/credentials.md) · [Permissions](docs/permissions.md)
- [Agent guide](contract/SKILL.md) · [OpenAPI](contract/openapi.yaml) · [GitHub Actions](examples/github-actions/README.md)
- [All documentation](docs/README.md) · [Changelog](CHANGELOG.md) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md)

## Licence

[AGPL-3.0-only](LICENSE) · [Third-party licences and notices](THIRD_PARTY_NOTICES.md)
