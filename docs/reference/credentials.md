# Credentials: encryption key and management API key

The platform takes **two independent credentials from the operator's
environment** (or, for the encryption key only, from the data directory).
They do different jobs and neither one implies the other:

| Credential | Variable | What it protects | Where it lives |
| --- | --- | --- | --- |
| Encryption key | `ENCRYPTION_KEY` | Secret variables and notification settings at rest in `platform.db` | The variable, or `<data>/platform.key` |
| Management API key | `MANAGEMENT_KEY` | Authenticating to the management API as a host key | The variable only; the DB keeps its SHA-256 hash |

Neither is a one-time secret: both are read at every start. This guide is
about operator handling only — the [naming table](naming.md) lists the
variables, [contract-decisions.md](../internals/contract-decisions.md) (D12, D45) records
the rules, and [production.md](production.md) covers the rest of the
deployment.

There is **no recovery command and no recovery endpoint**. The operator-held
credentials below are the recovery path.

## The encryption key: precedence and when it refuses

Resolution order at every start:

1. A **non-empty** `ENCRYPTION_KEY` (base64url, exactly 32 bytes) is
   authoritative. It is used as supplied and is never written to the data
   directory.
2. Otherwise `<data>/platform.key` is loaded (created by an earlier start,
   mode `0600`, one base64url line).
3. Otherwise, on a genuinely fresh install (no key check value and no
   encrypted value in the DB), a key is generated from the OS CSPRNG **once**
   and published atomically as `<data>/platform.key`: a `0600` temporary file
   in the same directory is written and fsynced, then linked into place, so an
   interrupted or concurrent start can never truncate or overwrite key
   material.

An **empty** variable counts as "not supplied" — that is what a Compose file
interpolating an unset variable produces (`${VAR:-}`). Leave the line out
rather than writing an empty value. If you do supply the key through the
variable, keep supplying it on every start: no key file is written for a
supplied key.

Startup fails closed, and never writes or rewrites anything, when:

| Situation | Startup message (abridged) |
| --- | --- |
| A supplied value is not exactly 32 bytes of base64url | names the variable and the required shape; the value is never echoed |
| `<data>/platform.key` is unreadable, or not a valid key | names the file, says what the file must contain, and that nothing was changed |
| The key is missing while `platform.db` holds encrypted values | says to restore the file or supply the matching key; **no key is generated** |
| The key does not match the DB's key check value | says the key is wrong, that nothing was changed, and that a different key is not a rotation |

**Setting a different encryption key is not a rotation.** The platform has no
rotation path: a value that does not match the data it is starting with is a
configuration error. Startup reads the existing key check before migrations
and refuses a mismatch without changing the database. Keep the key for as long as the data
exists.

## The generated first key

A new install without `MANAGEMENT_KEY` generates a host key named `first-run`
and prints it once in the container log (D139). It is an ordinary host key:
only its hash is stored, and you can revoke or rotate it under **Keys**.

- **The log keeps it** until the container is recreated or the log rotates.
  Anyone who can read the container's log can use the key. Rotate it, or set
  `MANAGEMENT_KEY`, if that is more people than you.
- **Lost it?** Set `MANAGEMENT_KEY` to a new value, restart, sign in with that
  and revoke `first-run`.
- **To keep it in the env file instead,** set `MANAGEMENT_KEY` to the same value.
  The platform takes the key over.

## The management API key: applied on every start

`MANAGEMENT_KEY` is a standalone host key, not a one-time seed. On each
start the platform makes sure exactly one key row — a non-expiring `host` key
named `management` in `GET /api/v1/keys` — carries the configured value's
hash. The value is never stored, logged or returned.

- **New value** (for example after recreating the container with an updated
  env file): only that one row's credential is replaced. Independently issued
  host keys and app keys keep working untouched, no app gains privileges, and
  nothing about encryption or stored data changes. Sessions minted from the
  previous value stop working, like any session of a revoked key (D10).
- **Same value**: nothing is written; the same row keeps working.
- **Not revocable through the API**: `DELETE /api/v1/keys/{key_id}` on that
  row is refused with `409 supplied_key`, because the variable would re-apply
  it on the next start. `GET /api/v1/keys` marks it `supplied: true` and the
  dashboard shows a read-only "Docker supplied" pill in place of a Revoke
  button. Remove or change the variable and restart to stop using it.
