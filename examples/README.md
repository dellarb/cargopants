# Deploy a PocketBase app

The [sample app](example-app/) serves a page from `pb_public/` and a hook
at `/api/hello`.

## Upload your project

1. Open the app and choose **Releases → Upload release**. Select the folder
   containing your built `pb_public`, `pb_hooks` or `pb_migrations`. Local
   `pb_data` stays on your computer.
2. Review the files and suggested version. The dashboard builds a manifest
   using the app’s PocketBase version and any base release metadata. To use
   your own manifest and required variables, choose **Release archive**.
3. Choose **Upload**, then **Deploy** when ready.

Updates start from the live release. Choose a pending version under
**Start from** to continue an earlier upload. Each selected folder replaces
its contents. Missing or empty folders stay as they were unless you explicitly
clear them. For a single change, choose **Individual files** and enter the
destination folder. Only matching paths are overwritten.

## Package the sample

From the repository root, run the [packaging script](package-release.sh)
with Python 3 installed.

```sh
examples/package-release.sh
```

This creates `examples/release.zip` with `manifest.json` at the archive root.
The manifest's `pocketbase` version must match the app's runtime.

## Deploy from the dashboard

1. Follow the [local quick start](../README.md#quick-start) and open the
   `notes` app. Use the default PocketBase version for the sample.
2. Under **Variables**, add an ordinary variable named `EXAMPLE_GREETING`
   with the value `hello` and save it. The manifest requires this variable.
3. Under **Releases**, choose **Upload release**, choose **Release archive**,
   select `examples/release.zip` and choose **Upload**. Choose **Deploy** on the staged version.
4. Open [the sample page](http://notes.manage.example.test:8080/) and
   [the hook](http://notes.manage.example.test:8080/api/hello).
   The hook should return `{"ok":true,"greeting":"hello"}`.

By default each app lives at `<app ID>.<management hostname>`. To change
the base domain or use custom names, see [hostnames and DNS](../docs/reverse-proxy.md#hostnames-and-wildcard-dns).

## Deploy with curl

The [curl workflow](curl-workflow.sh) creates a separate app named `example`,
sets its variables, uploads the archive, activates it and reads the logs.
Use curl, Python 3 and a **host key** on a host with HTTPS. Set `KEY` and
`SUPERUSER_PASSWORD` privately in your environment before running it.

```sh
export API=https://manage.example.com
./examples/curl-workflow.sh
```

The platform encrypts the named superuser password for **Open PocketBase Admin**.
When automatic sign-in is unavailable, use the normal PocketBase login.
Signing out of the host dashboard can leave the PocketBase session active.
See [native superusers](../docs/credentials.md#native-pocketbase-superusers).

## Update or roll back

For archive updates, bump `version` in the manifest, repackage and upload.
The current release keeps serving until you deploy the new one. For CI,
create an app key with **Upload Releases** and **Deploy** under **Keys**.
The [GitHub Actions templates](github-actions/README.md) use this key.
Only host keys can sign in to the dashboard.

To roll back code, select an earlier release under **Releases**. This leaves
data and migrations in place. To recover data too, restore a backup that
includes it from **Backup history**. Download any archives you need before
deleting the app. Deletion removes its [local backups](../docs/backups.md#local-backups-d59).
