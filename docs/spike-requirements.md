# Esky — architecture spike requirements

8 December 2026 · Requirements agreed through the 20-question design review

## 1. Objective and scope

Prove that a fresh coding agent can independently build, provision, deploy, update and recover database-backed applications using the Esky API, without infrastructure access. Demonstrate lightweight hosting at 100 provisioned applications and 10 simultaneously active applications on a modest Linux host.

This is an application-platform spike, not a production release or a complete business application framework. Use synthetic data only. Do not migrate Scouts or deploy sensitive operational data during the spike.

## 2. Non-negotiable architecture

- Rust multiprocess monolith: one distributable executable, one Docker container, one persistent bind mount (`./data:/data`).
- Gateway/supervisor and individual application runtimes are modes of the same executable. Each active application has its own supervised child process and SQLite database. A sleeping application has no live application process.
- Wasmtime executes a sandboxed JavaScript engine; agents author TypeScript and transpile/bundle externally. Cache the compiled engine/module while warm, but create a fresh guest instance and store per request or job. No persistent guest globals.
- No Docker socket, nested containers, PostgreSQL, Redis, external queue, external executor, Kubernetes, or required sidecar.
- One environment per application. A separate test app is simply another independent app.
- Gateway routes by approved hostnames, with one subdomain per application. External TLS/reverse proxy is operator-managed (NPM, Caddy, Traefik or equivalent); preserve Host and configure trusted proxy handling. No bundled certificate or DNS automation.
- Target Linux AMD64 and ARM64. Non-root runtime and read-only root filesystem where feasible; only designated data paths writable.

Candidate Rust libraries: Axum, Tokio, Wasmtime and rusqlite. Exact dependencies, JavaScript engine/ABI and toolchain are spike decisions. Choose maintained dependencies and pin versions. Do not build a custom JavaScript interpreter.

Example installation (illustrative, not an existing published image):

```yaml
services:
  esky:
    image: ghcr.io/hgolabs/esky:<version>
    restart: unless-stopped
    ports:
      - "127.0.0.1:8080:8080"
    volumes:
      - ./data:/data
    env_file:
      - .env
```

Loopback mapping assumes a proxy running on the host. For a containerised proxy, use an appropriate shared network instead. No direct public exposure of child runtimes.

## 3. Application and bundle contract

An immutable prebuilt archive contains an application manifest, bundled JavaScript backend, compiled frontend assets and ordered SQL migrations. The host must not install npm packages or run build scripts. Record bundle digest, application version and required host API version. Support API version 1 only; reject incompatible manifests.

Example structure (provisional filenames):

```text
esky.yaml
api/index.js
web/index.html
web/assets/...
migrations/001_initial.sql
```

The manifest declares routes, capabilities, cron jobs and required configuration. It requests permissions; it does not grant them. Validate archive paths, size and expansion limits, manifest, versions and migrations before activation. Reject traversal, unsafe links and invalid bundles. Store releases immutably and separate from mutable data.

Suggested storage layout:

```text
data/
  host.db
  apps/<app-id>/
    bundles/
    app.db
    files/
    recovery/
```

Exact filenames are implementation details. No application may choose its own host storage paths or internal endpoints.

## 4. Gateway and process lifecycle

- Provision, start, stop, enable/disable, observe, update and delete applications through the management API.
- Wake sleeping applications on requests or due cron jobs, wait for readiness and route traffic. Deduplicate concurrent starts. Keep a per-app always-on option.
- Stop idle processes after a configurable interval. Never stop an app with in-flight requests or jobs; drain before stopping. Manual disable prevents automatic wakeups; distinguish this from an enabled app that is merely sleeping.
- The gateway owns durable cron metadata. For the spike, demonstrate a scheduled job executing while the app would otherwise be asleep. Document timezone, restart/missed-run and duplicate execution semantics; do not claim exactly-once execution. Keep job handling simple, with no distributed queue.
- Contain guest timeouts/traps and worker crashes; one failure must not take down other applications or the gateway. Reap children and reconcile state after a gateway restart.
- Expose bounded startup queues, readiness timeout and clear error responses. Do not build autoscaling, pooling or high availability.

## 5. Host capabilities

Implement typed host functions for HTTP request/response, parameterised SQLite query/execute and transactions, restricted outbound HTTP, and access to explicitly granted app configuration/secrets. Cron is triggered through the gateway, not an always-running guest scheduler. Leave the capability interface extensible for files, mail and other services; full implementations of those services are outside the spike unless needed for an agreed acceptance test. Preserve local files during export/import.

