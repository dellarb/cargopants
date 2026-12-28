# Backups

| Backup | What it protects | How |
| --- | --- | --- |
| [One app](#back-up-an-app) | An app's code, data and variables | In the dashboard, by hand or on a schedule |
| [The whole server](#back-up-the-whole-server) | Every app, plus keys and settings | Copy the folder while it is stopped |

App backups are on the same disk as your apps until you [send them elsewhere](#send-backups-elsewhere) or
download them.

**Backups contain passwords and secrets.** App backups you download are not encrypted.

## Back up an app

- **Now:** open the app's **Backups** page and choose **Create backup**.
- **On a schedule:** open **Backups** in the top menu and choose **Add schedule**. Pick the apps, the times
  and how many to keep. There is no schedule until you add one.
- **Before each deploy:** on by default, keeping three per app. Change it under
  **Backups → Backup settings**. The first deploy has nothing to back up.

What to expect:

- The app pauses while it is copied, for about 15 seconds per GiB. Visitors get an error during that time.
- Each backup is a full copy, about as big as the app.
- If there isn't enough free disk, the backup is refused and the app keeps running. A deploy that needed
  that backup is refused too.
- Backups you make by hand stay until you delete them.
- Deleting an app deletes its backups on this server.

PocketBase upgrades, and deploys that involve a [custom Go app](../examples/custom-runtime/README.md),
always make a backup first.

## Restore an app

Open the app's **Backups** page and choose **Restore…**. You can choose whether to bring back data and
variables. If the restored app doesn't start, the current one is put back.

Anything saved since the backup is lost, so make a new backup first if you might want it.

## Copy an app to another server

1. Download a backup from the app's **Backups** page.
2. On the other server, choose **Import app** and pick the ZIP.
3. Deploy the imported release, then check sign-in, uploads and variables.
4. Point DNS at the new server. Custom domains aren't moved for you.

The copy uses the same outside services as the original, such as mail and file storage. An uploaded
archive can be up to 3 GiB. For a bigger app, use remote backups or move the whole server.

## Send backups elsewhere

Cargo Pants can store app backups in a [Restic](https://restic.net) repository on another machine. Restic
encrypts them before they leave. You need a Restic REST server.

1. Write down the repository address, its username and password, and the **repository password** in your
   password manager. Losing the repository password makes every backup in it unreadable.
2. Open **Backups → Backup settings** and choose **Remote Restic**.
3. Enter the address, such as `https://backups.mydomain.com/apps/`, and the passwords, then save. An empty
   repository is set up for you.
4. Make a backup by hand, check it says **Remote Restic**, and try restoring it on a test server.

From then on new backups go there. If the upload fails, there is no local copy as a fallback, and a deploy
that needed it stops. Old backups stay where they were made. Downloading one still gives you an
unencrypted ZIP.

Deleting a backup doesn't free space straight away. Run `restic prune` and `restic check` on the
repository from time to time.

### Recover onto a new server

1. Install Cargo Pants and set the base domain.
2. Open **Backups → Backup settings** and enter the same repository details.
3. Choose **Recover from repository…**, expand the app under **Other applications** and choose
   **Recover app…**.
4. Deploy the recovered release, check it, then change DNS.

You don't need anything from the old server.

### Recover without Cargo Pants

This turns a snapshot back into a ZIP that **Import app** accepts. First set `RESTIC_REPOSITORY` (the
address with `rest:` in front) and `RESTIC_PASSWORD` in your shell, plus `RESTIC_REST_USERNAME` and
`RESTIC_REST_PASSWORD` if you use them. You need Restic and Python 3.

```sh
set -eu
umask 077
restic snapshots --tag app-backup-v3
read -r snapshot    # paste the ID of the one you want
work=$(mktemp -d)
restic restore "$snapshot" --target "$work/app" --verify
test -f "$work/app/backup.json"
python3 - "$work" <<'PYTHON'
from pathlib import Path
import sys, zipfile
base = Path(sys.argv[1])
root = base / "app"
with zipfile.ZipFile(base / "recovered.zip", "x", zipfile.ZIP_STORED) as archive:
    for path in root.rglob("*"):
        if path.is_symlink() or not (path.is_file() or path.is_dir()):
            raise ValueError("unexpected snapshot entry")
        archive.write(path, path.relative_to(root))
PYTHON
printf '%s\n' "$work/recovered.zip"
```

Delete that folder when you're done. It holds the app's secrets.

## Back up the whole server

Everything is in the install folder. Stop Cargo Pants while you copy it, so the copy is consistent:

```sh
cd /opt/cargopants
umask 077
docker compose stop
sudo tar --numeric-owner --exclude=./.env --exclude=./data/platform.key \
  -cpf - . > "$HOME/cargopants-backup.tar"
docker compose start
```

If the copy fails, run `docker compose start` before you look into it.

Two files are left out on purpose, so a stolen backup doesn't come with its keys. Keep `.env` and
`data/platform.key` in your password manager. If `PLATFORM_DATA_PATH` points outside this folder, copy that
folder as well.

Move the file to another machine, and note which version you were running (`docker compose images`).

## Restore the whole server

This puts everything back to the moment of the backup.

1. If there is an existing install, stop it and move it aside. Keep it until you're happy.

   ```sh
   cd /opt/cargopants && docker compose down
   cd / && sudo mv /opt/cargopants /opt/cargopants.old
   ```

2. Unpack the backup.

   ```sh
   sudo mkdir -p /opt/cargopants
   sudo tar --numeric-owner -xpf "$HOME/cargopants-backup.tar" -C /opt/cargopants
   ```

3. Put `.env` back in `/opt/cargopants`, and `platform.key` back in `data`:

   ```sh
   sudo install -m 600 -o 10001 -g 10001 platform.key /opt/cargopants/data/platform.key
   ```

4. Start it with the version you were running, or a newer one. An older version refuses newer data.

   ```sh
   cd /opt/cargopants && docker compose up -d --wait
   ```

5. Sign in and open an app that uses a secret.

## Move to a new server

1. On the old server, stop Cargo Pants: `docker compose down`.
2. Copy the whole folder as root, keeping file owners. This includes `.env` and the keys:

   ```sh
   sudo rsync -aH --numeric-ids /opt/cargopants/ root@new-server:/opt/cargopants/
   ```

3. On the new server, run `docker compose up -d --wait` in `/opt/cargopants`.
4. Point DNS and your proxy at the new server.

If `compose.override.yaml` or `TRUSTED_PROXIES` names an address that changed, update it first. Both
servers need the same processor type and normal Docker, not rootless.
