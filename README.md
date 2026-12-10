# PocketBase hosting platform (working title)

Self-hosted, agent-first hosting platform for **stock PocketBase** apps: one
container, one `./data` bind mount, a Rust gateway that routes by hostname
and supervises one sandboxed native PocketBase worker per active app.

**Status: Phase 2.** The management API provisions apps, manages keys,
app variables and host settings, accepts immutable release ZIPs and
activates them with a single code-only revert on failure. Logs, lifecycle
controls and the dashboard arrive in later phases.

| What | Where |
| --- | --- |
| Doc index | [`docs/README.md`](docs/README.md) |
| Functional spec | [`docs/v1-spec.md`](docs/v1-spec.md) |
| Phase plan | [`docs/v1-phases.md`](docs/v1-phases.md) |
| Latest gate handoff | [`docs/handoffs/phase-2.md`](docs/handoffs/phase-2.md) |
| API contract (source) | [`contract/openapi.yaml`](contract/openapi.yaml) |
| Agent guide (`/SKILL.md`) | [`contract/SKILL.md`](contract/SKILL.md) |
| Agent rules | [`AGENTS.md`](AGENTS.md) |

## Local Compose bootstrap

On a Linux host with Docker Compose and Landlock ABI 6 or later, run these
commands from a fresh checkout. The data directory is owned by the container
UID and the management hostname is selected by the HTTP `Host` header.

```sh
scripts/fetch-pocketbase.sh
sudo install -d -m 0700 -o 10001 -g 10001 ./data
docker compose build
prefix=$(docker compose run --rm --no-deps --entrypoint /usr/local/bin/gateway platform names \
  | sed -n 's/^ENV_PREFIX=//p')
(umask 077
  printf '%s_MANAGEMENT_HOST=manage.example.test\n%s_BOOTSTRAP_KEY=%s\n' \
    "$prefix" "$prefix" "$(openssl rand -hex 32)" > .env)
docker compose up -d
curl -fsS -H 'Host: manage.example.test' http://127.0.0.1:8080/api/v1/info
```

Save the bootstrap key in your credential store. After first boot, remove
its entry from `.env` and recreate the container. Compose publishes the
listener to loopback for local testing. Use a TLS-terminating reverse proxy
when exposing it to other machines.

## Checks

```sh
scripts/check.sh
scripts/cargo.sh fmt --check
scripts/cargo.sh clippy --locked --all-targets -- -D warnings
scripts/cargo.sh test --locked
scripts/e2e.sh
python3 scripts/contract_checks.py render   # after editing openapi.yaml
```

The product name is a placeholder; see [`docs/naming.md`](docs/naming.md).
Native AMD64 is the supported V1 target. [Phase 9](docs/v1-phases.md#phase-9--optional-arm64-add-on)
tracks optional ARM64 support.
