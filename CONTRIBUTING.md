# Contributing

Thanks for helping. Bug reports, fixes and small improvements are all welcome.

## Before you start

For anything bigger than a bug fix, please open an issue first. The platform deliberately stays small — one container, one data directory, stock PocketBase — so it's worth agreeing on the idea before you write the code.

Report security problems privately. See [SECURITY.md](SECURITY.md).

## Making a change

1. Fork the repository and create a branch from `main`.
2. Make your change. Keep it focused: one fix or feature per pull request.
3. Run only the suites your change touches through the layered runner. For an ordinary Rust change:

   ```bash
   scripts/cargo.sh fmt --check
   scripts/cargo.sh clippy --locked --all-targets -- -D warnings
   scripts/test.sh --suite rust --exact <test-name>
   scripts/check.sh
   ```

   Run the full `scripts/test.sh` only for a release or a blast-radius change (startup, isolation, naming, config, DB migrations, Dockerfile, Compose, shared harnesses); CI and the manual release checks run the rest.  
   The **slow tier** (`scripts/test.sh --suite slow`) is the e2e tests that wait on a real UTC minute (scheduled jobs, scheduled backups). Run it when you touch the cron/scheduler seam — `src/cron.rs`, `src/backup.rs`, the reconciler/wake logic in `src/lifecycle.rs`, the `scheduled_jobs`/`next_wake_at` status in `src/resources.rs`, the e2e harness/runner (`tests/e2e/harness.py`, `run.py`, `scripts/test.sh`, `scripts/e2e.sh`), or the job-running fixtures in `tests/fixtures/apps/` — and the manual release checks run it before a release. UI/dashboard-only and deploy-routing changes do not need it. `tests/runner/harness.sh` asserts the tier is exactly the minute-aligned tests.
4. If your change touches the HTTP API or its behaviour, update `contract/openapi.yaml` together with the code and the docs (`docs/internals/permissions.md`, `docs/internals/state-machine.md`, `docs/internals/contract-decisions.md` with a `D<n>` record), then `python3 scripts/contract_checks.py render` and `scripts/check.sh`. `scripts/check.sh` fails on a broken contract, a missing decision or an undefined `D<n>`, and on the product's earlier name outside `src/naming.rs` and `docs/internals/naming.md`.
5. Update `README.md` or the relevant doc in `docs/` if you changed behaviour or configuration, and `CHANGELOG.md` for a user-visible change.
6. Open a pull request that explains what changed and why. CI must pass before it can be merged.

## Cutting a pre-release

Release tags are `v<major>.<minor>.<patch>` for a final release, or `v<major>.<minor>.<patch>-beta.<n>` / `-rc.<n>` for a pre-release. The core must equal `version` in `Cargo.toml`, and the tag must point at a commit on `main`. Nothing is tagged automatically; the operator decides when.

```bash
git tag -a v0.1.0-rc.1 -m "v0.1.0-rc.1" <sha-on-main>
git push origin v0.1.0-rc.1
```

Pushing the tag runs `.github/workflows/release.yml`: it validates the tag against `Cargo.toml` and `cli/Cargo.toml`, runs the release checks, builds the standalone CLI for the six targets on native runners and smoke-tests both installers, builds the `runtime` image for `linux/amd64` and `linux/arm64`, pushes it to GHCR as `ghcr.io/<owner>/<repo>:<tag>` (with SBOM and provenance), and creates one GitHub release for the tag (marked prerelease for a tag with a suffix) holding the image reference and every CLI asset: the six binaries, `install.sh`, `install.ps1`, `LICENSE`, `THIRD_PARTY_LICENSES.txt` and `SHA256SUMS`. To rehearse without pushing, run the workflow manually with a `tag` input; it builds and smoke-tests everything and stops without pushing the image or creating a release. Each release is published as its exact tag and its installers download from that tag (`releases/download/<tag>/install.sh|install.ps1`), so a pre-release is reachable; GitHub's `releases/latest` URL names only a non-prerelease release. A stable release moves `latest` (GHCR and the GitHub release), and before the first stable release a pre-release also moves GHCR `latest` (after a stable release exists, a pre-release never moves `latest`); no `major.minor` tag is created.

## Project layout and tests

| Path | What it is |
| --- | --- |
| `src/` | Rust gateway: management API, reverse proxy, app lifecycle, releases, backups, notifications, sandbox supervision |
| `src/dashboard/` | Embedded management dashboard (HTML, CSS, JS, no build step) |
| `launcher/` | C sandbox launcher (`launcher.c`) and the provisioning hook and cron scripts it installs |
| `contract/` | OpenAPI contract (`openapi.yaml` source, `openapi.json` generated) and the served agent guide (`SKILL.md`) |
| `docs/` | Pages for people who run Cargo Pants; `internals/` for the spec, decisions, permission table and threat model |
| `examples/` | Runnable synthetic examples: curl workflow, packaging script, sample app, GitHub Actions templates |
| `scripts/` | Test wrappers (`test.sh`, `cargo.sh`, `check.sh`, `e2e.sh`, `test-ui.sh`, `browser-test.sh`), contract checks, PocketBase runtime fetch and verification, production quickstart, evidence scripts |
| `tests/` | Contract tests (`test_contract.py`), Rust integration tests (`tests/*.rs`), end-to-end tests (`tests/e2e/`), dashboard unit tests (`tests/ui/`) and browser spec (`tests/browser/`) |
| `Dockerfile`, `compose.yaml` | Image (runtime + test stages) and the Compose file |
| `pocketbase.lock` | The pinned stock PocketBase runtimes and their SHA-256 digests |

