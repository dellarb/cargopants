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
    environment:
      MANAGEMENT_KEY: "<generate one with: openssl rand -hex 32>"
    volumes:
      - ./data:/data
```

```sh
docker compose up -d
```

On the same machine, open http://cargopants.localhost:8080, paste your `MANAGEMENT_KEY` and click **Try the sample** or **Connect an agent** and hand the prompt to your favorite coding harness with a description of your app.

**From your LAN:** open `http://<server IP>:8080`. With no domain configured, app links become temporary addresses such as `http://app1.192-168-1-20.sslip.io:8080`, with nothing to set up. Plain HTTP, trusted networks only; they rely on [sslip.io](https://sslip.io) wildcard DNS, which some routers block ([details](docs/addresses.md#try-it-on-your-lan)).

**For real use:** set `BASE_DOMAIN=apps.example.com` in the Compose environment and point `*.apps.example.com` at an HTTPS reverse proxy, as in [install it with HTTPS](docs/install.md). Apps are then at `app1.apps.example.com`, the dashboard and API at `cargopants.apps.example.com`, and any app can have [its own domain](docs/addresses.md).

<p align="center"><img src="docs/brand/marketing/cargopants-terminal.gif" width="860" alt="Simulated time-lapse of a coding agent deploying a room booking app to Cargo Pants, followed by a confirmed booking"></p>

## Deploy from your terminal

Linux and macOS:

```sh
curl -fsSL https://github.com/dellarb/cargopants/releases/download/v0.1.0-beta.2/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://github.com/dellarb/cargopants/releases/download/v0.1.0-beta.2/install.ps1 | iex
```

In your PocketBase project, run

```sh
cargopants deploy
```

More install options in [the CLI docs](docs/cli.md).

The first deploy asks for your server, app key and app.

## Share access

Keep your host key private. Give each agent an [app key](docs/keys.md) with only the permissions it
needs. Deployed code can access app data.

In the dashboard, **Connect an agent** or **New app → Hand it to an agent** makes such a key and a
prompt to paste. An agent that brings its own token can create one under **Keys**.

## Docs

[Install](docs/install.md) · [Addresses](docs/addresses.md) · [Deploy](docs/deploy.md) ·
[Settings](docs/settings.md) · [Backups](docs/backups.md) · [Troubleshooting](docs/troubleshooting.md) ·
[All docs](docs/README.md)

[Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Changelog](CHANGELOG.md)

Licensed under [AGPL-3.0-only](LICENSE), with [third-party notices](THIRD_PARTY_NOTICES.md).
