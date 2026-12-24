# Documentation

Start with the [local Compose quick start](../README.md#quick-start), then
[deploy the sample app](../examples/README.md#deploy-from-the-dashboard).

## Run a host

| Guide | What you'll find |
| --- | --- |
| [Production guide](production.md) | Install, limits, host backup, upgrade and rollback |
| [Operations reference](operations.md) | Isolation, the data directory, sizing, health, logs and host mail |
| [Reverse proxy](reverse-proxy.md) | Wildcard DNS, HTTPS, Caddy, Nginx Proxy Manager and a private management listener |
| [Credentials](credentials.md) | Host and app keys, encryption, rotation and recovery |
| [Backups](backups.md) | Local ZIP, [Remote Restic](backups.md#remote-restic-d106), scheduling, downloads and [fresh-host recovery](backups.md#recover-an-app-on-a-fresh-host) |
| [Threat model](threat-model.md) | What separates apps and what they share |
| [Configuration names](naming.md) | Environment variables and naming defaults |
| [Brand assets](brand/README.md) | Logos, icons, favicons and theme tokens |
| [PocketBase versions](pocketbase-versions/README.md) | Supported runtimes, test evidence and checksum history |

## Deploy and automate

- [Examples](../examples/README.md) cover the dashboard, curl and GitHub Actions.
- The [agent guide](../contract/SKILL.md) and [OpenAPI contract](../contract/openapi.yaml)
  are available on the management host at `/SKILL.md` and `/openapi.json`.
- The [permission matrix](permissions.md) lists the access each operation needs.
  The [app lifecycle](state-machine.md) explains when workers start, stop and recover.

## Project reference

The [V1 specification](v1-spec.md) defines the scope and takes precedence.
[Contract decisions](contract-decisions.md) give the current rule for each behaviour; replaced ones are in the [archive](decision-archive.md).

[Changelog](../CHANGELOG.md) · [Contributing](../CONTRIBUTING.md) ·
[Security reports](../SECURITY.md) · [Licence](../LICENSE) ·
[Third-party notices](../THIRD_PARTY_NOTICES.md)