- **Rotating the configured key** (`POST /api/v1/keys/{key_id}/rotate`, D65) is
  refused the same way, for the same reason. The rotation path is the variable
  itself: write a new value into the env file and restart; that start re-applies
  it to the same row and ends the sessions of the old value. Independently
  issued host and app keys are rotated from the dashboard or the API and are
  never touched by this.
- **Unset**: the platform stops owning the row. An existing `management` row
  stays as an ordinary host key (no longer marked `supplied`, revocable like
  any other) so removing the variable never locks you out silently.
- **Unsafe values are refused**: empty, shorter than 32 characters, longer
  than 256 or containing whitespace fails startup. So does a value that is
  already the token of another key (for example a key issued through the API, or
  a first key you have since revoked):
  the start reports the collision and changes nothing, so one token can never
  silently become two keys.

`BOOTSTRAP_KEY`, the older first-start variable, is gone (D122). A key registered
with it keeps working. To manage that key from the env file, rename the variable
to `MANAGEMENT_KEY` and keep the value: the platform takes the same key over.
A new install that still sets only `BOOTSTRAP_KEY` refuses to start.

## Scoped keys: one app, or an explicit set of apps

Agent credentials are issued by a **host** key (`POST /api/v1/keys`, D4, D60);
the token is returned once and only its SHA-256 is stored. A token can be
replaced later without recreating the key (D65, below). There are three
scopes:

- `{"type":"host"}` — everything. Keep the number of these small.
- `{"type":"app","app":"notes"}` — one app, with the legacy deploy bundle (`upload_releases` and `deploy` on, data access off, D61, D85)
  unless `permissions` is given.
- `{"type":"apps","apps":[...]}` — one explicit set of app IDs, each with its
  own permissions object from the same three app permissions (Upload code, Deploy & manage, Data access):

```json
{"name":"release bot",
 "scope":{"type":"apps","apps":[
   {"app":"notes","permissions":{"deploy":true}},
   {"app":"blog","permissions":{"data_access":true}},
   {"app":"shop","permissions":{}}]},
 "expires_at":null}
```

Rules an operator should know before handing one out:

- **An app is either listed or unreachable.** An app outside the set answers
  `404 app_not_found`, exactly like an app that does not exist, so the holder
  learns nothing about the rest of the inventory. An app listed with `{}` is
  deliberately addressed but permitted nothing (`403 forbidden_scope` on
  every app route).
- **Permissions never combine.** The addressed app's own object is the whole
  authority for that request; naming ten apps does not let one duty on one
  app cover another.
- **No future apps, no wildcard and no host powers.** Apps created later are
  not included (unless the key itself creates them, below). It cannot change
  host settings, read or change backups, manage accounts, use host superuser recovery, or issue or revoke
  keys. It cannot open a dashboard session. With Deploy on an app it can
  start, stop or restart **that app** only (D64), and manage that app's
  external custom hostnames — never the generated name or any name in the
  app base domain (D92).
- **Optional app management (D64).** Add
  `"app_management":{"create_apps":true,"max_apps":5,"delete_apps":true}`
  inside `scope`; both duties default off. `create_apps` needs exactly one of a
  positive `max_apps` or `"unlimited":true`; there is no fixed ceiling, and a
  creating key may be issued with no apps at all. The cap counts every distinct
  app the key reaches, initial grants included, however it came to hold them;
  at the cap `POST /api/v1/apps` answers `409 app_limit_reached`. The app the
  key creates is an ordinary host app and the key gets **Upload code and Deploy & manage** on it:
  no PocketBase record, user or settings access is added. `delete_apps` lets
  the key delete any app in its own set, with the usual `?confirm=<id>`;
  without scope there is nothing to delete. Deleting an app frees its slot.
  Creating via a key sends the ID (and optionally `mode`); hostnames at
  creation and a superuser stay host-only. Because the created app carries
  Deploy, the key adds, promotes and removes its external custom hostnames
  afterwards through the hostname operations (D92).
- **Rotation instead of recreation (D65).** `POST
  /api/v1/keys/{key_id}/rotate` replaces one key's token and keeps its id,
  name, scope, permissions and expiry, so a leaked or shared credential is
  retired without re-entering an app set. The new token is returned once and
  the old one stops authenticating immediately, ending its dashboard sessions
  too. `DELETE /api/v1/keys/{key_id}` with `{"rotate":true}` rotates in the same
  step as the revocation. Only a host key or dashboard session can rotate
  (an app key cannot rotate even itself), and the supplied management key is
  rotated through its variable instead.
