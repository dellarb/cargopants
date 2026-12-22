<p align="center"><img src="docs/brand/marketing/readme-banner.svg" alt="Cargo Pants: a pocket for every app"></p>

# Cargo Pants

**Self-hosted PocketBase: run multiple stock PocketBase apps on one server with one Docker container.**
Each app gets its own hostname, data directory and isolated PocketBase process.
Use the dashboard or REST API to deploy releases, manage access and restore backups.

## Quick start

Start in a fresh checkout on [Linux AMD64](docs/production.md#prerequisites)
with Docker, Compose 2.24+ and OpenSSL. For local browser access, add
`127.0.0.1 manage.example.test notes.manage.example.test` to `/etc/hosts`.

```sh
docker compose build
(umask 077
 echo "MANAGEMENT_HOST=manage.example.test" > .env
 echo "MANAGEMENT_KEY=$(openssl rand -hex 32)" >> .env
 echo "COOKIE_SECURE=false" >> .env)
docker compose up -d
```

Open [the dashboard](http://manage.example.test:8080/) and sign in with the
management key on the second line of `.env` (copy only the value).
Choose **Apps → New app** to create `notes`, then [deploy the sample app](examples/README.md#deploy-from-the-dashboard).

[Compose](compose.yaml) builds the local `cargopants:runtime` image and mounts
`./data` at `/data`. Keep both `./data` and the private `.env` across restarts.

**Local HTTP only.** The gateway listens on `127.0.0.1:8080` on the host and
routes by hostname. For remote access, use the [production setup](docs/production.md#install)
with [HTTPS and DNS](docs/reverse-proxy.md) and leave secure cookies enabled.

## Documentation

- [Host and app keys](docs/credentials.md) · [Permissions](docs/permissions.md)
- [Agent guide](contract/SKILL.md) · [OpenAPI](contract/openapi.yaml) · [GitHub Actions](examples/github-actions/README.md)
- [All documentation](docs/README.md) · [Changelog](CHANGELOG.md) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md)

## Licence

[AGPL-3.0-only](LICENSE) · [Third-party licences and notices](THIRD_PARTY_NOTICES.md)
