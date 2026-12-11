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

Run the full required suite through the layered runner, which writes all
detail to a per-run folder and prints only a short summary:

```sh
scripts/test.sh                       # fmt, clippy, rust tests, contract, e2e
scripts/test.sh --suite rust <filter> # one suite; filter passed verbatim
scripts/test.sh --suite rust --exact <name>
scripts/test.sh --suite e2e <group>   # groups: launcher gateway platform releases phase3
scripts/test.sh --last                # reprint newest summary (no run)
scripts/test.sh --full <test-id>      # one test's detail log (or <suite>:<test-id>)
scripts/test.sh --prune --keep N      # keep only the newest N runs
```

Each run lands in `build/test-logs/run-<id>/` (gitignored, newest linked as
`build/test-logs/latest`): `summary.txt` (the stdout summary),
`failures.txt` (every failure with `file:line`), `detail/<suite>/<test>.log`
per test, `raw.log` (complete engine output), `tests.txt`, `meta.txt` and
an append-only `history.tsv`. Never re-run to see more — read
`failures.txt` first. A full run goes in two phases: the cargo lane
(fmt, clippy, rust) runs alone first — the Rust suite has wall-clock-
sensitive tests that must not compete with container CPU — then contract
and the e2e groups run concurrently (each e2e group in its own container,
concurrency detected from the host or set with `TEST_E2E_JOBS`; see
[`docs/handoffs/test-performance.md`](docs/handoffs/test-performance.md)).
Set `TEST_PARALLEL=0` for the previous fully-sequential behaviour. Each
suite is bounded by `TEST_TIMEOUT` seconds (default 1800); e2e also
inherits `e2e.sh`'s container limits. The individual wrappers remain the
entry points CI calls:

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
