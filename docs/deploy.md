# Deploy an app

An app is an ordinary PocketBase project. Any of these folders will do, and `pb_data` stays with you:

```text
pb_public/        your pages, or a built frontend
pb_hooks/         server code, *.pb.js
pb_migrations/    database changes, *.js
```

No project yet? Take the [sample](../examples/sample-app/): a page, a hook and a table in three small
files. The dashboard has it as a ZIP too.

## From the terminal

[Install the CLI](cli.md), then run `cargopants deploy` from your project directory.
The first run asks for the server, app key and app. Use `cargopants push` to stage code for review.
Both commands can run an [optional local build](cli.md#optional-local-build).

## From the dashboard

1. Choose **New app** and name it. The name becomes the address.
2. Choose **Upload my files** and drop in your project folder or a ZIP.
3. Leave **Deploy it straight away** on, and choose **Upload**.

To update, drop the new files on the app's **Releases** page, then choose **Deploy** when you're ready.
Folders you upload replace the old ones. Folders you leave out stay as they were.

A ZIP needs a `manifest.json` at its top level, with a version and the app's PocketBase version. The
dashboard writes it for you when you drop a folder.

```json
{"version": "1.0.0", "pocketbase": "0.43.3"}
```

## With an agent

In **New app**, choose **Hand it to an agent**. You get a prompt with a key that only opens that app.
Paste it to your agent and it does the rest.

For an app you already have, or an agent that may create its own, make a key under **Keys**:

| Permission | Lets the key |
| --- | --- |
| Upload code | Stage a release for you to deploy |
| Deploy & manage | Put releases live, set variables, read logs |
| Data access | Read and write every ordinary record, past the app's own rules |
| Create apps | Make new apps and manage those |

Code that a key deploys can reach that app's data, whatever the other switches say.

## From CI or a script

The [GitHub Actions templates](../examples/github-actions/README.md) deploy on push. The
[curl script](../examples/curl-workflow.sh) shows every call.

## Variables and secrets

Set them on the app's **Variables** page and read them with `$os.getenv("NAME")`. A secret can't be read
back in the dashboard. List names under `required_variables` in the manifest and a release won't deploy
until each one is set.

## Undo a deploy

If a new release fails to start, the gateway tries the previous release once.
[Check the outcome](troubleshooting.md#apps) before assuming the app is back online.
To switch code later, choose **Rollback** beside an older release. Migrations stay applied.
To recover data too, [restore a backup](backup-and-upgrade.md#restore-an-app) that includes it.

## What's different from running PocketBase yourself

Apps can't start other programs, change file permissions, create links or reach your private network
unless you allow it. The [full list](reference/production.md#what-differs-from-stock-pocketbase) is short.
