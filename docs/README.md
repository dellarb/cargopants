# Documentation

## Get started

1. [Try the sample locally](../README.md#quick-start) or [install a server with HTTPS](install.md).
2. [Deploy your first app](deploy.md) from a folder, ZIP or the [CLI](cli.md).
3. [Back up the app and host](backup-and-upgrade.md) before the next upgrade.

## Work with apps

| Task | Guide |
| --- | --- |
| Deploy, configure variables or roll back | [Dashboard and deployment](deploy.md) |
| Build locally and push from a terminal | [CLI](cli.md) |
| Hand an app to an agent | [Agent setup](deploy.md#with-an-agent) · [Agent guide](../contract/SKILL.md) |
| Automate releases | [GitHub Actions](../examples/github-actions/README.md) · [curl workflow](../examples/curl-workflow.sh) |
| Grant access | [Keys and rotation](reference/credentials.md) · [Permissions by operation](reference/permissions.md) |

## Operate a host

| Task | Guide |
| --- | --- |
| Configure a server | [Production limits](reference/production.md) · [Configuration names](reference/naming.md) |
| Route traffic | [TLS, wildcards, trusted proxies and private management](reference/reverse-proxy.md) |
| Monitor the host | [Isolation, sizing, health, logs, alerts and mail](reference/operations.md) |
| Recover data | [Local archives and Restic](reference/backups.md) · [Whole-host restore](backup-and-upgrade.md#restore-the-whole-host) |
| Upgrade | [Steps](backup-and-upgrade.md#upgrade-cargo-pants) · [Compatibility notes](reference/production.md#upgrade) · [PocketBase versions](reference/pocketbase-versions/README.md) |
| Diagnose a failure | [Troubleshooting](troubleshooting.md) |

## API reference

The management host serves the [API contract](../contract/openapi.yaml) at `/openapi.json`,
the [deployment guide](../contract/SKILL.md) at `/SKILL.md` and the
[agent reference](../contract/SKILL-reference.md) at `/SKILL-reference.md`.

## Internals

Start with the [specification](internals/v1-spec.md), then follow the
[lifecycle](internals/state-machine.md) or [threat model](internals/threat-model.md).
The [decisions](internals/contract-decisions.md) explain current choices.
The [archive](internals/decision-archive.md) preserves earlier designs.
See also [brand assets](brand/README.md) and [contributing](../CONTRIBUTING.md).
