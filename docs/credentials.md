# Credentials: encryption key and management API key

The platform takes **two independent credentials from the operator's
environment** (or, for the encryption key only, from the data directory).
They do different jobs and neither one implies the other:

| Credential | Variable | What it protects | Where it lives |
| --- | --- | --- | --- |
| Encryption key | `<ENV>_ENCRYPTION_KEY` | Secret variables and notification settings at rest in `platform.db` | The variable, or `<data>/platform.key` |
| Management API key | `<ENV>_MANAGEMENT_KEY` | Authenticating to the management API as a host key | The variable only; the DB keeps its SHA-256 hash |

Neither is a one-time secret: both are read at every start. This guide is
about operator handling only — the [naming table](naming.md) lists the
variables, [contract-decisions.md](contract-decisions.md) (D12, D45) records
the rules, and [production.md](production.md) covers the rest of the
deployment.

There is **no recovery command and no recovery endpoint**. The operator-held
credentials below are the recovery path.

## The encryption key: precedence and when it refuses

Resolution order at every start:

1. A **non-empty** `<ENV>_ENCRYPTION_KEY` (base64url, exactly 32 bytes) is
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
configuration error, so the start stops before anything is read or written
until the matching key is supplied again. Keep the key for as long as the data
exists.

## The management API key: applied on every start

`<ENV>_MANAGEMENT_KEY` is a standalone host key, not a one-time seed. On each
start the platform makes sure exactly one key row — a non-expiring `host` key
named `management` in `GET /api/v1/keys` — carries the configured value's
hash. The value is never stored, logged or returned.

- **New value** (for example after recreating the container with an updated
  env file): only that one row's credential is replaced. Independently issued
  host keys and app keys keep working untouched, no app gains privileges, and
  nothing about encryption or stored data changes. Sessions minted from the
  previous value stop working, like any session of a revoked key (D10).
- **Same value**: nothing is written; the same row keeps working.
- **Revoked through the API**: revoking it is an ordinary key revocation, but
  the next start re-applies the variable. Remove or change the variable to
  stop that.
- **Unset**: the platform does not manage any key for it. An existing
  `management` row stays a normal host key until it is revoked or expires, so
  removing the variable never locks you out silently.
- **Unsafe values are refused**: empty, shorter than 32 characters, longer
  than 256 or containing whitespace fails startup. So does a value that is
  already the token of another key (for example a key issued through the API):
  the start reports the collision and changes nothing, so one token can never
  silently become two keys.

The `<ENV>_BOOTSTRAP_KEY` first-start behaviour is unchanged (D3): it is
registered once, if ever, and ignored afterwards. The management key can
replace that flow entirely — keep the variable set instead of saving a key and
deleting the line.

## Compose and env-file setup

Both Compose files already load an optional env file (`.env` by default,
`PLATFORM_ENV_FILE` to change it). Keep secrets there, mode `0600`, never in
the checked-in Compose file and never committed:

```sh
# .env — placeholders only; fill in from your password manager
<ENV>_MANAGEMENT_HOST=manage.example.com
<ENV>_MANAGEMENT_KEY=<32-256 printable characters, no whitespace>
# Optional: use your own encryption key instead of the generated file.
# <ENV>_ENCRYPTION_KEY=<43 characters of base64url, no padding>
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
  supplied through `<ENV>_ENCRYPTION_KEY`).
- Keep that copy **separate** from backups of the data directory, so a stolen
  data backup does not come with the key that opens it.
- Keep it out of Git, tickets, chat, logs and the Compose files under version
  control. The data directory backup procedure itself (images, PocketBase
  version, rollback) is in [release-checklist.md](release-checklist.md).

## Restoring from a backup

1. Restore the data directory (platform DB, `apps/`, releases, logs).
2. Put the matching `platform.key` back into the restored data directory, or
   set `<ENV>_ENCRYPTION_KEY` to the key that encrypted it. Either is fine;
   the variable wins when it is non-empty.
3. Start the container and check `GET /api/v1/info` on the management
   hostname, then read one app's variables to confirm secrets still resolve.

If step 2 is wrong, the start refuses with an actionable message and changes
nothing: do not delete `platform.key` or point the platform at a fresh key to
"fix" it, and do not expect a different key to work — supply the matching one.

## Replacing the management key

1. Generate a new value (for example `openssl rand -hex 32`).
2. Update `<ENV>_MANAGEMENT_KEY` in the env file.
3. Recreate the container (`docker compose up -d --force-recreate`).
4. Check that the management API answers with the new value and that any keys
   you issued through the API still work.

If a new value is the token of an existing key, startup refuses instead of
taking that key over; pick a value that is not used by any key.
