# Settings

Settings live in three places:

| Where | What it controls | How to change it |
| --- | --- | --- |
| [`.env`](#server-settings) | The container: address, management key, memory | Edit the file, then run `docker compose up -d` |
| [**Host Settings**](#host-settings) in the dashboard | All apps: base domain, limits, email, alerts | Save. Applies straight away |
| [An app's **App Settings**](#app-settings) | One app: sleep, network access, memory | Save on that app |

Most installs only need `BASE_DOMAIN`. [Choose your addresses](addresses.md) explains it.

## Server settings

These go in `.env`, beside `compose.yaml`.

### Address and sign-in

| Setting | Default | What it does |
| --- | --- | --- |
| `DISABLE_CLOUDFLARE_PREVIEW` | `false` | Set to `true` to disable [public previews](addresses.md#public-previews). Sharing always requires a host admin to start it. |
| `BASE_DOMAIN` | `localhost`, plus [temporary LAN addresses](addresses.md#try-it-on-your-lan) | Your domain, such as `mydomain.com`. Apps are at `app1.mydomain.com` and the dashboard at `cargopants.mydomain.com` |
| `MANAGEMENT_HOST` | `cargopants.` and your base domain | A different address for the dashboard |
| `MANAGEMENT_KEY` | Made for you, shown once in the log | Your own management key, 32 to 256 characters without spaces. Changing it [replaces the old one](keys.md#change-the-management-key) |
| `ENCRYPTION_KEY` | Made for you, in `data/platform.key` | Protects stored secrets. [Leave it alone](keys.md#the-encryption-key) unless you keep keys elsewhere |

### Container

| Setting | Default | What it does |
| --- | --- | --- |
| `PLATFORM_IMAGE` | Built from source | The image to run. Use a version tag to choose when you upgrade |
| `PLATFORM_DATA_PATH` | `./data` | The folder that holds everything |
| `PLATFORM_HTTP_PORT` | `8080` | The port your proxy sends to, on this machine only |
| `PLATFORM_PIDS_LIMIT` | `2048` | Threads for everything. Raise it if you keep more than about 60 apps awake |

`PLATFORM_MEM_LIMIT` (`3g`) and `PLATFORM_CPUS` (`2`) only take effect if you add the optional
[container resource limits](limits.md#optional-container-resource-limits) to your Compose file. The supplied
`compose.yaml` sets neither, so the container may use the whole host.

### Network

| Setting | Default | What it does |
| --- | --- | --- |
| `TRUSTED_PROXIES` | `gateway`, a proxy on this machine | Which proxy to believe about a visitor's address. **Change it if you open the port beyond `127.0.0.1`.** [Explained here](proxy.md#visitor-addresses) |
| `MANAGEMENT_LISTEN` | Off | Puts the dashboard on its own port, such as `0.0.0.0:8081`, so you can [keep it private](proxy.md#keep-the-dashboard-private) |
| `HTTPS_PROXY` | None | An outbound proxy for downloading PocketBase |

### Less common

| Setting | Default | What it does |
| --- | --- | --- |
| `TZ` | UTC | The server's time zone. **Host Settings → Timezone** overrides it |
| `ISOLATION` | `auto` | How apps are kept apart. `strict` refuses to start unless the kernel supports the extra Landlock layer. `standard` never uses it. [Details](internals/isolation.md#isolation) |
| `APPS_CUSTOM_RUNTIME` | `false` | `true` allows [custom Go apps](../examples/custom-runtime/README.md). Only for code you trust |
| `SSL_CERT_FILE` | System certificates | Certificates to trust for a mail server with a private one. Mount the file first |

Two settings aren't changed in `.env` with the supplied `compose.yaml`:

- `COOKIE_SECURE` is fixed to `true` there, because you sign in over HTTPS. Without that file it is
  `false`, for trying things out over plain HTTP.
- `LISTEN` (`0.0.0.0:8080`) and `DATA_DIR` (`/data`) are addresses inside the container. Change
  `PLATFORM_HTTP_PORT` or `PLATFORM_DATA_PATH` instead.

To keep `.env` under another name, set `PLATFORM_ENV_FILE` in your shell to its path.

## Host Settings

| Setting | Default | What it does |
| --- | --- | --- |
| **Base domain** | From `BASE_DOMAIN` | What follows an app's name in its address. Set it here only if [`BASE_DOMAIN` isn't set](addresses.md#if-you-dont-set-base_domain) |
| **Timezone** | Server default | The zone for backup schedules and times in the dashboard. Doesn't affect jobs inside apps |
| **Max apps running** | No limit | The most apps awake at once. The page suggests a number for your memory |
| **Min host storage free** | 256 MiB | Uploads and deploys stop when the disk has less than this free |
| **Max app request size** | 128 MiB | The largest single request, such as a file upload. Up to 1 GiB |
| **Log max size per app** | 20 MiB | Older entries go when an app's log is bigger than this |
| **Log retention** | 14 days | Older entries go after this long |
| **Sleep apps with scheduled jobs** | Off | Off keeps an app awake if it has scheduled jobs. On lets it sleep and wakes it 30 seconds before each job |
| **Allow custom runtimes** | On, once `APPS_CUSTOM_RUNTIME` is `true` | Off stops every custom Go app |
| **Unknown app redirect** | Show a 404 | Where to send visitors who use an unused name under the base domain |
| **Unknown host redirect** | Show a 404 | Where to send visitors who arrive under any other name |

**New app defaults**, on the same page, are the starting values for new apps. Existing apps don't change.
For **Email** and **Notifications**, see [Alerts, logs and email](monitoring.md).

## App settings

Open an app and choose **App Settings**. Scripts use the name in the last column.

| Setting | Starts as | What it does | Name |
| --- | --- | --- | --- |
| **Mode** | On demand | **On demand** sleeps when idle and wakes on a visit. **Always on** never sleeps. **Disabled** takes the app offline | `PLATFORM_MODE` |
| **Idle timeout** | 300 seconds | How long without visitors before an on-demand app sleeps | `PLATFORM_IDLE_TIMEOUT` |
| **Execution timeout** | 30 seconds | How long the app may take to start answering, up to 600 | `PLATFORM_EXEC_TIMEOUT` |
| **Outbound network** | On | Lets the app reach the internet | `PLATFORM_EGRESS` |
| **Allow LAN egress** | Off | Also lets it reach your private network. Only for apps you trust | `PLATFORM_LAN_EGRESS` |
| **Native admin (/_/)** | Off | Opens PocketBase's own admin on the app's public address. You can also allow only certain IP addresses. **Open PocketBase Admin** in the dashboard works either way | `PLATFORM_ADMIN_UI` |
| **Storage allowance** | No limit | The most disk the app may use | `PLATFORM_STORAGE_ALLOWANCE` |
| **Memory limit** | No limit | The most memory the app may use. An app over it is stopped, then starts again | `PLATFORM_MEMORY_LIMIT` |
| **Notifications** | On | Off silences alerts about this app | `PLATFORM_NOTIFY` |

**Managed access** gives Cargo Pants its own PocketBase superuser in the app. One-click admin, the
**Users** tab, data access for keys and host email need it, so leave it on unless you want none of them.

Your app's own variables and secrets are on its **Variables** page. See
[variables and secrets](deploy.md#variables-and-secrets).
