# Back up and upgrade

## Back up an app

By default the host backs up the current release before replacing it and keeps three
deploy backups per app. A first deploy has no previous release to capture. Adjust the
policy or add a schedule under **Backups**. When replacing a release, a checkpoint
is mandatory if either release uses a custom runtime.

The app pauses during capture. Allow roughly 15 seconds per GiB on an ordinary disk.

Local backups are plain ZIPs in `data/backups`, on the same disk as your apps. For a copy elsewhere, download
them or configure [Restic](reference/backups.md#remote-restic-d106) for future backups. ZIPs are not encrypted and hold
your data and secrets, so keep them private.

## Restore an app

Open the app's **Backups** page and choose **Restore**. The current app is kept until the restored one
starts. To move an app to another host, download its backup and choose **Import app** there.

## Back up the whole host

For local Docker on Linux, run from the directory that holds `compose.yaml`.
Save the matching Compose file and environment securely, including any custom
env file. Verify your [separate encryption key](reference/credentials.md#backing-up-the-encryption-key-privately)
before stopping the host. Choose a private backup location outside the data mount. This example uses the home directory.
Keep the image ID, archive path, checksum and absolute mount source in your
recovery records. Never print the full container environment.

```sh
set -eu
umask 077
container=$(docker compose ps -q platform)
data=$(docker inspect --format '{{range .Mounts}}{{if eq .Destination "/data"}}{{.Source}}{{end}}{{end}}' "$container")
test -n "$data" && test "$data" != / || exit 1
docker inspect --format '{{.Image}}' "$container"
archive=$(mktemp "$HOME/platform-backup.XXXXXXXX.tar")
printf 'Data directory %s\nArchive %s\n' "$data" "$archive"
docker compose stop
sudo tar -C "$data" --exclude='./platform.key' -cpf - . > "$archive"
docker compose start
sha256sum "$archive"
```

If the copy fails after stopping, run `docker compose start` before troubleshooting.
The archive holds sensitive data, including hidden files, directly at its root.
It excludes `platform.key`. Keep the matching image available.
A restore returns the host to the time of capture.

## Restore the whole host

Keep the previous data until you have verified the restored apps. For a replacement
server, restore the Compose file and environment, prepare a fresh mount with the same
[UID mapping](reference/operations.md#data-directory-ownership-and-user-namespaces)
and unpack the archive contents there. Restore the matching encryption key and image
before starting. Follow the [recovery steps](reference/credentials.md#restoring-from-a-backup)
for the same-host commands and key checks.

## Upgrade Cargo Pants

1. [Back up the whole host](#back-up-the-whole-host) and keep the old image.
2. Check the [changelog](../CHANGELOG.md) and [upgrade requirements](reference/production.md#upgrade).
   Move any app pinned to a withdrawn runtime to a supported version on the old host first.
3. Replace `compose.yaml` with the new version's file. For a published image, set
   `PLATFORM_IMAGE` in `.env` to the desired tag and run

   ```sh
   docker compose pull
   docker compose up -d --wait
   ```

4. Sign in again and open each app. To roll back after a migration,
   [restore the whole host](#restore-the-whole-host) with its previous image.

## Upgrade an app's PocketBase

Apps never change version on their own. Open the app and choose **Upgrade PocketBase**. The upgrade takes a mandatory checkpoint. If startup fails, the gateway restores the
previous data and pin. If recovery cannot finish, the app stays in maintenance.