```bash
scripts/test.sh --suite rust dashboard   # Rust integration tests for the dashboard
scripts/test-ui.sh                       # dashboard client unit tests (pinned Node container)
scripts/test.sh --suite e2e <group>      # one end-to-end group in a container (groups in tests/e2e/run.py)
scripts/browser-test.sh                 # rendered dashboard and dialogs (Node, Chromium and Docker)
scripts/test.sh --last                   # reprint the newest summary
scripts/test.sh --full <test-id>         # one test's detail log
```

Every run writes `failures.txt`, per-test `detail/` logs and `raw.log` under `.scratch/test-logs/run-<id>/` (newest linked as `.scratch/test-logs/latest`). Read `failures.txt` first, then the named detail log. Do not rerun a test just to see more detail. The wrapper tools run in pinned containers: never bare `cargo`.

For dashboard changes, run the client unit tests first, then the Rust dashboard tests. Run the browser tests for rendered markup, layout or dialogs. The default browser run covers local HTTP, HTTPS behind Caddy and client addresses behind a trusted proxy.

After editing the test runner or report parser, run `tests/runner/harness.sh` to check the reports against offline fixtures.

## Guidelines

- Stock PocketBase compatibility comes first: a normal PocketBase app deploys without platform-specific code. Isolation must fail closed; normal operation must not require Landlock.
- The single-container model is fixed: no second service, no Docker socket, no broader container privileges than the shipped Compose files.
- The product is called Cargo Pants. Docs may say so; code takes every derived name from `src/naming.rs` (`gateway names`) and never spells it.
- Adding a PocketBase runtime: review the upstream release notes, run
  `scripts/add-pocketbase.sh <version>`, and keep `docs/internals/pocketbase-versions/` current (D84).
- Write `docs/` pages for someone installing their first server: start with what the page helps them do, give each setting one plain sentence and its default, and explain each thing on one page only. Decision numbers and code names belong in `docs/internals/`; `scripts/check.sh` enforces the numbers and that every setting is listed in `docs/settings.md`.
- Keep secrets out of Git and out of tests: use synthetic data only.
- Add or update tests for behaviour you change, especially anything about isolation, permissions, hostnames, backups or the contract.

## License

Contributions to this project are licensed under [AGPL-3.0-only](LICENSE). See [third-party notices](THIRD_PARTY_NOTICES.md) for upstream licences.

### Test resources and diagnostics

Use `scripts/test.sh --suite rust --exact <name>` or `scripts/test.sh --suite e2e dashboard` for a focused check. The UI and browser wrappers select `--suite ui` and `--suite browser` separately. Browser lanes require Node, Playwright and Chromium on a Linux host that can reach Docker bridge addresses. Select one with `BROWSER_LANES=http`, `https` or `clientip`. No host ports are published.

Each run writes the complete engine output, failures, per-test detail, metadata and relative timestamps under `.scratch/test-logs/run-*/`. Inspect `timeline/` for per-lane output and `tests.txt` for test durations in seconds. Parallel engine times overlap. The append-only `history.tsv` survives `--prune`. Use `TEST_LOG_DIR` for another location accessible to Docker. Keep the build caches in `target/` and `build/<arch>/runtimes/`. Cargo always sees the checkout at `/work`.

| Override | Default |
| --- | --- |
| `TEST_CPUS`, `TEST_RAM_MB` | Host processors and physical MiB, falling back to one processor and 4096 MiB |
| `TEST_E2E_JOBS` | CPU count, limited to one slot per 2 GiB |
| `TEST_READY_JOBS`, `TEST_UI_JOBS` | CPU count for independent runtime probes and Node test files |
| `TEST_RUST_BIN_JOBS`, `TEST_RUST_TEST_THREADS` | Half the CPUs for binaries, CPU count divided among binaries for test threads |
| `TEST_CARGO_JOBS` | One quarter of CPUs for concurrent compilation |
| `TEST_E2E_MB` | Half of RAM divided among e2e slots |
| `TEST_RUST_MB`, `TEST_BROWSER_MB` | One quarter of RAM per toolchain or browser service container |
| `TEST_CONTRACT_MB`, `TEST_UI_MB` | One eighth of RAM per container |
| `TEST_SCRATCH_MB` | Half the container limit for temporary build and test files, full container limit for e2e mounts |

Memory and combined memory/swap limits match. Scratch counts toward that ceiling. Set `TEST_TMPFS=0` for container disk and disposable e2e volumes. Set the relevant job or thread count to one for serial execution. `TEST_PARALLEL=0` serialises lanes. The single-container e2e fallback also runs scheduled cases when no group is selected.

Cargo steps share a target lock. Contract discovery uses one interpreter and shared validator state. Each browser lane owns a network and volume for its sequence of session, application and restore checks. Within an e2e shard, tests share the process namespace, seed files and worker discovery. Keep these sequences serial. Real-time cron, retention, eviction, drain and recovery assertions retain their original observation windows. The runtime cron shard stays in the fast gate and starts early. Each read-only tick probe opens its own connection.
