# PocketBase hosting platform (working title)

Self-hosted, agent-first hosting platform for **stock PocketBase** apps: one
container, one `./data` bind mount, a Rust gateway that routes by hostname
and supervises one sandboxed native PocketBase worker per active app.

Native AMD64 is the supported target; ARM64 packaging is code-ready but
**ARM64 support is not claimed**. Delegated PocketBase administration is
opt-in — its permission switches default off — and provides no native
dashboard handoff. The management API provisions apps, manages keys, app variables and host settings, accepts immutable release ZIPs and tar archives,
activates them with a single code-only revert on failure, serves bounded
logs and lifecycle controls, and takes, downloads, restores and imports app archives.
A responsive management dashboard is served on the management hostname
(see below) with browser-session sign-in. Host notifications (webhook/
ntfy, Telegram, SMTP; D41) are delivered in the background from sealed
host settings, with a per-app opt-out (`PLATFORM_NOTIFY`).

| What | Where |
| --- | --- |
| Doc index | [`docs/README.md`](docs/README.md) |
| Functional spec | [`docs/v1-spec.md`](docs/v1-spec.md) |
| Release, upgrade notes | [`CHANGELOG.md`](CHANGELOG.md) |
| Reverse proxy (Caddy, NPM, wildcard DNS) | [`docs/reverse-proxy.md`](docs/reverse-proxy.md) |
| Runnable examples | [`examples/`](examples/README.md) (curl workflow, sample release) |
| API contract (source) | [`contract/openapi.yaml`](contract/openapi.yaml) |
| Agent guide (`/SKILL.md`) | [`contract/SKILL.md`](contract/SKILL.md) |

## Local Compose bootstrap

On a Linux host with Docker Compose and seccomp notification support, run these
commands from a fresh checkout. The management hostname is selected by the
HTTP `Host` header. The data directory needs no manual setup: on
`docker compose up` the gateway binary itself initializes a missing or
empty `./data` to the container UID/GID (`10001:10001`, mode `0711`)
during an early bootstrap — before any listener binds — then drops to
that user with five supervisor capabilities. Workers run as separate
app users. Before upgrading, back up the stopped data tree and review
the schema and ownership migration in
[`docs/production.md`](docs/production.md).

