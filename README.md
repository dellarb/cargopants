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

## What's in the pockets

- **Safe deploys.** Every release is kept. One that won't start is swapped for the last one that did.
- **Keys for agents.** A key opens only the apps you pick, and only for what you allow.
- **Backups that travel.** One file holds an app's code, data and settings. Restore it here or on
  another host.
- **Stock PocketBase.** Your app needs no special code, and each one keeps its own version.

Everything lives in `./data`. Move that folder and `compose.yaml` to another host, and your apps go too.

## Docs

[Install](docs/install.md) · [Deploy](docs/deploy.md) · [Back up and upgrade](docs/backup-and-upgrade.md) ·
[Troubleshooting](docs/troubleshooting.md) · [Reference](docs/README.md)

[Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Changelog](CHANGELOG.md)

Licensed under [AGPL-3.0-only](LICENSE), with [third-party notices](THIRD_PARTY_NOTICES.md).
