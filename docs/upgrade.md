# Upgrade

## Upgrade Cargo Pants

1. Read the [changelog](../CHANGELOG.md) and check the [version you're coming from](#before-you-upgrade).
2. [Back up the whole server](backups.md#back-up-the-whole-server).
3. Keep the image you have now, in case you need to go back:

   ```sh
   cd /opt/cargopants
   docker tag "$(docker inspect --format '{{.Image}}' "$(docker compose ps -q)")" cargopants:previous
   ```

4. Replace `compose.yaml` with the new version's file. If `.env` names a version in `PLATFORM_IMAGE`,
   change it.
5. Start the new version:

   ```sh
   docker compose pull
   docker compose up -d --wait
   ```

6. Sign in and open each app.

Built from a checkout? Update it, then run `docker compose build` in place of `docker compose pull`.

### Go back

[Restore the whole server](backups.md#restore-the-whole-server) from step 2, with
`PLATFORM_IMAGE=cargopants:previous` in `.env`. You need both: an older version refuses data a newer one
has updated. Anything saved since the backup is lost.

## Before you upgrade

Apps keep their PocketBase version. If a new version of Cargo Pants no longer supports one, it names the
apps, changes nothing and doesn't start. Move those apps to a
[supported version](#upgrade-an-apps-pocketbase) first.

**From an early development build**, also check:

- **Email alerts stop** until you set up **Host Settings → Email** and enter the recipients again under
  **Notifications**.
- **Webhooks** now receive standard JSON and every alert. Press **Test**. For ntfy, add
  [three headers](monitoring.md#get-alerts).
- **`TRUSTED_PROXIES`** is now on by default for a proxy on the same machine. If you publish the port
  beyond `127.0.0.1`, [change it](proxy.md#a-proxy-on-another-machine) before you start.
- **`PLATFORM_PIDS_LIMIT`** of 512 or less is too low now. Remove it from `.env`.
- **App keys** that could read records or manage users lose that permission. Tick **Data access** again
  only for tools you trust.
- **The local address** is now `cargopants.localhost`, not `manage.localhost`, if you never set one. Apps keep
  their old addresses and gain a new one, such as `app1.localhost`.
- **`BOOTSTRAP_KEY`** is now `MANAGEMENT_KEY`. Rename it and keep the value.
- **Disabled apps** that an earlier failed deploy switched off stay off until you enable them.

The first start updates the database. The current database schema is 29.

## Upgrade an app's PocketBase

Apps never change version on their own. Open the app and choose **Upgrade PocketBase**.

Cargo Pants backs the app up, then starts it on the new version. If it doesn't start, everything is put
back. The app keeps its current code unless you pick another release. To go back later, restore that
backup.

| PocketBase | You can upgrade to | Open PocketBase Admin |
| --- | --- | --- |
| 0.41.1 | Any newer version here | Sign in yourself |
| 0.42.3 | 0.43.1 or 0.43.3 | Sign in yourself |
| 0.43.1 | 0.43.3 | One click for most apps |
| 0.43.3 | Newest. New apps start here | One click for most apps |

The older versions have [known advisories](internals/pocketbase-versions/README.md) in the Go code they
are built with, so use the newest where you can.
