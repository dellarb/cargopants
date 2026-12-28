# Documentation

## Start here

1. [Install on a server](install.md), or [try it on your own machine](../README.md#quick-start)
2. [Choose your addresses](addresses.md): `app1.cargo.mydomain.com` or `app1.mydomain.com`
3. [Deploy an app](deploy.md)
4. [Set up backups](backups.md)

## Find a page

| I want to | Read |
| --- | --- |
| Change what addresses my apps get | [Addresses](addresses.md) |
| Set up Caddy, Nginx Proxy Manager or Cloudflare | [HTTPS proxy](proxy.md) |
| Look up a setting | [Settings](settings.md) |
| Deploy from a terminal | [CLI](cli.md) |
| Give an agent or script access | [Keys](keys.md) |
| Back up, restore or move to another server | [Backups](backups.md) |
| Get alerts, read logs or send email from apps | [Alerts, logs and email](monitoring.md) |
| Upgrade Cargo Pants or an app's PocketBase | [Upgrade](upgrade.md) |
| Size a server, or see what apps can't do | [Limits](limits.md) |
| Run my own PocketBase Go app | [Custom Go apps](../examples/custom-runtime/README.md) |
| Deploy from GitHub Actions | [GitHub Actions](../examples/github-actions/README.md) |
| Fix something | [Troubleshooting](troubleshooting.md) |

Your server also serves its API description at `/openapi.json` and a guide for coding agents at
`/SKILL.md`, both on the dashboard's address.

## How it's built

For contributors and security reviewers: [specification](internals/v1-spec.md),
[isolation](internals/isolation.md), [threat model](internals/threat-model.md),
[API permissions](internals/permissions.md), [app lifecycle](internals/state-machine.md),
[names in the code](internals/naming.md), [PocketBase versions](internals/pocketbase-versions/README.md),
[decisions](internals/contract-decisions.md), [older decisions](internals/decision-archive.md) and
[brand assets](brand/README.md).
