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
      BASE_DOMAIN: 192-168-1-20.sslip.io
    volumes:
      - ./data:/data
```

Replace `192-168-1-20` with your server's IP address, dots as dashes. `BASE_DOMAIN` takes the hostname only, no `http://` or port. Then start it:

```sh
docker compose up -d
```

Open http://cargopants.192-168-1-20.sslip.io:8080, paste your `MANAGEMENT_KEY` and click **Try the sample** or **Connect an agent** and hand the prompt to your favorite coding harness with a description of your app. Apps are then at addresses like http://app1.192-168-1-20.sslip.io:8080.

That is for testing on a trusted LAN only: plain HTTP, and [sslip.io](https://sslip.io) is a free wildcard DNS service that needs no account or setup. Some routers block private IP addresses in public DNS answers; if the name doesn't open, run a wildcard DNS server on your LAN instead. On the same machine, http://cargopants.localhost:8080 still works without `BASE_DOMAIN`.

Cargo Pants uses subdomains to separate apps from the management interface. For regular use, set `BASE_DOMAIN=mydomain.com` behind an HTTPS reverse proxy, as in [install it with HTTPS](docs/install.md). Apps are then at `app1.mydomain.com` with the management interface and api at cargopants.mydomain.com, one wildcard certificate covers them all, and any app can have [its own domain](docs/addresses.md).

<p align="center"><img src="docs/brand/marketing/cargopants-terminal.gif" width="860" alt="Simulated time-lapse of a coding agent deploying a room booking app to Cargo Pants, followed by a confirmed booking"></p>

## Deploy from your terminal

Linux and macOS:

```sh
curl -fsSL https://github.com/dellarb/cargopants/releases/latest/download/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://github.com/dellarb/cargopants/releases/latest/download/install.ps1 | iex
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
