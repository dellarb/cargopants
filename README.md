<p align="center"><img src="docs/brand/marketing/readme-banner.svg" alt="Cargo Pants: a pocket for every app"></p>

<p align="center">
  <img src="https://img.shields.io/badge/status-in%20development-orange.svg" alt="In development">
</p>

# Cargo Pants

**One container. A pocket for every app.**

Stop running a Docker stack for every small app. Cargo Pants hosts all your
[PocketBase](https://pocketbase.io) apps in one container, each with its own address, data and
sandbox. Drop in your files, or hand an agent a key and let it deploy.

<p align="center"><img src="docs/brand/marketing/first-run.gif" width="720" alt="Signing in, clicking Try the sample and opening the live app"></p>

## Quick start

You need Docker on Linux. Save this as `compose.yaml` in an empty folder:

```yaml
services:
  cargopants:
    image: ghcr.io/dellarb/cargopants:latest
    ports:
      - "8080:8080"
    volumes:
      - ./data:/data
```

Start it, and find your sign-in key in the log:

```sh
docker compose up -d
docker compose logs
```

Open **http://manage.localhost:8080**, paste the key and click **Try the sample**. That's it.

> **Docker on another machine?** Run `ssh -L 8080:localhost:8080 you@server` on your computer, then
> open the same address.

Ready for real names and HTTPS? See [Install on a server](docs/install.md).

## Deploy from your terminal

Install the command-line client. You need no Rust, Docker or source checkout.

Linux and macOS:

```sh
curl -fsSL https://github.com/dellarb/cargopants/releases/download/cli-v0.1.0/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://github.com/dellarb/cargopants/releases/download/cli-v0.1.0/install.ps1 | iex
```

Then, in your PocketBase project folder:

```sh
cargopants deploy
```

It asks for your server address and an app key. [Command-line guide](docs/cli.md), including
installing while the repository is private.

## What's in the pockets

- **Safe deploys.** Every release is kept. One that won't start is swapped for the last one that did.
- **Keys for agents.** A key opens only the apps you pick, and only for what you allow.
- **Backups that travel.** One file holds an app's code, data and settings. Restore it here or on
  another host.
- **Stock PocketBase.** Your app needs no special code, and each one keeps its own version.

Everything lives in `./data`. Move that folder and `compose.yaml` to another host, and your apps go too.

## Host keys and app keys

A **host key** is you: it reaches the whole platform. An **app key** is for an agent or
script: it reaches only the apps you give it, and on each one only the switches you turn on.

| What it can do | Host key | App key |
| --- | --- | --- |
| Create and delete apps | any app, any time | create apps (optional, capped) or delete apps already in its set |
| Upload a release bundle | ✓ | with **Upload code** on that app |
| Download an app's code, current or earlier versions | ✓ | with **Upload code** or **Deploy & manage** on that app |
| Put a release live, roll back, delete an inactive one | ✓ | with **Deploy & manage** on that app |
| Stop, start, restart, enable or disable an app | ✓ | with **Deploy & manage** on that app |
| Set ordinary variables and secrets | ✓ | with **Deploy & manage** on that app |
| Read variables | ✓ (secrets stay hidden everywhere) | with **Deploy & manage**; secrets stay hidden |
| Change `PLATFORM_*` settings (mode, timeouts, limits, egress, …) | ✓ | – |
| Read and clear an app's logs | ✓ | with **Deploy & manage** on that app |
| Add, remove or make primary a custom hostname | any name | external names only, with **Deploy & manage** on that app |
| Change the app base domain or host settings | ✓ | – |
| Read, add, edit and delete records in ordinary collections | ✓ | with **Data access** on that app (bypasses app rules) |
| Users, superusers, settings and accounts (PocketBase admin) | ✓ | – |
| Backups, restores and import | ✓ | import a new app only (optional create duty) |
| PocketBase runtime upgrades | ✓ | with **Deploy & manage** on that app |
| Issue, edit, rotate or revoke keys | ✓ | – |

An app key starts with every switch off. When you make one, pick the apps it reaches and
its switches on each: upload, deploy, data access. A key made with the optional create duty
gets Upload code and Deploy & manage on the apps it creates. Nothing adds up across apps, and
an app outside the key's list looks missing to it. See the full
[permission matrix](docs/reference/permissions.md).

## Docs

[Install](docs/install.md) · [Deploy](docs/deploy.md) · [Back up and upgrade](docs/backup-and-upgrade.md) ·
[Troubleshooting](docs/troubleshooting.md) · [Reference](docs/README.md)

[Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Changelog](CHANGELOG.md)

Licensed under [AGPL-3.0-only](LICENSE), with [third-party notices](THIRD_PARTY_NOTICES.md).
