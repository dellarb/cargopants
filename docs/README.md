# Documentation

Start here:

1. [Install](install.md): a server, real names and HTTPS
2. [Deploy](deploy.md): from the [CLI](cli.md), dashboard, an agent or CI
3. [Back up and upgrade](backup-and-upgrade.md)
4. [Troubleshooting](troubleshooting.md)

## Reference

| Page | Look here for |
| --- | --- |
| [Production](reference/production.md) | Limits, whole-host backup, upgrade notes, PocketBase versions |
| [Reverse proxy](reference/reverse-proxy.md) | Wildcards, Caddy, Nginx Proxy Manager, a private dashboard |
| [Credentials](reference/credentials.md) | Keys, encryption, rotation and recovery |
| [Backups](reference/backups.md) | Local ZIPs, Restic, schedules, fresh-host recovery |
| [Operations](reference/operations.md) | Isolation, sizing, health, logs, alerts and host mail |
| [Permissions](reference/permissions.md) | What each kind of key can call |
| [Configuration names](reference/naming.md) | Every environment variable |
| [PocketBase versions](reference/pocketbase-versions/README.md) | Supported versions and test evidence |

For agents and scripts, a running host serves its [agent guide](../contract/SKILL.md) at `/SKILL.md`
and its [API contract](../contract/openapi.yaml) at `/openapi.json`.

## Internals

For contributors: the [specification](internals/v1-spec.md), [app lifecycle](internals/state-machine.md),
[threat model](internals/threat-model.md), [decisions](internals/contract-decisions.md) and their
[archive](internals/decision-archive.md), and the [brand assets](brand/README.md).
