# Limits

## Size your server

Allow **512 MiB for Cargo Pants, plus 256 MiB for each app awake at the same time**. Sleeping apps use no
memory.

The supplied `compose.yaml` has no CPU or memory cap on the container, so it runs as-is on a 1-vCPU host
and gives the platform whatever the machine has. Set **Host Settings → Max apps running** to bound the
apps awake at once; the page suggests a number from the memory available. When it is reached, the app idle
longest is put to sleep. If none is idle, new visitors to a sleeping app get a "try again" error.

Allow more for big uploads and backups. On disk, keep enough free space for a full copy of your largest
app.

### Optional: container resource limits

Advanced operators who want Docker to cap the whole container can add the Compose limits below, or put
the variables in `.env`. Without them the container may use everything on the host. If the container goes
over its memory cap, it can restart.

```yaml
    mem_limit: ${PLATFORM_MEM_LIMIT:-3g}
    memswap_limit: ${PLATFORM_MEM_LIMIT:-3g}
    cpus: ${PLATFORM_CPUS:-2}
```

| Apps awake | `PLATFORM_MEM_LIMIT` |
| --- | --- |
| About 10 | `3g` |
| About 14 | `4g` |
| About 30 | `8g` |

## What Cargo Pants allows

| What | Limit | When you reach it |
| --- | --- | --- |
| Requests at once | 128 per app, 1,024 in total | They wait up to 5 seconds, then get `503` |
| Open realtime and WebSocket connections | 128 per app, 512 in total | New ones get `503` |
| Size of one request | 128 MiB. [Change it](settings.md#host-settings), up to 1 GiB | `413` |
| Time for an app to start answering | 30 seconds. [Change it](settings.md#app-settings), up to 600 | `504` |
| A pause in the middle of a download | Same setting. The whole download can take as long as it needs | The connection closes |
| A visitor who stops reading a download | 120 seconds | The connection closes |
| Release upload | 64 MiB, 512 MiB unpacked, 128 MiB per file | The upload is refused |
| Threads in one app | 256 | The app restarts. Others carry on |
| One file written by an app | 64 GiB | The write fails |
| Backup of one app | Free disk, 10 minutes, 200,000 files | The backup is refused. The app carries on |
| Archive you import | 3 GiB in total, 1 GiB per file, 20,000 files | The import is refused |
| Addresses for one app | 16 | Remove one before adding another |

Apps are cut off when they go over a memory or storage limit, not slowed down. An app can go over briefly
before it is stopped.

## What differs from stock PocketBase

Apps run ordinary PocketBase in a sandbox. Code that uses PocketBase's own functions works unchanged. These
don't:

| Feature | On Cargo Pants |
| --- | --- |
| Starting programs with `$os.cmd` or `$os.exec` | Fails |
| `chmod` and other permission changes | Fails. Set the mode when you create the file: `$os.writeFile(path, data, 0o600)` |
| Symbolic and hard links | Can't be created, and a release that contains one is refused |
| Writing outside the app's data folder | Fails. Use `$os.getenv("TMPDIR")` for temporary files |
| Processor | Two threads per app |
| Open files | 1,024 per app |
| Private network addresses | Blocked until you [allow them](settings.md#app-settings). The internet is open by default |
| Scheduled jobs | Keep the app awake, unless you [let such apps sleep](settings.md#host-settings) |

## Downloads from the internet

PocketBase isn't in the image. Each version is downloaded once, when an app first needs it, checked, and
kept in `data/runtimes`. Allow outbound HTTPS to `github.com` and `*.githubusercontent.com`, with
`ganigeorgiev.com` as the fallback, or set [`HTTPS_PROXY`](settings.md#network).

The data folder must be on a disk that allows programs to run (not mounted `noexec`).
