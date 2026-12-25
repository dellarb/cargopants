# Operations reference

Details behind the [production guide](production.md): isolation, the data
directory, sizing, health and logs. You need none of this for an ordinary
install.

## Isolation

Keep the Docker default seccomp profile and the Compose capability lists
as shipped. Select `ISOLATION` in the operator env file. Check
`GET /api/v1/host/status` under `capabilities.isolation` for the requested
mode, active mechanisms and Landlock probe result.

| Mode | UID/GID, permissions, seccomp, no-new-privileges and socket broker | Landlock ABI ≥ 6 | Missing or older Landlock |
| --- | --- | --- | --- |
| `auto` (default) | Required | Used when available | Serve with base controls and report unavailable |
| `standard` | Required | Disabled | Serve with base controls |
| `strict` | Required | Required | Refuse gateway startup |

Once selected, failure to install Landlock refuses the worker. On a host
without Landlock (the `landlock.reason` on the status reports why), choose
`auto` unless you want a definite answer either way: `auto` serves with the
base controls and reports Landlock `unavailable`, `standard` reports it
`disabled`, and `strict` refuses to start at all. Prefer `strict` whenever
the host does offer ABI ≥ 6 or newer. Without Landlock, workers can see
each other's process metadata. The shipped Compose file restricts `/dev/shm`
to root. See [shared memory](#devshm-isolation) and the
[threat model](../internals/threat-model.md#deep-inspection-without-landlock) for details.
Only native AMD64 is supported. A successful host probe alone does not
establish compatibility with all container profiles.

## Data directory, ownership and user namespaces

- The data directory is the only persistent state (platform DB, app
  data, releases, logs). Point `PLATFORM_DATA_PATH` (default `./data`)
  at a real directory — not a symlink: Docker resolves the configured
  host path when mounting, and the bootstrap refuses a symlink at
  `/data` (it opens the directory `O_NOFOLLOW` and never chases links
  inside it).
- `docker compose up` alone handles first start — one service, no
  initializer service, no custom entrypoint, no manual `mkdir`/`chown`.
  The Compose file lets the daemon create a missing host path
  (`create_host_path: true`, which creates it root-owned and empty).
  The image entry point starts as container root with `cap_drop: [ALL]`
  plus exactly `CHOWN`, `DAC_OVERRIDE`, `FOWNER`, `KILL`, `SETPCAP`, `SETGID`
  and `SETUID`, a read-only root filesystem and `no-new-privileges`,
  and the gateway applies exactly these rules — and nothing else —
  before binding any listener or launching any worker:

  | `/data` as mounted | Bootstrap behaviour |
  | --- | --- |
  | Missing (daemon-created, or a single missing path), or an existing **empty** directory | Set owner `10001:10001` (the runtime user) and mode `0711` on that one directory, verified through the opened fd. No recursion: there is nothing inside an empty directory to touch. |
  | **Non-empty** and owned by `10001:10001` | Validate ownership. Startup then applies the D49 layout above. |
  | **Non-empty** but owned by anything else | **Fail**, before changing anything, with the actual owner and host-side recovery guidance. Existing data is never silently `chown`ed/`chmod`ed (recursively or otherwise). |
  | A symlink or not a directory | **Fail** with guidance; nothing is modified. |
  | Ownership cannot be read or changed (unsupported mapping, read-only mount, …) | **Fail** with the mapping recovery guidance below. The platform does not start. |

  Before creating runtime threads the gateway switches to 10001:10001,
  retaining only CHOWN, DAC_OVERRIDE, KILL, SETGID and SETUID in effective,
  permitted and bounding sets. FOWNER and SETPCAP are bootstrap-only.
  The healthcheck drops all capabilities. Direct non-root gateway startup
  refuses because it cannot assign identities. If initialization fails, the
  container exits with the reason in `docker compose logs platform`;
  fix it on the host *outside* the container — on a plain Docker host,
  for example `sudo install -d -m 0700 -o 10001 -g 10001 ./data` for a
  new directory, or `sudo chown 10001:10001 ./data` (the directory
  only; you are fixing the top-level owner of your own restored
  backup) — then re-run `docker compose up -d`. Never make the
  directory world-writable to work around an ownership error.
- **User namespaces change which host UID that is — untested here.**
  With daemon user-namespace remapping or rootless Docker, container
  UID `10001` is mapped to a host UID from the subordinate range, so
  `10001:10001` on the host is *wrong* — the directory must be owned
  by the mapped host UID/GID. Automatic initialization is **not
  claimed** for rootless/user-namespace hosts: if the mapping does not
  cover `10001` and the app range, ownership changes can fail and startup fails closed
  as above. For such hosts, pre-create the host directory owned by
  the mapped pair (mode `0700`; from inside the container that appears
  as `10001:10001`, so the bootstrap then needs no chown), set
  `PLATFORM_DATA_UID`/`PLATFORM_DATA_GID` to the mapped pair for the
  quickstart's creation and ownership check, and rely on the
  quickstart's writability probe (it runs the runtime user against the
  actual mount) as the authoritative test. Rootless/user-owner
  behaviour of the automatic path is **not proven** by the AMD64 UAT.

### What workers can still see without Landlock (trust model)

Per-app identities, the seccomp filter and the socket broker keep apps from
reading, writing, signalling or connecting to each other, and the platform's own
files and API stay out of reach. They do not hide *that* another app exists.
Without Landlock a worker can read another worker's `/proc` command line, status
and `/proc/net/tcp` (data path, port, UID, flags; never a secret) and can `stat`
a path it names exactly, such as `platform.db` or a sibling's app directory
(existence, size, modification time). Landlock (ABI 6) closes the `/proc` views
and the shared directories but has no right to hide a `stat`, so the exact-name
lookups stay visible in every mode. Hiding `/proc` needs `hidepid` or a PID
namespace per worker, which need `CAP_SYS_ADMIN`; the platform will not ask for
it. If apps on one instance must not learn of each other, use `isolation:
strict` on a Landlock-capable kernel and separate instances per trust group
(D68, [threat model](../internals/threat-model.md#residual-exposure)).

<a id="devshm-isolation"></a>

### `/dev/shm` without Landlock

Docker mounts the container's `/dev/shm` as a root-owned tmpfs at mode `1777`.
Without Landlock it therefore stays one shared, writable directory for every
app identity: predictable names in it are a cross-app signalling channel, and
a root-owned file another app left there is world-readable. The platform does
not change it. Nothing you mount at `/dev/shm` blocks startup — the check
would have had to decide which mounts are the runtime's own, and every
ordinary one fails it (D52):

- Docker's `/dev/shm` is a **separate tmpfs mount** from `/dev` with a
  different device number, so "same filesystem as the container's `/dev`"
  rejects the normal case.
- Every check that does accept it — "it is tmpfs", "it is a mount", "the
  runtime made it" — also accepts a `volumes: /dev/shm:/dev/shm` bind, which
  may be a host directory shared with another container. A bind shares its
  source's device number, and a host tmpfs is a tmpfs.
- Accepting `1777` as an existing protection is not available either: that
  mode is the exposure.

So the platform documents the limit instead of shipping a rewrite that either
weakens a shared mount or refuses to start on every ordinary host. What that
means for you:

| Setup | What protects `/dev/shm` |
| --- | --- |
| `auto` on a host whose Landlock probe succeeds, or `strict` | Landlock, which denies workers `/dev/shm` entirely. |
| `auto`/`standard` on a host without Landlock, using the shipped Compose file | The Compose `tmpfs:` entry for `/dev/shm` (root-owned, mode `0700`, `noexec,nosuid,nodev`, 64 MiB): workers cannot list, read or create anything there (D68). It adds no capability and nothing in the platform uses `/dev/shm`. |
| The same, with your own Compose file that lacks that entry | Nothing beyond per-app UID/GID. Add the entry below, or keep secrets and inter-app signals out of `/dev/shm`. |
| A `/dev/shm` bind or `tmpfs:` mount of your own | Whatever you configured. The platform neither inspects nor changes it, and makes no promise about it. |

The shipped file carries exactly this, and it is safe to copy into your own:

```yaml
    read_only: true            # keeps /tmp and /var/tmp unwritable for workers
    tmpfs:
      - /dev/shm:rw,noexec,nosuid,nodev,size=64m,mode=0700
```

Keep `read_only: true`: the image's `/tmp` is mode `1777`, and the worker's own
`HOME` and `TMPDIR` are private (`tmp/worker`, `0700`), so nothing needs a shared
temporary directory. Do not add a `tmpfs:` entry for `/tmp`.

This is not a general IPC guarantee either way: POSIX and SysV IPC, `/proc`
metadata, world-readable image files and any host directory you share with
another container are outside even the Landlock layer. See
[residual exposure](../internals/threat-model.md#residual-exposure). Do not add
`CAP_SYS_ADMIN`, a mount namespace, `privileged: true` or a `--shm-size` mount
to work around it: none of them changes this, and all of them widen the
container for one mitigation (D49).

## Resource and PID limits

For example, eight active workers at 256 MiB each plus 512 MiB for the
gateway need about 2.5 GiB and a budget of 384 threads. The default 3 GiB
and 2,048 threads leave some headroom. Measure peak usage during uploads
and backups before increasing the worker count. Set **Max apps running**
in Host settings if you need a cap. The default is uncapped.

The Compose file sets conservative outer bounds for the single
container (gateway plus every worker it supervises). They are starting
points to size with your host settings, not a promise that any value
fits every workload:

| Setting | Compose field | Default | Sizing guidance |
| --- | --- | --- | --- |
| Memory | `mem_limit`, `memswap_limit` (equal: no swap beyond the bound) | `3g` (`PLATFORM_MEM_LIMIT`) | There is no default worker cap (D54): unless the operator configures `max_active_workers`, the platform imposes no worker-count limit and this container bound is what constrains workers. When a cap is configured, budget roughly 512 MiB of gateway overhead plus 256 MiB per active worker slot: `512 MiB + 256 MiB × max_active_workers`; size `PLATFORM_MEM_LIMIT` for the workers you actually expect (or set a cap the bound can hold) — an outer bound below the workers' combined demand lets the kernel OOM-kill the whole container, gateway included. Per-app `PLATFORM_MEMORY_LIMIT` (reactive, via the host/app settings in the API) is the finer-grained control inside this bound. |
| CPU | `cpus` | `2` (`PLATFORM_CPUS`) | A starting throttle covering gateway plus workers; raise it on larger hosts or with higher worker caps. |
| Processes/threads | `pids_limit` | `2048` (`PLATFORM_PIDS_LIMIT`) | Each Go worker carries multiple OS threads, which count against the PID limit. Budget at least roughly `128 + 32 ×` the workers you expect (`max_active_workers` when a cap is configured); raise it on busy hosts, since with no cap configured the PID limit is one of the real bounds on worker count. The kernel holds each app to 256 threads (D131). It counts them by the app's uid across the whole machine, so two installations on one Docker host share the count for apps with the same uid. |

Four concurrent release uploads can hold up to 256 MiB of archive bodies
plus parsing and extraction overhead. A fifth receives HTTP 503. Include
this traffic when sizing the gateway. Shutdown signals workers in parallel.

Setting or unsetting the worker cap happens through the management API
host settings (`PATCH /api/v1/host/settings` with `max_active_workers`
or `null`); Compose cannot see that value, which is why the formula above
ties the two together manually. With a cap set and saturated, a scheduled
wake can miss its run (no replay); with no cap, only container/host
resources (this table) limit how many workers run. Check the live effect with
`docker compose ps` and the container's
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
- **Host log and syslog (D120).** The dashboard's top-bar **Logs** page shows host-level
  events (start and stop, sign-ins, key, app and settings changes, and every app's start, stop,
  crash and eviction with its reason), bounded by the same host log settings. Each entry is also
  a JSON line on the container's stdout, so `docker compose logs platform` shows it and a Docker
  logging driver forwards it. For syslog, replace the `json-file` driver in the Compose file
  with `driver: syslog` and `options: {syslog-address: "udp://127.0.0.1:514"}`; the platform
  itself sends no syslog protocol.
- **Two log sources.** The dashboard's Logs tab shows the platform log
  (worker output and lifecycle entries, bounded by the host settings) and, on
  its second sub-tab, PocketBase's own log read from the app's
  `pb_data/auxiliary.db` (`_logs`). The second is host-only, read-only and bounded in size, time and
  concurrency, and it runs under the app's own identity rather than the
  supervisor's (D82), so it leaves no file the app cannot open; it redacts only
  the app's current secret values (see D74 for what
  that cannot catch, such as a secret rotated since the line was written):
  PocketBase owns that table and prunes it with its own `logs.maxDays` (5 days
  by default in the bundled version), so its bound is not the platform's and
  clearing the platform log does not clear it. Those bytes live in `pb_data`
  and count as app data against the storage allowance (D74).

## Managed mail (D108)

Optional and off by default. In **Host → Email** save one authenticated TLS upstream (implicit TLS
on 465, otherwise STARTTLS) and one From address the upstream permits, then **Send test email**.
An app's **Settings → Email** can then switch to host mail, which replaces its own SMTP settings;
switching off disables them. Apps never hold the upstream credential: they send to a relay on
`127.0.0.1:2525` inside the container with their own revocable credential, and the gateway
forwards each message synchronously from that From address. Nothing is queued: while the upstream
is down, apps' sends fail visibly. No port is published and no Compose change is needed. For an
upstream with a private CA, mount the bundle and set `SSL_CERT_FILE` to it for the gateway container.

## Alerts (D134)

In **Host → Notifications**, set up a webhook, Telegram, email, or any of the three. Each receives
every alert: a crash or failed start, a failed deployment, a limit reached, low disk space, a failed
or skipped backup, and a missed or failed scheduled job. Press **Test** after saving. To silence one
app, switch off **Notifications** in its settings.

- **Email** needs only recipients. It is sent through the managed mail account above.
- **Slack, Mattermost and similar chat webhooks** show the `text` field, so their incoming-webhook URL
  works as it is.
- **ntfy**: use the topic URL (`https://ntfy.sh/<topic>`) and add these headers, which tell ntfy to
  build its message from the JSON:

  ```
  X-Template: yes
  X-Title: {{.title}}
  X-Message: {{.message}}
  ```