- **Revocation** is the existing `DELETE /api/v1/keys/{key_id}` and is
  immediate; create the replacement before revoking the old key, and keep
  `expires_at` bounded for anything that runs unattended. A revoked or expired
  row can be deleted outright afterwards (`?purge=true`, D63); the dashboard
  keeps those rows in a collapsed list at the bottom of the keys page.
- **Deleting an app removes it from every set** in the same transaction. If an
  app with the same ID is created later it is a new identity: the old key does
  not regain access, and a fresh key must be issued. Delete or rotate the key
  when its app no longer needs an agent.
- **Upgrading is lossless.** Existing host and single-app keys keep their
  scope, permissions, tokens, expiry and behaviour; the new scope is additive
  in the contract.

The dashboard's keys page offers two scopes: a host key, and the scoped app key.
The scoped app key is the default and the only app-key flow in the dashboard;
it covers **one app or several** in the same two-step wizard, so there is no
separate one-app entry there. The API keeps accepting
`{"type":"app","app":"<id>"}` and existing single-app keys keep working and
are listed as before, but new app keys are issued as app sets
(`{"type":"apps","apps":[...]}`).

Step 1 sets Create apps (with a maximum or Unlimited) and Delete apps — both off
by default — plus the key's name and expiry; step 2 picks existing apps with
their per-app permissions. With Create apps and Delete apps off you must choose
at least one app; with Create apps on you may finish with none. No app is
preselected: a row is in the key's set exactly when at least one of its three
switches is ticked. **Upload code** stages bundles. It and **Deploy & manage** can each download release code. **Deploy & manage** controls
releases, runtime availability, variables, secrets, logs and external domains.
**Data access** bypasses app rules for record reads, creation, edits and deletion
across all current and future ordinary base collections. Discover supported fields
with GET `/api/v1/apps/{id}/pocketbase/collections`. Deployed code can access
its database even with this switch off. Back keeps every choice
already made, and the key is issued only when you press Finish.
**New app** replaces the wizard window with a one-field pane (the dialog scrolls;
the grid needs the room) and returns with the app in the list. An app created there
is a real host app, starts with upload and deploy, and **stays if you cancel the
wizard**; it is never silently deleted. The key list shows the set, the duties
and each app's permissions, and the usual Revoke and Rotate controls apply.
Rotate asks for confirmation, states that the current token stops working at
once, and shows the new token once for you to copy.

**Edit** changes what a key may do without touching its token: the same wizard
opens pre-filled with the key's name, expiry, duties, apps and per-app
permissions, and **Finish and save** replaces the stored scope. A client already
using the key keeps its token and gets the new permissions on its next request.
The whole scope is replaced, so anything you untick is gone; the cap is
re-checked, and a set larger than the cap is refused rather than trimmed.
Revoke and reissue instead when the credential itself must change. The
environment-supplied management key and already revoked or expired rows have no
Edit button, because their settings cannot change (`409 supplied_key` /
`409 key_not_revoked`).

## Compose and env-file setup

The Compose file loads an optional env file (`.env` by default,
`PLATFORM_ENV_FILE` to change it). Keep secrets there, mode `0600`, never in
the checked-in Compose file and never committed:

```sh
# .env — placeholders only; fill in from your password manager
MANAGEMENT_HOST=manage.example.com
MANAGEMENT_KEY=<32-256 printable characters, no whitespace>
# Optional: use your own encryption key instead of the generated file.
# ENCRYPTION_KEY=<43 characters of base64url, no padding>
```

- A value in `environment:` in a Compose file ends up in `docker compose
  config` output and in the container's configuration; prefer the env file.
- Never print the resolved configuration of a live deployment, and never put a
  key in `compose.yaml`, a bug report, a log excerpt or a shell history you
  keep.
- The management key is only authentication: put an HTTPS reverse proxy in
  front of the loopback listener as described in
  [production.md](production.md).

## Backing up the encryption key (privately)

The encryption key is deliberately **not** inside `platform.db`: a copy of the
database on its own cannot be decrypted. That only helps if you keep the key
somewhere else.

- Copy the key into your password manager or secret store right after the
  first start — the generated `<data>/platform.key` content (or the value you
  supplied through `ENCRYPTION_KEY`).
- Keep that copy **separate** from backups of the data directory, so a stolen
  data backup does not come with the key that opens it.
- Keep it out of Git, tickets, chat, logs and the Compose file under version
  control.

## Stopped data backup

