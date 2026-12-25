# Back up and upgrade

## Back up an app

Each deploy backs the app up first and keeps the last three. Add a schedule on the **Backups** page for
the rest. An app is paused while its backup is written, about 15 seconds per GiB.

Backups are plain ZIPs in `data/backups`, on the same disk as your apps. For a copy elsewhere, download
them or send them to [Restic](reference/backups.md#remote-restic-d106). ZIPs are not encrypted and hold
your data and secrets, so keep them private.

## Restore an app

Open the app's **Backups** page and choose **Restore**. The current app is kept until the restored one
starts. To move an app to another host, download its backup and choose **Import app** there.

## Back up the whole host

Everything is in one folder, so stop, copy, start:

```sh
cd /opt/cargopants
docker compose stop
sudo tar --numeric-owner -czpf ~/cargopants-backup.tgz -C /opt cargopants
docker compose start
```

To restore, or to move to another host, unpack it there and start it:

```sh
sudo tar --numeric-owner -xzpf cargopants-backup.tgz -C /opt
cd /opt/cargopants && docker compose up -d --wait
```

## Upgrade Cargo Pants

1. Back up the whole host. There is no way back without it.
2. Read the [changelog](../CHANGELOG.md) and the [upgrade notes](reference/production.md#upgrade).
3. Download the new version's `compose.yaml`, then:

   ```sh
   docker compose pull
   docker compose up -d --wait
   ```

To go back, stop it, move the folder aside and restore the backup.

## Upgrade an app's PocketBase

Apps never change version on their own. Open the app and choose **Upgrade PocketBase**. If it doesn't
start on the new version, everything is put back.
