# Production deployment (single-container Compose example)

This guide describes the production-shaped deployment of the platform: the
same one long-running platform container and one `./data` bind mount as
the local example in [`../compose.yaml`](../compose.yaml), hardened in
[`../compose.production.yaml`](../compose.production.yaml) and started by
[`../scripts/quickstart-production.sh`](../scripts/quickstart-production.sh).
The only addition is `data-init`, a one-shot service that runs before the
platform and makes a missing or empty data directory usable (see [Data
directory](#data-directory-ownership-and-user-namespaces)). It uses the
*same image* as the platform and only the shell/coreutils already in it.
The initializer is the approved exception to the runtime privilege rules.
It runs offline as root with only CHOWN, FOWNER and DAC_READ_SEARCH.
The long-running service drops all capabilities. The local example
remains the loopback development/testing setup; this file is for a
long-running host.

Operator variables are written `<ENV>_NAME` below (see
[naming.md](naming.md)); the quickstart derives the real prefix from the
built binary, exactly like the local bootstrap in the top-level README.

## Prerequisites (checked before anything starts)

The quickstart fails fast, in this order, instead of starting a stack that
can only fail later per worker:

- A Linux host whose kernel is **6.12 or newer with Landlock in the
  active LSM list**: the sandbox launcher requires Landlock ABI 6 or
  newer (`/sys/kernel/security/lsm` must contain `landlock`). Older or
  unconfigured kernels fail closed per worker (see
  the operator-held release checklist, Supported kernels);
  the quickstart refuses to start at all so the host gets fixed first.
- Docker with Compose v2, reachable daemon, and the pinned PocketBase
  binary already fetched (`scripts/fetch-pocketbase.sh`).
- AMD64 is the supported target; native ARM64 packaging is code-ready
  but ARM64 support is not claimed (see the top-level README).
- A hostname without a scheme or port for `<ENV>_MANAGEMENT_HOST`
  (for example `manage.example.com`).

The runtime seccomp profile stays Docker's default and the Compose file
drops all capabilities: do not add elevated capabilities to "fix" a
kernel prerequisite — fix the kernel/host configuration instead.

## Quickstart

```sh
scripts/fetch-pocketbase.sh
MANAGEMENT_HOST=manage.example.com scripts/quickstart-production.sh
```

The script builds the runtime image, creates the data directory itself
when it is missing and permitted (mode `0700`, see below; otherwise it
leaves creation to the Compose `data-init` service), writes an env file
(default `.env`, mode `0600`) holding the management hostname and a
freshly generated bootstrap key, runs `data-init`, probes that the
container user can write the data directory, starts the stack detached,
and waits until the management hostname answers on the loopback port.
It never prints the bootstrap key: save the `<ENV>_BOOTSTRAP_KEY` value
from the env file in your credential store, then remove that line from
the env file and recreate
the container (`docker compose -f compose.production.yaml up -d
--force-recreate`). After first boot the gateway ignores the bootstrap
variable and logs a warning while it is still set.

If you would rather not do that one-time save-and-remove dance, use the
standalone management key instead: put `<ENV>_MANAGEMENT_KEY` in the env
file and keep it (no bootstrap variable at all). It is applied on every
start, and changing it later replaces only that one key. Both credentials —
the encryption key and the management key, including precedence, refusals and
private backup — are described in [credentials.md](credentials.md).

Useful overrides are environment variables, so the same commands work
unattended (CI, a disposable test host, a fresh VPS):

| Variable | Default | Meaning |
| --- | --- | --- |
| `MANAGEMENT_HOST` | *(required)* | Dedicated management hostname. |
| `PLATFORM_DATA_PATH` | `./data` | Host data directory bind-mounted at `/data`. |
| `PLATFORM_DATA_UID` / `PLATFORM_DATA_GID` | `10001` | Host owner the quickstart tries for a data directory it creates itself, and the owner it warns about (see user namespaces below). `docker compose up` on its own initializes a missing/empty directory to the in-container `10001:10001` regardless. |
| `PLATFORM_IMAGE` | `platform:runtime` | Image reference for *both* the platform and `data-init`. The default is the locally built tag; for a registry install set it to the published reference (see Registry-image installs below). |
| `PLATFORM_ENV_FILE` | `.env` | Env file with the management hostname and (first boot only) the bootstrap key. |
| `PLATFORM_HTTP_PORT` | `8080` | Host loopback port the container publishes. |
| `PLATFORM_MEM_LIMIT`, `PLATFORM_CPUS`, `PLATFORM_PIDS_LIMIT` | see Resource limits | Passed through to Compose interpolation. |
| `COMPOSE_PROJECT_NAME` | Compose default | Project/container naming; set it to run a disposable stack beside another one. |

Re-running the quickstart is safe: an existing env file and data
directory are kept, the image rebuild is cached, and `up -d` is a no-op
when nothing changed.

## Data directory, ownership and user namespaces

- The data directory is the only persistent state (platform DB, app
  data, releases, logs). Point `PLATFORM_DATA_PATH` (default `./data`)
  at a real directory — not a symlink: Docker resolves the configured
  host path when mounting, and `data-init` refuses a symlink at
  `/data` and never chases links inside the data directory.
- `docker compose up` alone now handles first start. The Compose files
  let the daemon create a missing host path (`create_host_path: true`,
  which creates it root-owned and empty), and the platform is gated on
  the one-shot `data-init` service (`depends_on:
  condition: service_completed_successfully`). `data-init` runs the
  same image as the platform as container root with `cap_drop: [ALL]`
  plus exactly `CHOWN`, `FOWNER` and `DAC_READ_SEARCH`, a read-only
  root filesystem, `no-new-privileges`, no network and no env file;
  its only writable mount is that same `/data` bind. It applies
  exactly these rules — and nothing else:

  | `/data` as mounted | `data-init` behaviour |
  | --- | --- |
  | Missing (daemon-created), or an existing **empty** directory | Set owner `10001:10001` (the runtime user) and mode `0700` on that one directory. No recursion: there is nothing inside an empty directory to touch. |
  | **Non-empty** and owned by `10001:10001` | Leave owner, mode and every file exactly as they are. Idempotent across restarts and recreations; backups restored with their ownership/modes are compatible. |
  | **Non-empty** but owned by anything else | **Fail**, before changing anything, with the actual owner and host-side recovery guidance. Existing data is never silently `chown`ed/`chmod`ed (recursively or otherwise). |
  | A symlink, not a directory, or not a mount point | **Fail** with guidance; the image-owned `/data` is never modified instead. |
  | Ownership cannot be read or changed (unsupported mapping, read-only mount, …) | **Fail** with the mapping recovery guidance below. The platform does not start. |

  So a fresh checkout needs no `sudo install …` step, and an existing
  install keeps working unchanged. If initialization fails, fix it on
  the host *outside* the container — on a plain Docker host, for
  example `sudo install -d -m 0700 -o 10001 -g 10001 ./data` for a new
  directory, or `sudo chown 10001:10001 ./data` (the directory only;
  you are fixing the top-level owner of your own restored backup) —
  then re-run `docker compose up -d`. Never make the directory
  world-writable to work around an ownership error.
- Inside the container the platform runs as `10001:10001` (the image
  default, also pinned with `user:` in the Compose file) and the image
  ships `/data` owned by that pair.
- **User namespaces change which host UID that is — untested here.**
  With daemon user-namespace remapping or rootless Docker, container
  UID `10001` is mapped to a host UID from the subordinate range, so
  `10001:10001` on the host is *wrong* — the directory must be owned
  by the mapped host UID/GID. Automatic initialization is **not
  claimed** for rootless/user-namespace hosts: if the mapping does not
  cover `10001`, `data-init` fails closed as above. For such hosts,
  pre-create the host directory owned by the mapped pair (mode
  `0700`; from inside the container that appears as `10001:10001`, so
  `data-init` is then a no-op), set
  `PLATFORM_DATA_UID`/`PLATFORM_DATA_GID` to the mapped pair for the
  quickstart's creation and ownership check, and rely on the
  quickstart's writability probe (it runs the image user against the
  actual mount) as the authoritative test.

### Registry-image installs (no build)

Both Compose files take the image reference from `PLATFORM_IMAGE`
(default `platform:runtime`, the locally built tag) for the platform
*and* `data-init`, so both always run the same image. To install from
a published registry image instead of building, copy the standalone
production file to the deployment directory, point `PLATFORM_IMAGE`
at the published reference, and remove the `build:` block from **both**
services (with no build context present, a leftover `build:` would be
asked to build):

```sh
mkdir -p /srv/platform && cd /srv/platform
cp </path/to/checkout>/compose.production.yaml .
export PLATFORM_IMAGE=<registry>/<image>:<tag>   # both services read this
# In the copied file, delete these three lines under BOTH data-init
# and platform (leave their image: ${PLATFORM_IMAGE:-platform:runtime} lines):
#     build:
#       context: .
#       target: runtime
docker compose -f compose.production.yaml pull
prefix=$(docker run --rm --entrypoint /usr/local/bin/gateway "$PLATFORM_IMAGE" names \
  | sed -n 's/^ENV_PREFIX=//p')
(umask 077; printf '%s_MANAGEMENT_HOST=%s\n%s_BOOTSTRAP_KEY=%s\n' \
  "$prefix" "manage.example.com" "$prefix" "$(openssl rand -hex 32)" > .env)
docker compose -f compose.production.yaml up -d
```

Save the `<ENV>_BOOTSTRAP_KEY` value written to `.env` in your
credential store (see [credentials.md](credentials.md)), then remove
that line and recreate. If first start fails, the reason is in
`docker compose -f compose.production.yaml logs data-init`.

Pin `PLATFORM_IMAGE` to a digest in real deployments. **No image
rebuild is needed for this first-start fix**: `data-init` uses only
`/bin/sh` and coreutils (`stat`, `ls`, `chown`, `chmod`, `grep`)
already present in the runtime image, so an already-published image
works with the updated Compose file as-is. The disposable-workspace
UAT (`scripts/evidence/compose-data-init-uat.sh`) exercises exactly
this shape — a copied standalone file with `build:` removed and only
a prebuilt image tag present, no Dockerfile or source tree — for the
missing-default case.
- Back the directory up before upgrading and treat it as the asset to
  protect; the backup, upgrade and rollback procedure (both for images that
  keep the bundled PocketBase version and for ones that change it) is in the operator-held release checklist. The encryption key
  (`<data>/platform.key`, or the `<ENV>_ENCRYPTION_KEY` value you supplied) is
  deliberately not in `platform.db`, so keep the key itself in your credential
  store, separate from the data backups: restoring a data backup without the
  matching key does not start, and no key is ever regenerated over existing
  data. See [credentials.md](credentials.md). Nothing upgrades itself, and
  a rollback is always the previous image plus the matching data backup. Never print the resolved
  Compose configuration of a live deployment (`docker compose config`
  includes env-file values) in bug reports or logs.

## HTTPS reverse proxy (out of the box)

The gateway serves plain HTTP on the container port and publishes it on
host loopback only. Put a TLS-terminating reverse proxy on the host in
front of it; the proxy must forward the original `Host` header — that is
the only requirement at the normal port. Minimal stock Caddy example
(edit the names; Caddy runs on the host, not as a platform container):

```caddyfile
manage.example.com {
	reverse_proxy 127.0.0.1:8080
}

# One site per app hostname, or a wildcard with a DNS-01 certificate:
*.apps.example.com {
	tls {
		dns <provider> <credentials>
	}
	reverse_proxy 127.0.0.1:8080
}
```

If your published loopback port is not `8080`, use
`127.0.0.1:${PLATFORM_HTTP_PORT}` in the proxy target instead. See
[reverse-proxy.md](reverse-proxy.md) for wildcard DNS/TLS notes and the
shared-Docker-network variant for a containerised proxy such as Nginx
Proxy Manager (untested there). Do not expose the plain-HTTP listener
to other machines directly.

**Trusted proxies are optional and off by default.** Leave
`<ENV>_TRUSTED_PROXIES` unset: an ordinary HTTPS proxy that forwards
`Host` needs no platform setting for the API, the dashboard or app
traffic, and the defaults are served through the stock proxy unchanged.
`<ENV>_TRUSTED_PROXIES` matters only when clients must be told apart
behind the proxy: the per-app native-admin IP allow-list
(`PLATFORM_ADMIN_UI` set to a CIDR list, D28) and what an app's own
PocketBase sees as its client (D43). Set it to the proxy's own address
(a `/32`, never `/0` — the gateway rejects a `/0` entry) for that; with
it unset, an app's PocketBase sees the proxy for every client.

## Resource and PID limits

The Compose file sets conservative outer bounds for the single
container (gateway plus every worker it supervises). They are starting
points to size with your host settings, not a promise that any value
fits every workload:

| Setting | Compose field | Default | Sizing guidance |
| --- | --- | --- | --- |
| Memory | `mem_limit`, `memswap_limit` (equal: no swap beyond the bound) | `3g` (`PLATFORM_MEM_LIMIT`) | The host worker cap defaults to 10 active workers. Budget roughly 512 MiB of gateway overhead plus 256 MiB per active worker slot: `512 MiB + 256 MiB × max_active_workers`. The 3 GiB default matches the default cap of 10. Raise `PLATFORM_MEM_LIMIT` together with the worker cap, or lower the cap — an outer bound below the workers' combined demand lets the kernel OOM-kill the whole container, gateway included. Per-app `PLATFORM_MEMORY_LIMIT` (reactive, via the host/app settings in the API) is the finer-grained control inside this bound. |
| CPU | `cpus` | `2` (`PLATFORM_CPUS`) | A starting throttle covering gateway plus workers; raise it on larger hosts or with higher worker caps. |
| Processes/threads | `pids_limit` | `512` (`PLATFORM_PIDS_LIMIT`) | Each Go worker carries multiple OS threads, which count against the PID limit. Budget at least roughly `128 + 32 × max_active_workers`; raise it together with the worker cap on busy hosts. |

Four concurrent release uploads can hold up to 256 MiB of ZIP bodies
plus parsing and extraction overhead. A fifth receives HTTP 503. Include
this traffic when sizing the gateway. Shutdown signals workers in parallel.

Changing the worker cap happens through the management API host
settings; Compose cannot see that value, which is why the formula above
ties the two together manually. Check the live effect with
`docker compose -f compose.production.yaml ps` and the container's
inspected limits rather than assuming an override landed.

## Restart, health and logs

- **Restart policy:** `restart: unless-stopped`. The container comes
  back after a host reboot or Docker daemon restart by itself, but an
  operator's manual `docker compose stop` is respected (it is not
  restarted until started again). `stop_grace_period: 30s` gives the
  gateway's signal handler time to stop workers before Docker escalates
  to SIGKILL.
- **Healthcheck:** every 30s the gateway binary already in the image
  (`gateway healthcheck`, no new packages and no shell HTTP client)
  requests its anonymous discovery document on the management hostname
  via loopback and succeeds only on a `200` answer — so `healthy` means
  "listening and routing the management host", not merely "process
  alive". A 30s start period covers first-boot database opening on a
  slow host; three failed checks mark the container `unhealthy`.
  Worker health is reported separately per app through the API.
- **Docker logs:** bounded to `10m × 5` files (`json-file`, 50 MiB
  retained per container). The platform's own per-app log retention
  (host settings) is separate and is what the API/dashboard serves.

## Verifying

```sh
docker compose -f compose.production.yaml ps   # running and (healthy)
curl -fsS -H 'Host: manage.example.com' http://127.0.0.1:8080/api/v1/info
```

Then create an app and check that its own hostname serves through the
gateway (the agent flow in [`../examples/`](../examples/README.md), or
the dashboard at the management URL root). Stopping the container with
`docker compose stop` and starting it again, or rebooting the host,
must leave the same apps and data in place: persistence lives entirely
in the data directory.
