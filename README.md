<p align="center"><img src="docs/brand/marketing/readme-banner.svg" alt="Cargo Pants: a pocket for every app"></p>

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

2. **Create a `compose.yaml`.** `MANAGEMENT_HOST` is the hostname you'll open the
   dashboard on; `MANAGEMENT_KEY` is your sign-in key.

   ```yaml
   services:
     platform:
       image: ghcr.io/dellarb/cargopants:v0.1.0-rc.1
       user: "0:0"
       cap_drop: [ALL]
       cap_add: [CHOWN, DAC_OVERRIDE, FOWNER, KILL, SETGID, SETPCAP, SETUID]
       security_opt: [no-new-privileges:true]
       ports:
         - "127.0.0.1:8080:8080"
       volumes:
         - ./data:/data
       environment:
         MANAGEMENT_HOST: manage.example.com
         MANAGEMENT_KEY: change-me-to-a-long-random-secret
         COOKIE_SECURE: "false"
       restart: unless-stopped
   ```

3. **Start Cargo Pants:**

   ```sh
   docker compose up -d
   ```

   Then add `127.0.0.1 manage.example.com` to `/etc/hosts` and open
   `http://manage.example.com:8080/`. Sign in with the management key and choose
   **Apps → New app** to create `notes`, then
   [deploy the sample app](examples/README.md#deploy-from-the-dashboard).

The image is published for `linux/amd64` and `linux/arm64` as the exact tag
only; there is no `latest`. The [Compose file](compose.yaml) adds memory, CPU,
log and health-check limits for a real install — start from it for anything
beyond a trial. `COOKIE_SECURE: "false"` is for plain-HTTP local use only; on a
server, put an HTTPS [reverse proxy](docs/reverse-proxy.md) in front of
`127.0.0.1:8080` and drop that line.

Keep `./data` and your `compose.yaml` across restarts: the data directory holds
every app and the encryption key.

## Build from source

From a fresh checkout on Linux AMD64 with Docker, Compose 2.24+ and OpenSSL:

```sh
docker compose build
(umask 077
 echo "MANAGEMENT_HOST=manage.example.test" > .env
 echo "MANAGEMENT_KEY=$(openssl rand -hex 32)" >> .env
 echo "COOKIE_SECURE=false" >> .env)
docker compose up -d
```

[Compose](compose.yaml) builds the local `cargopants:runtime` image; set
`PLATFORM_IMAGE` in `.env` to run a published image instead. For a server with
DNS and HTTPS, use the [production guide](docs/production.md#install).

## Documentation

- [Host and app keys](docs/credentials.md) · [Permissions](docs/permissions.md)
- [Agent guide](contract/SKILL.md) · [OpenAPI](contract/openapi.yaml) · [GitHub Actions](examples/github-actions/README.md)
- [All documentation](docs/README.md) · [Changelog](CHANGELOG.md) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md)

## Licence

[AGPL-3.0-only](LICENSE) · [Third-party licences and notices](THIRD_PARTY_NOTICES.md)