```sh
scripts/fetch-pocketbase.sh
scripts/fetch-pdfium.sh
scripts/fetch-office-oxide.sh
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
when exposing it to other machines; an ordinary proxy that forwards the
original `Host` to the normal HTTP listener needs no platform setting, for
the API or the dashboard.

For a long-running host, use the production example instead: it keeps the
same single container and data directory, and adds an `unless-stopped`
restart policy, a dependency-free healthcheck, bounded Docker logs,
conservative memory/CPU/PID limits and architecture and data-directory
checks in a quickstart script. See [`docs/production.md`](docs/production.md)
(`compose.production.yaml`, `scripts/quickstart-production.sh`).

## Optional private management listener

By default, hosted apps and the management API/dashboard share port 8080,
with routing by hostname. For public-facing deployments, you can separate
management traffic at the listener level. Add to the container's env file:

```dotenv
<ENV>_MANAGEMENT_LISTEN=0.0.0.0:8081
```

Keep the existing application listener and publish the management port only
to host loopback (uncomment the optional mapping in the Compose file).
Route the management hostname to port 8081 through a private HTTPS reverse
proxy accessible only over your LAN or VPN; route hosted app hostnames to
port 8080. In this mode the application listener never serves the management
API or dashboard, and the management listener refuses app hostnames.
The production healthcheck automatically follows the management listener.
See [separate management listener](docs/reverse-proxy.md#optional-separate-management-listener)
for the network configuration and verification steps.

## Management dashboard

Open the management URL root (`/`) in a browser — the same dedicated
management hostname/port that serves the API, never an app hostname — and
sign in with a **host key**. App keys are refused by the dashboard (they
can still use the API directly for their app).

- **Sign-in:** the host key is exchanged once for a browser session (D10):
  an `HttpOnly; SameSite=Strict` cookie, `Secure` and `__Host-` named by
  default, valid at most 8 hours and ended after 30 idle minutes, on
  sign-out, or when its key is revoked or expires. The key is not kept;
  nothing credential-like is saved in browser storage, sent in a URL, or
  logged; a page reload resumes a live session. Changes made with the
  cookie carry a CSRF token; scripts keep using bearer keys unchanged.
- **Apps:** live status and resources; provision an empty app with its
  initial superuser; upload release ZIPs or tar archives, activate (with the 58 s timeout
  polled via `GET /active`), delete inactive releases; start, stop and
  restart; and an "Open PocketBase Admin" shortcut to the app's stock
  admin when its policy allows it.
- **Variables & settings:** atomic bulk edits with secrets masked
  (write-only — a secret is shown as bullets and must be re-entered to
  change), plus the `PLATFORM_*` settings with reset-to-default.
- **Logs:** filtered, paged browsing and clearing.
- **Backups:** a host Backups page for scheduled backups (a calendar editor, apps
  selector, contents and a count per app), the deploy backup policy and one
  history of every app's archives. Each app page keeps Create backup, Import as a
  new app and its own history with Download, Restore, Notes and Delete. Archives are
  plain ZIPs.
- **Danger zone:** permanent deletion requires typing the exact app ID
  and confirming in a separate dialog.
- **Hostnames:** the generated name, custom names, add/remove and Make primary,
  on the Settings tab with the primary public URL shown beside them.
- **Host & Keys pages:** app base, worker cap, storage floor and log
  bounds; live status with each limit's true enforcement kind; key
  create (token shown once) and revoke.
- **Notifications:** event subscriptions plus webhook/ntfy, Telegram and
  SMTP settings (credentials masked and write-only, stored sealed) with
  per-channel test buttons.

For local Compose testing the management hostname must resolve to the
listener (for example a `127.0.0.1 manage.example.test` hosts entry); in
real deployments your proxy/DNS already does this. Do not expose the
plain-HTTP listener directly: put it behind TLS termination as for the
API. An ordinary HTTPS reverse proxy that forwards the original `Host`
works with the defaults — no cookie, proxy or forwarding setting is needed
(the `Secure` cookie is on by default; `<ENV>_TRUSTED_PROXIES` is only needed
when clients must be told apart behind the proxy, for the optional per-app
admin-UI IP allow-list and for what an app's PocketBase sees as its client).
`<ENV>_COOKIE_SECURE=false`
is for plain-HTTP local testing only and is logged as a warning when set.

## Checks

Run the required suite through the layered runner, which writes all
detail to a per-run folder and prints only a short summary. Run only
the suites the change touches: the full `scripts/test.sh` is for a release
or a blast-radius change (startup, isolation, naming, config, DB
migrations, Dockerfile, compose, shared harnesses), not routine edits.

```sh
scripts/test.sh                       # full gate: fmt, clippy, rust tests, contract, e2e (releases / blast-radius only)
scripts/test.sh --suite rust <filter> # one suite; filter passed verbatim
scripts/test.sh --suite rust --exact <name>
scripts/test.sh --suite e2e <group>   # groups: launcher gateway platform releases phase3 phase4 phase5 dashboard notifications phase10 clientaddress stockcompat hostnames backups (a full run fans phase4 out as its shards; see tests/e2e/run.py)
scripts/test.sh --last                # reprint newest summary (no run)
scripts/test.sh --full <test-id>      # one test's detail log (or <suite>:<test-id>)
scripts/test-ui.sh                    # dashboard client unit tests (mock; needs node)
scripts/test.sh --prune --keep N      # keep only the newest N runs
tests/runner/harness.sh               # offline check of the runner/parser (no suite runs)
```

Each run lands in `build/test-logs/run-<id>/` (gitignored, newest linked as
`build/test-logs/latest`): `summary.txt` (the stdout summary),
`failures.txt` (every failure with `file:line`), `detail/<suite>/<test>.log`
per test, `raw.log` (complete engine output), `tests.txt`, `meta.txt` and
an append-only `history.tsv`. Never re-run to see more — read
`failures.txt` first, then `--full <test-id>` for one test's log or `--last`
for the newest summary. A full run overlaps three lanes: the e2e lane
builds the test image once and then runs each group in its own container,
the contract lane runs alongside, and the cargo lane (fmt, clippy, rust,
serial inside the lane because they share the target dir) starts once the
image build finishes so a cold compile never competes with container CPU.
The cargo lane is capped to the cores the e2e fan-out leaves over; e2e
concurrency is detected from the host or set with `TEST_E2E_JOBS`, and
`TEST_CARGO_JOBS` caps the lane. Set `TEST_PARALLEL=0` for the previous
fully-sequential behaviour. Each suite is bounded by `TEST_TIMEOUT`
seconds (default 1800); e2e also inherits `e2e.sh`'s container limits.
The e2e image build uses persistent BuildKit cache mounts for the crate
registry and Cargo target directory (keyed by `TARGETARCH`): a fresh
builder pays one full cold compile, later source-only changes reuse the
cache — clear a suspected stale cache with `docker builder prune`.
Per-test e2e wall times are recorded in each test's JSON report and filed
in `tests.txt`'s fourth column; rust and contract entries show `-`
because stable libtest and plain unittest report no per-test times.

The parser is checked offline, without running any suite, by
`tests/runner/harness.sh`: it copies the runner, swaps only its execution
step for a fixture in `tests/runner/fixtures/` (clean run, mid-run
failure, runner death, count drift, a killed suite) and asserts the files
above. Run it after changing `scripts/test.sh` or `scripts/test_report.py`;
a parser defect there is a false pass in the real suite. The individual
wrappers remain the entry points CI calls:

```sh
scripts/check.sh
scripts/cargo.sh fmt --check
scripts/cargo.sh clippy --locked --all-targets -- -D warnings
scripts/cargo.sh test --locked
scripts/e2e.sh
python3 scripts/contract_checks.py render   # after editing openapi.yaml
scripts/browser-test.sh               # real-Chromium dashboard run (plain-HTTP, stock HTTPS-proxy and trusted-proxy client-IP lanes) vs local gateway containers (needs node + Docker; screenshots to build/browser-evidence/)
scripts/evidence/phase10-compose-uat.sh   # disposable release Compose UAT (direct plain HTTP, no proxy); saves build/evidence/compose-uat-<sha>.txt
scripts/evidence/compose-first-boot-uat.sh # disposable first-boot UAT: image-only and Compose cold boot with absent ./data, restart/data preservation, runtime uid/capability state, fail-closed cases
scripts/evidence/phase10-static-scan.sh   # exit 0 clean, 1 findings, 2 inputs missing (not a pass)
```

The GitHub Actions workflow **Manual AMD64 release checks** runs the full
layered suite with Caddy, dashboard unit tests, static scan, Compose and
synthetic runtime rollback checks on demand. Push and PR checks stay unchanged.

The browser lane is local evidence, not part of `scripts/test.sh`: it
refuses to fake a pass when Chromium or playwright-core is unavailable.
Its three lanes (`BROWSER_LANES`, default `http https clientip`) run the same
spec: plain HTTP with the insecure-cookie switch; Caddy's stock
`reverse-proxy` command with internal test certificates in front of a
gateway left at its defaults; and a trusted-proxy lane where the allow-list
is set in the dashboard form and two synthetic client addresses make ordinary
requests through the proxy. Nginx Proxy Manager is not tested; see
[`docs/reverse-proxy.md`](docs/reverse-proxy.md).

The product name is a placeholder; see [`docs/naming.md`](docs/naming.md).
Native AMD64 is the supported V1 target (optional Landlock ABI 6+, see
[`docs/production.md`](docs/production.md)). Native Linux ARM64 packaging
is code-ready but ARM64 support is **not claimed** until the native
contract, Rust, launcher, gateway and Compose UAT suites pass on a real
ARM64 host under
normal restrictions.
