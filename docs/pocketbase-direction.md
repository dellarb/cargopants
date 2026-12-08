# Proposed direction — PocketBase-native Esky

Status: operator selected PocketBase as the sole application backend on 8 December 2026. Original M1 code and verified CI evidence remain intact on main. The original WASM-specific requirements are historical; retain the hosting/lifecycle objectives and security goals. Next gate: [PB1 execution and isolation feasibility](pb1-isolation.md). No M2 platform work started.

## Product hypothesis

Esky should be a small self-hosted, API-first application host for coding agents. Use ordinary PocketBase applications instead of asking users and agents to adopt a new proprietary backend contract. Esky owns the deployment and lifecycle control plane; PocketBase owns application functionality.

Preserve one container, one persistent bind mount, no Docker socket or required external services, subdomain routing through external TLS proxy, one supervised child process per awake app, sleep/on-demand start, per-app keys, scoped deploy API, immutable releases, rollback, export/import and minimal dashboard. A dormant app should have no running app worker.

For an initial probe, use one pinned stock PocketBase release as a shared executable with separate app directories and loopback endpoints. A Rust gateway plus stock PB binary is two executables inside one container, a deliberate departure from the original one-executable design; a Go gateway using PocketBase as a framework could preserve one executable but is a separate decision, and unnecessary for the first compatibility test. Do not rebuild PocketBase or maintain a fork without evidence.

## Application contract

Use the normal PocketBase layout without Esky-specific code:

```text
my-app/
  pb_hooks/
  pb_migrations/
  pb_public/
  pb_data/       # optional data import/export; not normal deploy payload
```

Agents can develop and run locally against the same pinned stock PocketBase version, using its standard SDK, dashboard, auth, collection API, realtime, files and migration/hook facilities. Frontend is any externally built static output. A thin optional Esky deployment manifest can declare runtime metadata and desired lifecycle policy, not replace the PB API. Do not add a custom SQL/ORM/auth layer or app framework.

Deployment should stage hooks, migrations and frontend assets, validate archives and versions, drain/stop the old worker, snapshot PB data consistently, apply candidate migrations and check readiness before reopening traffic. Ordinary bundle updates never overwrite pb_data. Export an ordinary PB project plus optional data and configuration metadata, with version, secret handling and consistent snapshot documented. Test run outside Esky using vanilla PocketBase, and import into a clean Esky host.

## Security distinction (decision gate)

PocketBase stock JavaScript hooks and migrations are not the Wasmtime guest sandbox. Its JSVM exposes OS/filesystem/HTTP capabilities, including process facilities. An ordinary subprocess using the same UID is not a security boundary between applications. A stock worker with writable access to all mounted data must not be called isolated merely because it has a separate directory or loopback port.

For a first private-homelab probe, consider operator-trusted app code and agent-produced deployments that are treated as privileged code, not hostile public tenants. This relaxes the original untrusted-guest requirement and needs explicit operator approval. If untrusted app code remains non-negotiable, demonstrate enforceable per-app filesystem, process and egress isolation in an ordinary unprivileged container before proceeding, or choose the original WASM model. App deployment credentials must not be portrayed as harmless under a trusted-code model. Do not claim identical security guarantees to M1.

PocketBase is still pre-1.0 and warns about backward compatibility and production-critical use. Pin the app runtime version; make upgrades operator-controlled and migration-tested. Avoid automatic version changes.

## Differentiation

PocketHost already offers PocketBase hosting and wake/sleep behaviour, so multi-instance hosting alone is not unique. Esky's hypothesis is a single-container self-hosted control plane optimized for scoped agent deployment, versioned bundles, recovery and vanilla-PB portability. Test this workflow, not feature parity with a cloud platform. Native PocketBase cron jobs run only while their process is running: Esky must define always-on or explicit gateway-scheduled wake/job semantics. Do not infer cron schedules from hook source. Realtime streams and long requests must keep the instance awake and be drained on updates.

## Narrow next gate (before building M2)

1. Start two copies of one pinned stock PocketBase binary with separate data, hooks, migrations and public assets; prove independent records/auth and routes.
2. Route two approved subdomains, deduplicate concurrent wake requests, stop idle instances, preserve active realtime connections and validate cold/warm HTTP latency, RSS and aggregate PSS. Keep the gateway minimal.
3. Export one fixture app and run it on vanilla PocketBase without Esky dependencies; import it into a clean host.
4. Check trusted-code boundary and decide whether an enforceable stronger boundary is required before exposing deploy keys to agents.
5. Compare scope, security and observed performance against the completed original M1. PocketBase is the selected backend; do not maintain both engines. Only then start the platform lifecycle implementation.

References:
- https://pocketbase.io/docs/
- https://pocketbase.io/docs/js-overview/
- https://pocketbase.io/jsvm/
- https://pocketbase.io/docs/js-migrations/
- https://pocketbase.io/docs/going-to-production/
- https://pockethost.io/docs/how-it-works
- https://pockethost.io/docs/limits
