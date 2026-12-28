<p align="center"><img src="docs/brand/marketing/readme-banner.png" alt="Cargo Pants hosts multiple PocketBase apps in one Docker container. A coding agent deploys a bookings app."></p>

<p align="center">
  <img src="https://img.shields.io/badge/status-in%20development-orange.svg" alt="In development">
</p>

# Cargo Pants

**One container. A pocket for every app.**

Stop running a Docker stack for every small app. Cargo Pants hosts all your
[PocketBase](https://pocketbase.io) apps in one container, each with its own address, data and
sandbox. Drop in your files, or hand an agent a key and let it deploy.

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
Start it and save the sign-in key printed once in the log.

```sh
docker compose up -d
```

Open http://[yourhost]:8080, paste the key and click **Try the sample** or **Connect an agent** and hand the prompt to your favorite coding harness with a description of your app.

Ready for real names and HTTPS? See [Install on a server](docs/install.md).

<p align="center"><img src="docs/brand/marketing/cargopants-terminal.gif" width="860" alt="Simulated time-lapse of a coding agent deploying a room booking app to Cargo Pants, followed by a confirmed booking"></p>

## Deploy from your terminal

[Install the CLI](docs/cli.md) on Linux, macOS or Windows. In your PocketBase project, run

```sh
cargopants deploy
```

The first deploy asks for your server, app key and app.

## Share access

Keep your host key private. Give each agent an [app key](docs/reference/credentials.md)
with only the [permissions](docs/reference/permissions.md) it needs. Deployed code can access app data.

## Docs

[Install](docs/install.md) · [Deploy](docs/deploy.md) · [Back up and upgrade](docs/backup-and-upgrade.md) ·
[Troubleshooting](docs/troubleshooting.md) · [Reference](docs/README.md)

[Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Changelog](CHANGELOG.md)

Licensed under [AGPL-3.0-only](LICENSE), with [third-party notices](THIRD_PARTY_NOTICES.md).
