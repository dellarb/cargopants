# Production guide

One container, one data directory, one env file. This page is what you do;
[operations.md](operations.md) explains why and covers unusual hosts.

## Prerequisites

- A Linux server, AMD64 or ARM64, with Docker and Compose 2.24 or later. The image is
  built for both; the suites run on native AMD64 and ARM64 is untested there.
- A hostname for managing the platform, such as `manage.example.com`, and a
  name for each app, such as `notes.example.com`, all pointing at the server.
  [One wildcard](reverse-proxy.md#one-wildcard-for-every-app) (`*.example.com`) covers every app
  at once.
- Ports 80 and 443 for an HTTPS reverse proxy. The platform's own port stays
  on `127.0.0.1` and speaks plain HTTP.

## PocketBase downloads

The image ships no PocketBase binaries. Each supported version is downloaded from the
project's [mirror](https://github.com/dellarb/cargopants-runtimes/releases) when an app
first needs it (provisioning, deploy, upgrade, restore or import; at startup for deployed
apps that lack it), checked against the SHA-256 pinned in the image, and cached under
`data/runtimes`. Every app on a version shares that copy. If that download fails, the same
file is fetched from the official `ganigeorgiev.com` and held to the same checksum.

- Allow outbound HTTPS to `github.com` and `*.githubusercontent.com` for the mirror, and to
  `ganigeorgiev.com` for the fallback, or set `HTTPS_PROXY` to a proxy that can reach them.
- The data mount must permit execution (no `noexec`).
- If the download fails, the operation answers `runtime_unavailable` and running apps
  are left alone. Try again once the network is back.
- Keep `data/runtimes` with the rest of `data`. Nothing is removed from it. A data
  directory moved to a server without it, or without network, cannot start apps.

## Install

From a checkout, this builds the image, writes a private `.env` with a new
management key, starts the container and waits until it answers:

```sh
MANAGEMENT_HOST=manage.example.com scripts/quickstart-production.sh
```

From a published image, `compose.yaml` and `.env` are all you need:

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

`latest` is the newest release for Linux AMD64 and ARM64. For an install you
upgrade by hand, pin the version tag or digest of that release instead.

`compose.yaml` is the hardened install (D128): its loopback-only port, resource
limits and `COOKIE_SECURE=true` put a Secure-only dashboard cookie behind the
HTTPS proxy of step 1. A laptop trial without a proxy uses the
[README quick start](../README.md#quick-start) instead, where plain HTTP is the
default.

Then:

1. Put HTTPS in front with the tested [Caddyfile](../examples/Caddyfile), or
   follow the [proxy guide](reverse-proxy.md) for another proxy. It
   must refuse requests that [name another host](reverse-proxy.md#the-edge-must-refuse-absolute-form-requests-and-connect).
2. Open `https://manage.example.com` and sign in with the `MANAGEMENT_KEY`
   value from `.env`.
3. Save `.env` and `data/platform.key` in your password manager, apart from
   any data backup. Without `platform.key`, a backup cannot be started.
4. Create an app and [deploy the sample](../examples/README.md#deploy-from-the-dashboard).

If it does not start, `docker compose logs platform` says why.

## Settings

Put these in `.env` next to `compose.yaml`, then run `docker compose up -d`.

| Variable | Default | Meaning |
| --- | --- | --- |
| `MANAGEMENT_HOST` | required | Hostname of the dashboard and API. |
| `MANAGEMENT_KEY` | none | Your sign-in key. Changing it [replaces the old one](credentials.md#replacing-the-management-key). |
| `PLATFORM_IMAGE` | `cargopants:runtime` | Image to run. The default is built from the checkout. |
| `PLATFORM_DATA_PATH` | `./data` | Everything the platform stores. |
| `PLATFORM_HTTP_PORT` | `8080` | Port on `127.0.0.1` for the reverse proxy. |
| `PLATFORM_MEM_LIMIT` | `3g` | Memory for the platform and all apps: 512 MiB plus about 256 MiB per app awake. |
| `PLATFORM_CPUS` | `2` | CPUs for the platform and all apps. |
| `PLATFORM_PIDS_LIMIT` | `2048` | Threads for the platform and all apps: allow 128 plus 32 per app awake. One app can use at most 256. |
| `COOKIE_SECURE` | `compose.yaml` sets `true` | `true` behind an HTTPS proxy: dashboard cookies are Secure and `__Host-` named. `false` (gateway default) is for plain-HTTP trials. |
| `TRUSTED_PROXIES` | `compose.yaml` sets `gateway` | Whose word to take for a visitor's address. `gateway` is an HTTPS proxy on this machine. **Safe only while the port is published on `127.0.0.1`.** Set it empty to switch it off, or to your proxy's address if it is elsewhere. [More](reverse-proxy.md#what-each-app-sees-as-its-client-d43). |

The remaining variables are in the [naming table](naming.md). By default any
number of apps may be awake. **Host → Max apps running** sets a cap, and shows
how many fit this host's memory.

## Limits

| What | Limit | At the limit |
| --- | --- | --- |
| Requests at once | 128 per app, 1,024 per host | A request waits up to 5 s, then `503` with `Retry-After` |
| Open realtime connections | 128 per app, 512 per host | `503` with `Retry-After` |
| Request body, such as an upload | 128 MiB; **Host → Max app request size**, up to 1 GiB | `413` |
| Time for an app to start answering | 30 s; the app's **Execution timeout**, up to 600 s | `504` |
| Pause in the middle of a download | The same setting. The whole download may take as long as it needs | The connection is cut |
| A client that stops reading a download | 120 s | The connection is cut |
| Release upload | 64 MiB ZIP, 512 MiB unpacked, 128 MiB per file | `422` or `413` |
| Threads of one app | 256 | The app stops and restarts after a cooldown; other apps are unaffected |
| One file an app writes | 64 GiB | The write fails and PocketBase may stop |
| Backup of one app | Free disk space, 10 minutes to write it, 200,000 files and folders | The backup is refused; the app keeps running |
| Archive you upload to import | 3 GiB in total, 1 GiB per file, 20,000 files and folders | `413` or `422` |

**Each deploy first backs the app up**, so keep at least as much disk space free
as your largest app uses. A deploy whose backup cannot fit is refused and the app
keeps running. The app is down while the copy is written, about 15 seconds per
GiB on an ordinary disk. For a very large app, turn its deploy backup off under
**Backups** and back up the [whole host](#back-up-the-host) instead.

## Back up the host

App backups (dashboard **Backups**, or [backups.md](backups.md)) restore one
app. To be able to restore everything, copy the stopped data directory. Run
this next to `compose.yaml`; apps are down until the last line finishes:

```sh
set -eu
umask 077
backup="$HOME/platform-$(date -u +%Y%m%dT%H%M%SZ)"
mkdir "$backup"
cp compose.yaml .env "$backup/"
docker inspect --format '{{.Image}}' "$(docker compose ps -q platform)" > "$backup/image"
docker compose stop
sudo tar --numeric-owner -C data -cpf - . > "$backup/data.tar"
docker compose start
echo "$backup"
```

The copy holds every app's data and the encryption key: keep it private. Use
your own path if `PLATFORM_DATA_PATH` is not `./data`.

## Upgrade

1. [Back up the host](#back-up-the-host). There is no way back without it.
2. Read the [changelog](../CHANGELOG.md), and replace `compose.yaml` with the
   new version's file. The two belong together.
3. Start the new version. From a published image, set `PLATFORM_IMAGE` in
   `.env` first:

   ```sh
   docker compose pull
   docker compose up -d --wait
   ```

   From a checkout: `git pull`, `docker compose build`, `docker compose up -d --wait`.
4. Check the dashboard and open each app.

**Coming from a version before D131–D134**, also check these:

- **Email alerts stop** until you set up **Host Settings → Email** and enter the recipients again
  under **Notifications**. The dashboard shows a warning until then.
- **Webhook and Telegram** keep their details and now receive every alert. A webhook that used a
  template or the ntfy preset now receives standard JSON: press **Test**, and for ntfy add
  [three headers](operations.md#alerts-d134).
- **`TRUSTED_PROXIES`**: the new `compose.yaml` trusts a proxy on this machine. If you publish the port
  beyond `127.0.0.1`, put `TRUSTED_PROXIES=` in `.env` before you start it.
- **`PLATFORM_PIDS_LIMIT`**: remove it from `.env` if it is 512 or less.
- **Disabled apps**: an app that an earlier failed deploy disabled stays disabled until you enable it.

Before upgrading to schema 27, inventory keys using record, user or administrator permissions.
The upgrade clears those grants on every app. Explicit upload, deploy and app-management
duties remain. Regrant Data access only to trusted tools that may read and delete records
across all ordinary collections, including future ones. Replace retired API flags with
`data_access`. Use a host for accounts, settings and backups.

Sign in to the dashboard again after each gateway restart.

The first start updates the database; the current database schema is 29. An
older version refuses to start on it. Apps keep their PocketBase version. The
new image must still support that version, or it stops before changing
anything and names the apps. An image that no longer bundles PocketBase downloads
each deployed app's version on its first start, so that start needs network access.

If you set `BOOTSTRAP_KEY` before, rename it to `MANAGEMENT_KEY` and keep its
value. A key registered with it keeps working either way.

## Roll back

This returns the host to the moment of the backup. Everything written since is
set aside in `data.failed`, not merged. `backup` is the directory from the
[backup](#back-up-the-host):

```sh
set -eu
backup="$HOME/platform-20260101T000000Z"
docker compose down
sudo mv data data.failed
sudo install -d -m 0711 -o 10001 -g 10001 data
sudo tar --numeric-owner -C data -xpf "$backup/data.tar"
cp "$backup/compose.yaml" "$backup/.env" .
docker compose up -d --wait
```

If you build your own image, point the tag back at the old one before the last
line: `docker tag "$(cat "$backup/image")" cargopants:runtime`.

## Move an app to a newer PocketBase

Open the app and choose **Upgrade PocketBase**. By default the app keeps its
current code; pick another release if the new version needs changes. The
platform backs the app up, starts it on the new version, and puts everything
back if it does not start. Going back later means restoring that backup.

| PocketBase | Deploy, sleep and wake | Import a backup | Upgrade | Open PocketBase Admin |
| --- | --- | --- | --- | --- |
| 0.42.3 | Tested | Tested | To 0.43.1 or 0.43.3 | Normal sign-in |
| 0.43.1 | Tested | Tested | To 0.43.3 | One click for most apps |
| 0.43.3 | Tested | Tested | Newest included | One click for most apps |

Test evidence for each version is in [PocketBase versions](pocketbase-versions/README.md).

## What differs from stock PocketBase

Apps run stock PocketBase binaries inside a sandbox. Code that stays within
PocketBase's own API works unchanged. These do not:

| Feature | On the platform |
| --- | --- |
| Starting programs: `$os.cmd`, `$os.exec` | Fails. An app cannot start another process. |
| `chmod` and other permission changes | Fails. Give the mode when you create the file, as in `$os.writeFile(path, data, 0o600)`. |
| Symbolic and hard links | Cannot be created. A release that contains one is refused. |
| Writing outside the app's data and temporary directory | Fails. Use `$os.getenv("TMPDIR")` for temporary files. |
| Memory and CPU | Two CPU threads per app, and a memory limit if you set one. An app over its limit is stopped, and starts again on the next request. |
| Open files | 1,024 per app |
| Private network addresses | Blocked until you allow them for the app. The public internet is open by default. |
| Scheduled jobs | Keep the app awake, unless you let such apps sleep. |

## Check a running host

```sh
docker compose ps       # running (healthy)
docker compose logs platform
curl -fsS -H 'Host: manage.example.com' http://127.0.0.1:8080/api/v1/info
```

## Custom PocketBase releases

1. Set `APPS_CUSTOM_RUNTIME=true` in the host environment and recreate the
   container with the same data mount. It must permit execution.
2. Review the app's keys. Upload Releases can supply arbitrary native code and
   Deploy can run it. Default keys can hold both. The executable can access the
   app's data, settings keys, secrets and managed login requests. Use trusted
   builds.
3. In the app's Settings, turn on **Allow custom runtimes** (host admin only).
   It is off for every app until you do. Host settings has a switch for the
   whole host, on until you turn it off.
4. Build externally for Linux amd64 or arm64 with the exact supported upstream
   PocketBase Go module version. Use a static, non-PIE executable with inline
   Go build information and no PocketBase module replacement. Keep the normal
   serve and migration flags, JavaScript support and compatible admin UI.
5. Include `pb_runtime/pocketbase` alongside the usual release files. Add
   `"runtime":{"kind":"custom","architecture":"amd64","sha256":"<64 lowercase hex digits>"}`
   to the manifest, using the target architecture and SHA-256 of the raw binary.
   Upload and activate normally. Omit the file and field for stock.

Go metadata and disposable migration, login and record checks test compatibility.
A malicious build can imitate them. The regular app sandbox applies, including
the [documented limits](threat-model.md) without Landlock. The executable
can expose its own data through public endpoints. Keep secrets out of it.

Turning off the app switch or the host switch stops the affected custom
workers and blocks further custom execution. Data and releases stay, and
nothing falls back to stock. Revoking a key leaves deployed releases intact.
Deployments involving a custom runtime require a full checkpoint of the previous deployed release even with optional deploy backups off.
Activate a compatible stock release explicitly to return to stock. Code rollback
keeps data changes. Restore a full backup for the original data and executable.
On a fresh host of the same architecture, import the backup with its data using
host authority, turn on its switch, then activate. Runtime upgrades from a
custom release require an explicit target release.
