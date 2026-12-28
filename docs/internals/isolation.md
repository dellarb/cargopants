# Isolation and the data directory

How apps are kept apart, and what the container does to `/data` at start. For contributors, security
reviewers and unusual hosts. An ordinary install needs none of this: see [settings](../settings.md) and
[limits](../limits.md).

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
[threat model](threat-model.md#deep-inspection-without-landlock) for details.
Isolation is tested on native AMD64 only. A successful host probe alone does not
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
(D68, [threat model](threat-model.md#residual-exposure)).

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
[residual exposure](threat-model.md#residual-exposure). Do not add
`CAP_SYS_ADMIN`, a mount namespace, `privileged: true` or a `--shm-size` mount
to work around it: none of them changes this, and all of them widen the
container for one mitigation (D49).

## Container bounds and health

- The PID bound in `compose.yaml` covers the gateway and every worker, and workers count against
  `pids_limit`: allow about `128 + 32 ×` the apps awake. There is no default worker cap (D54), so without
  **Max apps running** the PID bound and the host's own resources are what limit workers. The supplied file
  sets no CPU or memory cap; [optional container limits](../limits.md#optional-container-resource-limits)
  cover those. The kernel holds each app to 256 threads by its uid across the whole machine, so two
  installations on one Docker host share that count for apps with the same uid (D131).
- Four release uploads at once can hold up to 256 MiB of archive bodies, plus parsing. A fifth gets `503`.
- The healthcheck runs the gateway binary, which requests its own discovery document on the management
  hostname and succeeds only on `200`. It probes the management listener when there is one.
- `stop_grace_period: 30s` gives the gateway time to stop its workers.
