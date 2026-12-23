<p align="center"><img src="docs/brand/marketing/readme-banner.svg" alt="Cargo Pants: a pocket for every app"></p>

<p align="center">
  <img src="https://img.shields.io/badge/status-in%20development-orange.svg" alt="In development">
</p>

# Cargo Pants

**Self-hosted PocketBase: run multiple stock PocketBase apps on one server with one Docker container.**
Each app gets its own hostname, data directory and isolated PocketBase process.
Use the dashboard or REST API to deploy releases, manage access and restore backups.

## Quick start

Needs [Linux AMD64 or ARM64](docs/production.md#prerequisites) with Docker and
Compose 2.24+.

1. **Prepare a directory:**

   ```sh
   mkdir cargopants && cd cargopants
   ```

2. **Create a `compose.yaml`:**

   ```yaml
   services:
     platform:
       image: ghcr.io/dellarb/cargopants:latest
       ports:
         - "8080:8080"
       volumes:
         - ./data:/data
       environment:
         MANAGEMENT_HOST: manage.example.com
         MANAGEMENT_KEY: change-me-to-a-long-random-secret
   ```

   `MANAGEMENT_HOST` is the hostname you open the dashboard on, and
   `MANAGEMENT_KEY` is the sign-in key. This trial runs plain HTTP, which is
   the default.

3. **Start Cargo Pants:**

   ```sh
   docker compose up -d
   ```

   Then add `127.0.0.1 manage.example.com` to `/etc/hosts` and open
   `http://manage.example.com:8080/`. Sign in with the management key and choose
   **Apps → New app** to create `notes`, then
   [deploy the sample app](examples/README.md#deploy-from-the-dashboard).

The image is published for `linux/amd64` and `linux/arm64` as `latest` (the
newest release).

Keep `./data` and your `compose.yaml` across restarts: the data directory holds
every app and the encryption key.

## Hardened install

For a server, copy the repository's [Compose file](compose.yaml) instead of the
snippet above. It is the same service with the production settings already in
place: the port on `127.0.0.1` only, memory, CPU, log and health-check limits,
a read-only root filesystem with the dropped capabilities, and
`COOKIE_SECURE: "true"` so the dashboard session cookie is Secure-only.

```sh
mkdir -p /srv/platform && cd /srv/platform
cp /path/to/checkout/compose.yaml .
(umask 077
 echo "PLATFORM_IMAGE=ghcr.io/dellarb/cargopants:latest" > .env
 echo "MANAGEMENT_HOST=manage.example.com" >> .env
 echo "MANAGEMENT_KEY=$(openssl rand -hex 32)" >> .env)
docker compose pull
docker compose up -d --wait
```

Then put an HTTPS [reverse proxy](docs/reverse-proxy.md) in front of
`127.0.0.1:8080` and open `https://manage.example.com`. The
[production guide](docs/production.md#install) covers the rest: backups,
upgrades and rollback.

## Build from source

From a fresh checkout on Linux AMD64 with Docker, Compose 2.24+ and OpenSSL:

```sh
docker compose build
(umask 077
 echo "MANAGEMENT_HOST=manage.example.test" > .env
 echo "MANAGEMENT_KEY=$(openssl rand -hex 32)" >> .env)
docker compose up -d
```

[Compose](compose.yaml) builds the local `cargopants:runtime` image and already
sets `COOKIE_SECURE=true`; set `PLATFORM_IMAGE` in `.env` to run a published
image instead. For a server with DNS and HTTPS, use the
[production guide](docs/production.md#install).

## Documentation

- [Host and app keys](docs/credentials.md) · [Permissions](docs/permissions.md)
- [Agent guide](contract/SKILL.md) · [OpenAPI](contract/openapi.yaml) · [GitHub Actions](examples/github-actions/README.md)
- [All documentation](docs/README.md) · [Changelog](CHANGELOG.md) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md)

## Licence

[AGPL-3.0-only](LICENSE) · [Third-party licences and notices](THIRD_PARTY_NOTICES.md)
