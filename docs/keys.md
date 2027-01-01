# Keys

A key signs you in to the dashboard or lets an agent or script use the server.

| Key | What it can do | Give it to |
| --- | --- | --- |
| **Host key** | Everything, on every app | Only yourself |
| **App key** | Only what you tick, on the apps you choose | Agents, scripts and CI |

Cargo Pants also has an [encryption key](#the-encryption-key). You never sign in with it, but you must
back it up.

## Make a key for an agent

The quick way: choose **New app → Hand it to an agent** for one app, or **Connect an agent** for an agent
that may create its own. You get a key, shown once, and a prompt to paste.

The prompt holds a one-time claim code, not your key. The agent exchanges it for a second key
and saves that to `~/.config/agent-keys/` without printing it. The code works once, for 15
minutes. Both keys are the same entry under **Keys**, so disabling, revoking or rotating it
affects both. **Rotate** to get a new code.

The dashboard writes a prompt only over HTTPS, on the same machine or on a private LAN
address. Over plain HTTP on a LAN, the code and key cross the network unencrypted.

To choose exactly what it can do, open **Keys** and choose **New key** under **App keys**:

1. Give it a name, and an expiry date if it runs unattended.
2. Choose whether it may create apps, and how many, or delete its own apps.
3. Tick what it may do on each existing app.

| Permission | What it allows |
| --- | --- |
| **Upload code** | Upload a new version, without making it live |
| **Deploy & manage** | Make versions live, roll back, start and stop, change variables, read logs, add custom domains |
| **Data access** | Read, change and delete the app's records, ignoring the app's own rules. This is full access to the app's own database, not per-table, per-field or per-user. It can change the app's permission, role, grant and audit records and so its behaviour and who may do what; app audit records are not tamper-proof against such a key. It does not let the key edit Cargo Pants, build, deploy, delete an app or manage keys |

Copy the key when it appears. It is shown once.

Good to know:

- An app that needs limited record access should offer its own scoped API rather than handing out a **Data access** key.

- Code that a key deploys can read that app's data, even with **Data access** off.
- An app you didn't tick looks to the key as if it doesn't exist.
- A key that may create apps gets **Upload code** and **Deploy & manage** on the apps it makes.
- No app key can change Host Settings, read backups or make other keys.

[API permissions](internals/permissions.md) lists every operation.

## Change or remove a key

On the **Keys** page:

| Button | What it does |
| --- | --- |
| **Edit** | Changes what the key can do. The key itself stays the same |
| **Rotate** | Swaps the key for a new one with the same permissions, plus a new claim code for an app key. The old keys and code stop working at once |
| **Enabled** | Switches a key off for now |
| **Revoke** | Ends the key for good. Any PocketBase accounts it created stay |

Deleting an app also deletes keys that only reached that app, unless they can create apps.

## Your first sign-in key

If you didn't set `MANAGEMENT_KEY`, Cargo Pants makes a host key called `first-run` and prints it once in
the container log. Anyone who can read that log can use it, so rotate it under **Keys** if you share the
server.

Setting `MANAGEMENT_KEY` in `.env` instead means:

- you choose the key: 32 to 256 characters, no spaces. `openssl rand -hex 32` makes a good one
- it is applied at every start and marked **Docker supplied** under **Keys**
- you change it in `.env`, not with the buttons above

## Change the management key

1. Put a new value in `MANAGEMENT_KEY` in `.env`. It can't be a key you already use.
2. Run `docker compose up -d`.
3. Sign in with the new key.

The old value stops working. Every other key carries on.

**Lost your key?** The same steps get you back in. Then revoke the lost key under **Keys**. There is no
other way to recover it.

If you remove `MANAGEMENT_KEY` later, that key keeps working as an ordinary host key until you revoke it.
An older `.env` may use `BOOTSTRAP_KEY`: rename it to `MANAGEMENT_KEY` and keep the value.

## The encryption key

This protects the secrets Cargo Pants stores, such as app variables and mail passwords. It is made on the
first start and saved as `data/platform.key`.

- **Copy it to your password manager now.** Without it, a backup of your data won't start.
- **Keep it apart from your backups.** Someone who takes a backup then can't read those secrets.
- **Never change it.** A different key can't open existing data, and Cargo Pants refuses to start.

To supply your own instead of using the file, set `ENCRYPTION_KEY` in `.env` before the first start and
keep it there. It must be 32 random bytes in base64url:

```sh
openssl rand -base64 32 | tr '+/' '-_' | tr -d '='
```

If Cargo Pants says the key is missing or wrong, put the original back. Don't delete `platform.key` or
make a new one. Nothing has been changed, so the right key fixes it.

## Keep keys safe

- Keep them in `.env` with `chmod 600 .env`, not in `compose.yaml` or Git.
- Don't paste the output of `docker compose config` anywhere: it shows them.
- Always use HTTPS in front, or keys cross the network in plain text.

## PocketBase accounts

These are separate from keys. An app's **Users** tab manages its users and superusers. Opening it wakes
the app. A generated password is shown once.

**Open PocketBase Admin** signs you in with an account Cargo Pants manages, so you don't need to create
one. Signing out of Cargo Pants doesn't always end a PocketBase session: use **Revoke tokens** on the
account to do that.
