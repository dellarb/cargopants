# Security policy

## Reporting a vulnerability

Please don't open a public issue for security problems.

Report them privately through GitHub instead: go to the repository's **Security** tab and choose **Report a vulnerability**, or open
<https://github.com/dellarb/cargopants/security/advisories/new>.

Include:

- what an attacker can do, and what they need first (network access, a host key, an app key, a hosted app's own login, …)
- steps or a request sequence that reproduces it
- the version or commit you tested (`gateway --version` in the container) and the isolation mode (`ISOLATION` in the operator env file)

You should get a reply within a week. Once a fix is released, the advisory will be published with credit to you, unless you'd rather stay anonymous.

## Supported versions

The platform is pre-1.0. Fixes go into the latest release only.

## What to keep in mind

The platform is for one operator who chooses every app, but it treats each app
as untrusted because its code may be buggy or taken over (the full
[trust model](docs/internals/threat-model.md#trust-model)). So isolation problems count as
security problems: escapes from an app's own user, read or write access to another
app's data, the platform database or the operator credentials, and egress to
addresses that the app's policy refuses. So do problems with the management
API, keys and sessions, hostnames and routing, backup and restore handling,
and the management dashboard.

The threat model, the isolation modes and their fallbacks are in
[`docs/internals/threat-model.md`](docs/internals/threat-model.md) and
[`docs/reference/production.md`](docs/reference/production.md). The isolation mode is part of
the report: `auto` on a host without Landlock serves with the base controls
(per-app UID/GID, seccomp, no capabilities), `strict` refuses to start
without Landlock.