Database access uses ordinary SQL through host functions, never a guest filesystem handle. Bind all supplied values. Enforce app identity in the host, not in caller-provided paths or IDs. Restrict reserved tables, ATTACH, extension loading, unsafe PRAGMAs and other routes around isolation. Test authorisation of SQL operations, including migrations. Limit result sizes and query duration.

Outbound HTTP is mediated by Rust. Operators approve destination policy; the manifest cannot expand it. Deny internal/loopback/link-local/metadata endpoints by default, including via redirects, DNS rebinding and alternate IP representations. Enforce timeouts, response size and redirect limits. No raw guest socket access. Whether all public HTTPS destinations can be enabled by default is an unresolved policy choice; use explicit allow-listing for the initial spike, including an approved test endpoint.

Configuration and secrets are per-app. Secret values are encrypted at rest and write-only through the management API, and guest access is explicitly granted. Keep the encryption key outside the database and document backup/recovery. Redact secrets from management responses, errors and logs. An app that is authorised to read a secret can potentially disclose it; egress controls do not eliminate that risk.

## 6. Deployment and failure recovery

Upload -> validate -> stage -> drain/block traffic -> stop old process -> consistent pre-change snapshot -> apply migrations -> start candidate -> readiness test -> activate and reopen traffic.

If any step fails, recover the prior bundle and database snapshot before reopening traffic. Keep the previous release and recovery information until success is durable. No user requests or scheduled jobs may write against a candidate database before successful activation. Demonstrate recovery from malformed bundles, failed migrations and worker startup failure. Test interruption during deployment as well as ordinary failures. The rollback guarantee applies to failed activation before reopening traffic; reverting a previously successful release with later user writes is a separate compatibility/data-recovery problem and must not silently discard those writes.

No blue/green deployment, live patching, build service or automatic destructive schema changes.

## 7. Management, keys and UI

One host-level key can provision and administer applications and issue/revoke app keys. Per-app keys can deploy and operate only their assigned app. Store high-entropy keys hashed; do not log them. Host-level settings, resource overrides, capability grants and sensitive data exports must remain operator-controlled. Audit management operations without logging secrets. No granular RBAC or approval workflow engine yet.

Minimal dashboard consumes the same REST API as agents, using appropriate management authentication. Show app list, URL, status, active release, resource usage, logs and start/stop actions, plus app creation and key issuance/revocation. No elaborate deployment console or application-user authentication framework. Protect management endpoints separately from guest routes.

Provide an OpenAPI specification, small TypeScript host SDK, starter repository/example, packaging script and agent skill/AGENTS.md. The API and bundle workflow must work without Olympus or other proprietary tooling. No dedicated CLI, MCP server, hot-reload tooling or framework generator for this spike.

## 8. Portability

Export and import one application using a `.esky` archive, with a structure-only mode and an application-with-data mode. Full export includes a consistent database snapshot, application files, bundle and required configuration/version metadata. Preserve data and application version on import; new host routing and API keys are configured independently. Exports containing sensitive data or secrets require operator authorisation and encryption; never include host-wide credentials. Document key handling and the exact secret export/re-provisioning semantics. Test importing to a clean independent Esky instance, including a data integrity check. Do not add scheduled offsite backup, retention UI or a Restic integration.

## 9. Security boundary and limits

Trusted host operators; guest code is untrusted. WASM and capability enforcement are the primary guest security boundary. Ordinary child processes are fault containment, not an equivalent substitute for separate security-hardened containers. No claims of hostile multi-customer public hosting suitability. Guest code cannot access other applications, host secrets, arbitrary files, sockets or management controls. Limit guest execution with Wasmtime budgets/interruption and memory limits, and host calls with independent timeouts and size limits. Verify process-level limits under ordinary unprivileged Docker deployment; do not silently require privileged containers. Bound aggregate host concurrency and resource use, not just per-guest usage.

Global defaults with host-operator per-app overrides. Provisional starting values (measure and revise with evidence):

| Resource | Starting target |
|---|---:|
| Guest memory | 64 MB |
| Application process memory | 256 MB |
| HTTP invocation timeout | 30 s |
| Scheduled job timeout | 5 min |
| Concurrent invocations per app | 4 |
| Idle shutdown | 5 min |
| App database size | 1 GB |
| Bundle size | 50 MB |

Document which limits are hard enforced, best effort or unresolved. A guest memory limit alone is not a process or aggregate host memory limit. Verify runaway guests, expensive SQL, oversized responses, rapid wakeups and concurrent requests cannot render the host unusable.

## 10. Acceptance tests

Run automated, repeatable tests and report actual results rather than estimated performance.

