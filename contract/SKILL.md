---
name: pocketbase-hosting
description: Deploy and manage stock PocketBase apps on a self-hosted platform through its management API, using only the API URL and a key.
---

# Deploy a PocketBase app

You need a **management URL** and a **key**. Send the key as
`Authorization: Bearer $KEY`; `$KEY` in the examples stands for it.

Use `curl`. Web-fetch tools often refuse the management host, because it resolves
to a private address.

```sh
API=https://manage.example.com            # this server's management URL, no trailing slash
```

If you fetched this page from a different address, use that one.

This page is all you need for a normal deploy. Look up anything else in
`$API/SKILL-reference.md` by section, or in `/openapi.json`.

## Got a claim code instead of a key?

A claim code is not a key. Run the command from your instructions once: it redeems the code at
`POST $API/api/v1/keys/claim` and writes the key to a private file without showing it. Then
set the key from that file in each shell, and never print it:

```sh
KEY="$(cat <the file from your instructions>)"
```

The code works once, for 15 minutes. If the claim fails, stop and ask for the key to be
rotated.

## 1. See what your key can do

```sh
curl -s -H "Authorization: Bearer $KEY" "$API/api/v1/info"
```

Read `caller`:

- `scope.app` or `scope.apps`: the only apps you can reach. Others answer `404 app_not_found`.
- `effective_permissions`, or `effective_apps` per app: `upload_releases` stages a
  release, `deploy` makes it live, `data_access` reads and writes records. Without
  `data_access` you cannot look at records through the management API; check them
  through the app's own API, under its own rules.
- `scope.app_management.create_apps`: if `true`, you may create apps. Each app you
  create gets `upload_releases` and `deploy`. Until you have one, an empty
  `effective_apps` is normal.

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
source/           if pb_public is built: its source, so it can be fixed later
```

`pocketbase` must match the app exactly: read the `pocketbase` field of
`GET $API/api/v1/apps/$APP`. (`pocketbase_version` in `/api/v1/info` is only the
default for new apps.)
Leave out any folder you don't use. Keep secrets, `.env` files and `node_modules` out of `source/`.

```sh
(cd my-app && tar -czf ../release.tgz --exclude=node_modules --exclude='.env*' \
  manifest.json $(ls -d pb_public pb_hooks pb_migrations source 2>/dev/null))
```

A migration, `pb_migrations/1_create_notes.js`. Anyone may add and read here, so
tighten the rules for anything private:

```js
migrate((app) => {
    app.save(new Collection({
        type: "base",
        name: "notes",
        listRule: "",
        viewRule: "",
        createRule: "",
        fields: [
            { name: "text", type: "text", required: true, max: 500 },
            { name: "status", type: "select", maxSelect: 1, values: ["open", "done"] },
            { name: "created", type: "autodate", onCreate: true },
        ],
    }))
}, (app) => {
    app.delete(app.findCollectionByNameOrId("notes"))
})
```

## 4. Upload, deploy, check

```sh
curl -s -X POST -H "Authorization: Bearer $KEY" -H "Content-Type: application/gzip" \
  --data-binary @release.tgz "$API/api/v1/apps/$APP/releases"

# Only with `deploy`. Can take up to 58 seconds.
curl -s -X PUT -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \
  -d '{"version":"1.0.0"}' "$API/api/v1/apps/$APP/active"

curl -s -H "Authorization: Bearer $KEY" "$API/api/v1/apps/$APP"       # hostname and state
curl -s "<url>/api/health"
curl -s -H "Authorization: Bearer $KEY" "$API/api/v1/apps/$APP/logs?limit=50"
```

The activation response carries `url`, the app's public address (`null` if the
app is disabled).

**To update,** bump `version` and repeat steps 3 and 4. A version is never reused.

If a new release fails, check the outcome. `reverted` means the previous code
started. `revert_failed` means both starts failed. A failed first deploy leaves
the app undeployed. Applied migrations remain in place.

## Things that catch people out

- **Handlers have their own scope.** A function at the top of a hook file is not visible
  inside a handler. Put shared code in a module and `require()` it there.
- **Base collections have no `created` or `updated`** unless you add `autodate` fields.
- **No starting programs, no `chmod`, no links.** Temporary files go under `$os.getenv("TMPDIR")`.
- **Your app needs its own sign-in.** The PocketBase admin and superuser API are off for app keys.
- **Zip only the five entries above.** `.DS_Store`, `__MACOSX` and `node_modules` are refused.

## Change or fix an existing app

Start from what is running, not from a guess. Needs `upload_releases` or `deploy`.

```sh
curl -s -H "Authorization: Bearer $KEY" "$API/api/v1/apps/$APP/active"    # active version
curl -s -H "Authorization: Bearer $KEY" "$API/api/v1/apps/$APP/releases"  # all versions
mkdir my-app && curl -sf -H "Authorization: Bearer $KEY" \
  "$API/api/v1/apps/$APP/releases/$VERSION/download" | tar -xzf - -C my-app
```

If `active_version` is `null`, nothing is live yet. Look at `/releases`: fix an
uploaded one if there is one, otherwise build the app and follow steps 3 and 4.

With `deploy`, read the logs (step 4) before changing anything. Edit, give `manifest.json`
a new `version`, then repeat steps 3 and 4. To compare or go back, download an earlier version.

If `pb_public/` is a build, edit `source/`, rebuild and upload both. With no `source/`, only
the built files exist: say so before editing minified code.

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
