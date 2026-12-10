---
name: pocketbase-hosting
description: Deploy and manage stock PocketBase apps on a self-hosted platform through its management API, using only the API URL and a key.
status: draft (Phase 0). Endpoints marked planned in /openapi.json are not live yet.
---

# Deploying PocketBase apps to the platform

You need the **management URL** (e.g. `https://manage.example.com`) and a
**key**. Send it as `Authorization: Bearer <key>` on every request. Never put
a key in a URL. The full contract is at `/openapi.json`; this guide is the
workflow.

## 1. Find out who you are

```sh
curl -s -H "Authorization: Bearer $KEY" "$API/api/v1/info"
```

`caller.scope.type` is `host` (can do everything) or `app` (one app:
`caller.scope.app`). App keys can upload releases, activate them, set
ordinary variables and secrets, and read/clear logs for their app. They
cannot create apps, issue keys, change `PLATFORM_*` settings, restart, export
or delete.

## 2. Package a release

A release is a ZIP of a normal PocketBase project **without `pb_data`**:

```text
manifest.json
pb_hooks/        # *.pb.js
pb_migrations/   # *.js
pb_public/       # built static frontend
```

`manifest.json`:

```json
{"version": "1.0.0", "pocketbase": "0.40.6", "required_variables": ["SMTP_PASSWORD"]}
```

- `version` is any safe tag (`[A-Za-z0-9][A-Za-z0-9._+-]*`, ≤ 64, no `..`). It
  is not ordered; pick a new tag for every change.
- `pocketbase` must equal the bundled version exactly (`/api/v1/info` →
  `pocketbase_version`).
- Missing directories are fine. No symlinks, no `node_modules`, no native
  binaries, nothing outside those four entries.
- Develop and test locally with the same PocketBase version.

## 3. Upload, then activate

```sh
cd my-app && zip -r ../release.zip manifest.json pb_hooks pb_migrations pb_public
curl -s -X POST -H "Authorization: Bearer $KEY" -H "Content-Type: application/zip" \
  --data-binary @../release.zip "$API/api/v1/apps/$APP/releases"
curl -s -X PUT -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \
  -d '{"version":"1.0.0"}' "$API/api/v1/apps/$APP/active"
```

- Re-uploading identical content is safe (`200`, `created: false`). Same
  version with different content is `409 version_conflict`: bump the
  version.
- Activation takes up to 60 s. It drains traffic for up to 5 s, starts the
  new version against the existing data and waits for it to become healthy.
- **If your HTTP client times out or disconnects, do not re-send blindly.**
  Poll `GET /api/v1/apps/$APP/active` until `in_progress` is `false`, then read
  `last.outcome`.

## 4. Read activation results

| `outcome` | Meaning | What to do |
| --- | --- | --- |
| `activated` | New version live | done |
| `unchanged` | Already active and healthy | nothing |
| `reverted` | New version failed; previous code restarted | read `errors`, fix, upload a new version |
| `revert_failed` | Both failed; app **disabled** | fix and activate; a host admin must re-enable the mode |
| `failed` | First deploy failed; app still undeployed | fix and retry |

**Code is reverted, data is not.** Migrations that ran are never undone
(`data_may_have_changed: true`). Write migrations that the previous version
can tolerate, or that are safe to re-run.

## 5. Variables and secrets

```sh
curl -s -X PATCH -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \
  -d '{"variables":{"SMTP_HOST":{"value":"smtp.example.test"},"SMTP_PASSWORD":{"value":"…","secret":true},"OLD":null}}' \
  "$API/api/v1/apps/$APP/variables"
```

- The whole patch applies or nothing does. `null` deletes.
- Secrets are write-only: reads return `value: null`.
- Your hooks read them with `$os.getenv("NAME")`.
- A running app restarts once if needed. If that restart fails you get
  `422 restart_failed` with `details.committed: true`: the settings **are**
  saved; fix them and patch again.
- Activation fails with `422 missing_variables` until every
  `required_variables` entry is set.

## 6. Errors

Every error is `{"error": {"code", "message", "details", "state"}}`. Branch
on `code`, not `message`. `state` shows the app's current state when the
operation may have changed it. `409 operation_in_progress` means another
operation on the same app is running: wait and re-read state.

## 7. Limits to know

- Upload ≤ 64 MiB ZIP, ≤ 512 MiB unpacked (defaults).
- Outbound network from app code is off until the platform's egress
  capability says otherwise (`/api/v1/host/status` → `capabilities`, host
  keys).
- The PocketBase admin UI `/_/` on your app's hostname is off unless a host
  admin enables it.