| ID | Acceptance test |
|---|---|
| A01 | Fresh host starts from one image/container and one data directory; no external service required. |
| A02 | Fresh agent using only documentation and a scoped key builds and deploys a sample database-backed app. Operator provisioning/key issuance is the only prerequisite. |
| A03 | Two independent apps return their own frontend and API responses; database writes and reads remain independent. |
| A04 | Sleeping app wakes on HTTP request; concurrent first requests do not create duplicate processes. App sleeps after inactivity; always-on override works. |
| A05 | Cron wakes sleeping app, performs approved HTTP fetch, writes SQLite and sleeps again. |
| A06 | Fresh WASM invocation does not retain mutable JavaScript globals. A runaway guest is interrupted; other apps continue working. |
| A07 | Guest cross-app data access, filesystem/network escape attempts, unsafe SQL and unapproved HTTP destinations fail. |
| A08 | App A key cannot manage App B, issue host keys or grant capabilities. Revoked keys fail. Secrets are not exposed through logs or management reads. |
| A09 | Successful bundle update changes app behaviour without losing data or interrupting another app. |
| A10 | Failed migration/startup and interrupted deployment recover the previous consistent release/data; no new user writes are lost during failed activation. |
| A11 | Export one app and restore onto a clean Esky instance, with consistent data and working routes. Structure-only import contains no original records or secrets. |
| A12 | Gateway restart reconciles processes and persistent app state. Worker failure is contained. |
| A13 | Minimal dashboard accurately reflects API state and uses only documented management API. |
| A14 | Unsupported host API version is rejected cleanly. |
| A15 | Run scale benchmark and produce reproducible report; build and smoke-test AMD64 and ARM64, disclosing any emulation or unavailable hardware. |

### Performance targets

Reference host: 4 cores, 8 GB RAM, Linux. These are engineering targets, not existing benchmarks. Use a representative small frontend plus JavaScript/SQLite workload and report engine configuration, hardware, image digest, sample sizes, warm/cold setup and errors.

| Metric | Target |
|---|---:|
| Provisioned dormant apps | 100 |
| Simultaneously active apps | 10 |
| Gateway idle RSS | <50 MB |
| Incremental dormant app memory | <1 MB/app |
| Active app idle RSS | <50 MB/app |
| Cold HTTP startup p95 | <500 ms |
| Warm simple SQLite API p95 | <50 ms |
| Compressed image size | <100 MB |
| External required infrastructure services | 0 |

Measure incremental dormant memory by comparing the same host with zero and 100 dormant apps; report process RSS and container total memory (shared pages make summed RSS misleading). Define cold start as first request to a sleeping app through readiness and response, including guest initialization; distinguish first-ever compilation/cache misses from previously compiled module starts. Include normal fresh-instance creation in warm request measurements. Report latency distribution, concurrency and failure rate. Do not adjust the workload to hide misses.

## 11. Implementation sequence and stop gates

1. **Execution feasibility:** one binary with supervisor/runtime modes, two child processes, embedded JS-in-WASM, fresh invocation, host SQL calls and enforced interruption. Validate JS engine/ABI, build size and ARM64 path early. Stop and report if the execution model is impractical.
2. **Application lifecycle:** immutable bundles, provisioning, subdomain routing, wake/sleep, cron, app keys and restricted capabilities; demonstrate two apps.
3. **Recovery and operations:** failure-safe deploy, export/import, configuration/secrets, dashboard and documented starter/SDK/skill.
4. **Verification:** isolation/abuse tests, crash/recovery tests, benchmark, reproducible build instructions and final findings. No sensitive data.

The original architecture decisions are not permission to expand scope. If a target cannot be met, document the result, explain the constraint and propose the smallest alternative. Do not introduce new infrastructure services or switch away from Rust/Wasmtime without operator approval. Performance misses are evidence to review, not permission to add optimisation subsystems.

## 12. Deliverables and exclusions

Deliver source, one Dockerfile/image, Compose example, test suite and fixture apps, documented REST API and SDK, starter/packaging example and agent skill, recovery instructions and an evidence-based spike report. Keep the code on the existing agreed Git branch; do not create new branches without permission. Do not publish or deploy to production unless separately authorised.

Explicitly excluded: application-user auth/RBAC/passkeys, reusable business app shell, generic CRUD/ORM, arbitrary named environments, custom domains/certificate automation, public hostile tenancy, raw guest networking, managed OAuth connectors, native email and file-management products, deployment approvals engine, full backup service, CLI/MCP, distributed scaling, alternative databases and storage providers.

The spike succeeds only when the functional and safety tests have credible evidence. Performance targets should be met or explicitly reported as misses with a recommendation. This specification consolidates the design review; exact endpoint names, archive encoding, JS engine, cron recovery semantics and enforcement mechanisms remain implementation choices, not settled requirements.