For local Docker on Linux, run from the directory that holds `compose.yaml`.
Verify your separate copy of the effective key first. Choose a private
backup location outside the data mount. This example uses the home directory.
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
sha256sum "$archive"
```

Protect the archive as sensitive native app data. It contains the contents
of the mount, including hidden files, without a wrapping directory.
Keep the matching image available. A later restore loses intervening writes.

## Restoring from a backup

1. For the stopped backup above, set `data` and `archive` to the saved
   absolute paths. Verify the recorded checksum and confirm the same bind
   source is configured. These commands assume a movable host directory
   on the same host with the same UID mapping. For a separate filesystem
   mount restore into a fresh mount instead. Leave the stack stopped on error.

   ```sh
   set -eu
   docker compose stop
   test -n "$data" && test "$data" != / || exit 1
   previous="$data.rolled-forward-$(date +%s)"
   sudo test ! -e "$previous"
   sudo mv -T -- "$data" "$previous"
   sudo mkdir -m 0700 -- "$data"
   sudo tar --numeric-owner -C "$data" -xpf "$archive"
   sudo test -f "$data/platform.db"
   ```

   Older archives containing a top-level `data/` require extraction into
   a separate staging directory first. Verify the inner directory before
   placing it at the configured bind source.
2. Put the matching `platform.key` back into the restored data directory, or
   set `ENCRYPTION_KEY` to the key that encrypted it. Either is fine;
   the variable wins when it is non-empty. Restore the file with the original
   mapped owner and mode `0600` when using the file.
3. Select the saved image before starting the container. Check `GET /api/v1/info` on the management
   hostname, then verify an app that uses a secret can start and use it.
   The variables API masks secret values.

If step 2 is wrong, the start refuses with an actionable message and changes
nothing: do not delete `platform.key` or point the platform at a fresh key to
"fix" it, and do not expect a different key to work — supply the matching one.

## Local backup archives (D59)

There is **no separate backup credential**: a backup is a local ZIP written by
the platform user (`10001`) into `<data>/backups`, mode `0600` inside `0700`
directories. It is not encrypted at rest and it does not include the platform
encryption key, the configured management key, host keys, app keys or any other
platform secret — but it does include the app's own PocketBase data, including
account records, the managed credential and PocketBase settings key, and (D80, on by default) the app's own
variables in **plaintext**, secret ones included. A backup can also leave out the
variables or the data. Treat a copy of the
archive as you would a copy of `pb_data`: keep it on storage only the runtime
user (and you) can read, and encrypt it with your own tooling if it leaves the
host. Back up the encryption key and the management key **separately**, exactly
as described above; a backup of an app cannot recover either.

The archives are rotated automatically (count per app and trigger). A host key can
download or delete one (D80); the downloaded file is plain too, so keep it as you
would the data mount, and encrypt it with your own tooling if it leaves the host.
There is no passphrase. Restore is a platform operation and validates the archive
before it replaces any data, and the same archive imports as a new app.

## Replacing the management key

1. Generate a new value (for example `openssl rand -hex 32`).
2. Update `MANAGEMENT_KEY` in the env file.
3. Recreate the container (`docker compose up -d --force-recreate`).
4. Check that the management API answers with the new value and that any keys
   you issued through the API still work.

If a new value is the token of an existing key, startup refuses instead of
taking that key over; pick a value that is not used by any key.

## Native PocketBase superusers

When a host supplies a superuser at app creation or through
`POST /api/v1/apps/{id}/superusers`, the platform keeps the most recent
email and password encrypted in the platform DB. **Open PocketBase Admin**
signs in as the app's managed superuser instead (D119), so no named superuser
is needed. Signing out of the platform ends the
grant but a PocketBase token can remain valid until expiry or revocation.
See [D105](../internals/contract-decisions.md) and [D119](../internals/contract-decisions.md) for retention, reset and the managed sign-in.

Open an app’s **Users** tab with a host session. A management client
uses a host key.
The app must have a deployed, enabled release and a managed identity. For
legacy apps missing one, use host recovery (D70).
Opening the tab wakes a sleeping worker. Public admin access can stay off.

Use `/api/v1/apps/{id}/pocketbase/superusers` with the usual management
authentication. GET lists 25 accounts per page (`?page=1`). POST accepts
`email` and `password`. Append `/{record}` for GET, PATCH or DELETE.
PATCH accepts an email, a new password, or both. Send
`{"revoke_tokens":true}` as a separate PATCH to invalidate that account’s
tokens while keeping its password. Managed rows are read-only.
Save a browser-generated password when shown. It cannot be retrieved.
Revoking a management key leaves any native accounts it created intact.
