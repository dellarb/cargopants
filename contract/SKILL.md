---
name: pocketbase-hosting
description: Deploy and manage stock PocketBase apps on a self-hosted platform through its management API, using only the API URL and a key.
---

# Deploy a PocketBase app

You need a **management URL** and a **key**. Send the key as
`Authorization: Bearer $KEY`. Never put it in a URL, a log or a committed file.

```sh
API=https://manage.example.com            # your management URL, no trailing slash
```

This page is all you need for a normal deploy. Look up anything else in
`$API/SKILL-reference.md` by section, or in `/openapi.json`.

## 1. See what your key can do

```sh
curl -s -H "Authorization: Bearer $KEY" "$API/api/v1/info"
```

Read `caller`:

- `scope.app` or `scope.apps`: the only apps you can reach. Others answer `404 app_not_found`.
- `effective_permissions`, or `effective_apps` per app: `upload_releases` stages a
  release, `deploy` makes it live, `data_access` reads and writes records.
- `scope.app_management.create_apps`: if `true`, you may create apps.

## 2. Create an app, then deploy

Skip this step to deploy to an existing app. The ID becomes the address
(`shop` → `shop.example.com`) and cannot change.

```sh
APP=notes
curl -s -X POST -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \
  -d "{\"id\":\"$APP\"}" "$API/api/v1/apps"
```

## 3. Package a release

An ordinary PocketBase project plus a `manifest.json`, without `pb_data`:

```text
manifest.json     {"version":"1.0.0","pocketbase":"<version>"}
pb_public/        static files or a built frontend
pb_hooks/         *.pb.js
pb_migrations/    *.js
```

`pocketbase` must match the app exactly: read it from `GET $API/api/v1/apps/$APP`.
Leave out any folder you don't use.

```sh
(cd my-app && tar -czf ../release.tgz manifest.json $(ls -d pb_public pb_hooks pb_migrations 2>/dev/null))
```

## 4. Upload, deploy, check

```sh
curl -s -X POST -H "Authorization: Bearer $KEY" -H "Content-Type: application/gzip" \
  --data-binary @release.tgz "$API/api/v1/apps/$APP/releases"

# Only with `deploy`. Can take up to 58 seconds.
curl -s -X PUT -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \
  -d '{"version":"1.0.0"}' "$API/api/v1/apps/$APP/active"

curl -s -H "Authorization: Bearer $KEY" "$API/api/v1/apps/$APP"       # hostname and state
curl -s "https://<hostname>/api/health"
curl -s -H "Authorization: Bearer $KEY" "$API/api/v1/apps/$APP/logs?limit=50"
```

**To update,** bump `version` and repeat steps 3 and 4. A version is never reused.

If a release does not start, the previous code comes back
(`outcome: reverted`). Migrations that already ran are not undone.

## Things that catch people out

- **Handlers have their own scope.** A function at the top of a hook file is not visible
  inside a handler. Put shared code in a module and `require()` it there.
- **Base collections have no `created` or `updated`** unless you add `autodate` fields.
- **No starting programs, no `chmod`, no links.** Temporary files go under `$os.getenv("TMPDIR")`.
- **Your app needs its own sign-in.** The PocketBase admin and superuser API are off for app keys.
- **Zip only the four entries above.** `.DS_Store`, `__MACOSX` and `node_modules` are refused.

## When it says no

Errors look like `{"error":{"code":"…","message":"…","details":{…}}}`.

| Code | What to do |
| --- | --- |
| `missing_variables` | Set each name in `details.missing`: `PATCH $API/api/v1/apps/$APP/variables` with `{"variables":{"NAME":{"value":"…","secret":true}}}` |
| `version_conflict` | That version exists with other content. Bump it. |
| `activation_failed` | Read `details.errors` and the logs, fix it, upload a new version |
| `activation_timeout` | Still running. Poll `GET $API/api/v1/apps/$APP/active`; don't retry |
| `forbidden_scope` | Your key can't do that. Ask the operator. |
| `runtime_unavailable` | The server couldn't download PocketBase. Nothing changed; try again later |

## More, by section

`$API/SKILL-reference.md` covers partial uploads and packaging (2), what differs
at runtime (2a), activation results (4), start and stop (4a), variables and
secrets (5), modes and limits (5b, 7), moving, backups, email, PocketBase accounts and operator setup.
