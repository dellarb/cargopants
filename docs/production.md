# Production deployment (single-container Compose example)

This guide describes the production-shaped deployment of the platform: the
same one container and one `./data` bind mount as the local example in
[`../compose.yaml`](../compose.yaml), hardened in
[`../compose.production.yaml`](../compose.production.yaml) and started by
[`../scripts/quickstart-production.sh`](../scripts/quickstart-production.sh).
Nothing here adds a second container, a Docker socket, an external
database or extra privileges: the Compose model stays one service. The
local example remains the loopback development/testing setup; this file is
for a long-running host.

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
  [release-checklist.md](release-checklist.md), Supported kernels);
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

The script builds the runtime image, creates the data directory if it is
missing (mode `0700`, see below), writes an env file (default `.env`,
mode `0600`) holding the management hostname and a freshly generated
bootstrap key, probes that the container user can write the data
directory, starts the stack detached, and waits until the management
hostname answers on the loopback port. It never prints the bootstrap
key: save the `<ENV>_BOOTSTRAP_KEY` value from the env file in your
credential store, then remove that line from the env file and recreate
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
| `PLATFORM_DATA_UID` / `PLATFORM_DATA_GID` | `10001` | Host owner the data directory must have (see user namespaces below). |
| `PLATFORM_ENV_FILE` | `.env` | Env file with the management hostname and (first boot only) the bootstrap key. |
| `PLATFORM_HTTP_PORT` | `8080` | Host loopback port the container publishes. |
| `PLATFORM_MEM_LIMIT`, `PLATFORM_CPUS`, `PLATFORM_PIDS_LIMIT` | see Resource limits | Passed through to Compose interpolation. |
| `COMPOSE_PROJECT_NAME` | Compose default | Project/container naming; set it to run a disposable stack beside another one. |

Re-running the quickstart is safe: an existing env file and data
directory are kept, the image rebuild is cached, and `up -d` is a no-op
when nothing changed.

## Data directory, ownership and user namespaces

- The data directory is the only persistent state (platform DB, app
  data, releases, logs). It must already exist: the Compose file sets
  `create_host_path: false` so a missing or mistyped path fails
  immediately instead of being created root-owned by the daemon.
- Inside the container the platform runs as `10001:10001` (the image
  default, also pinned with `user:` in the Compose file) and the image
  ships `/data` owned by that pair. On a plain Docker host the host
  directory must therefore be owned by `10001:10001`, mode `0700`:

  ```sh
  sudo install -d -m 0700 -o 10001 -g 10001 ./data
  ```

- **User namespaces change which host UID that is.** With daemon
  user-namespace remapping or rootless Docker, container UID `10001` is
  mapped to a host UID from the subordinate range, so `10001:10001` on
  the host is *wrong* — the directory must be owned by the mapped host
  UID/GID. Set `PLATFORM_DATA_UID`/`PLATFORM_DATA_GID` to that mapped
  pair for the quickstart's creation and ownership check, fix ownership
  accordingly (`sudo chown <mapped-uid>:<mapped-gid> ./data`), and rely
  on the quickstart's writability probe (it runs the image user against
  the actual mount) as the authoritative test. Do not work around an
  ownership error by making the directory world-writable.
- Back the directory up before upgrading and treat it as the asset to
  protect; the backup, upgrade and rollback procedure (both for images that
  keep the bundled PocketBase version and for ones that change it) is in
  [release-checklist.md](release-checklist.md). The encryption key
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
