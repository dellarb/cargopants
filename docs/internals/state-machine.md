# App state machine

Decisions referenced as `D…` are in [contract-decisions.md](contract-decisions.md).
The contract schema `AppState` exposes exactly these fields.

## Fields

An app's state is three persisted fields plus one observed field:

| Field | Values | Persisted | Who changes it |
| --- | --- | --- | --- |
| `lifecycle` | `undeployed`, `deployed`, `maintenance`, `deleting` | yes | platform operations |
| `mode` | `on-demand`, `always-on`, `disabled` | yes (`PLATFORM_MODE`) | host callers; a Deploy key may enable and disable (D79). The platform never changes it (D129) |
| `health` | `ok`, `start_failed`, `unknown`, `degraded` | first three yes; `degraded` in memory only | result of the last start attempt of the active release; `degraded` = running worker whose egress broker exited (D39) |
| `runtime` | `stopped`, `starting`, `running`, `stopping` | no (in memory) | gateway |

Plus `active_version` (nullable), `activation_intent` (nullable, D13) and
`last_activation` (nullable outcome record). Activation outcomes are
`activated`, `unchanged`, `reverted`, `revert_failed`, `failed` and
`interrupted` (D14).

Uploading files against a base release creates an independent release and leaves the active selection unchanged (D126).

- `undeployed`: no active release. Never runs a routed worker.
- `deployed`: an active release is selected. Serving follows `mode`.
- `maintenance`: a per-app operation (activation, variable restart, explicit
  restart, backup copy) holds the lock. Persisted with an intent so a crash
  cannot leave it ambiguous. An intent whose operation ended without recording
  its outcome is retried on each recovery pass until safe to clear (D130).
- `deleting`: deletion started (D16). Terminal. All local backups for the app are removed and the row disappears.

`health` starts `unknown` and becomes `ok`/`start_failed` after each start of
the active release (activation, wake, restart). `degraded` is never persisted:
while a running outbound-enabled worker has lost its broker, the served health reads
`degraded` and `runtime` stays `running` (D39); the persisted value is the
last start attempt's result.

## Traffic outcome by state

All hostnames for an app share one worker and one resource sample per interval (D51).

What a request to the app's hostname gets:

| `lifecycle` | `mode` | Result |
| --- | --- | --- |
| `undeployed` | any | `503 app_undeployed` |
| `maintenance` | any | `503` + `Retry-After: 5` |
| `deleting` | any | `404 unknown_host` (or the D88 redirect when configured) |
| `deployed` | `disabled` | `503 app_disabled` |
| `deployed` | `on-demand` | proxied; wakes a worker if none (cap permitting, else `503 capacity`) |
| `deployed` | `always-on` | proxied, automatic recovery unless manually stopped (D53) |

A request that passed the route check just before an operation began, or
while an activation was running, is refused by that operation and answers
like the maintenance window it hit (`503` + `Retry-After: 5`) — even when a
fast activation has already replaced the route and returned to `deployed`
before the request's own start check finished; it never leaks the
un-retryable `503 app_unavailable` start failure for what was maintenance.

A worker start failure on wake returns `503 app_unavailable`, sets `health:
start_failed`, and does not change `mode`. Consecutive failures (and a worker
that dies within 60 s of starting) begin a **cooldown** (D30): `min(5 s ·
2^(n−1), 300 s)` during which no start is attempted, wakes answer `503
app_unavailable` with `Retry-After`, and the always-on reconciler waits.
The first early exit by signal permits an immediate respawn. Further early
exits count toward cooldown until a worker stays up for 60 s or an explicit
restart, activation or variable restart clears it.
A start is refused before anything runs when the release's manifest does not
match the app's pinned PocketBase version (D9, D84). The worker never starts,
`health` becomes `start_failed`, `mode` and `active_version` are unchanged, and
the same cooldown rules apply; an explicit restart answers `422 restart_failed`
and an activation answers `422 incompatible_runtime` before any state change.
The platform never upgrades a pin, a release or its data on its own.

A **runtime upgrade** (D84; host or Deploy, D136) is a restore of its own checkpoint: it
takes the same exclusive operation and `maintenance` lifecycle (intent kind
`runtime_upgrade`), drains, stops the worker, writes a verified manual archive,
then swaps a copy of that data in with the new pin and release and waits for
readiness. Success leaves `deployed` on the new pin and release. A failed start,
or a recovered interruption, puts the previous `pb_data`, pin,
release, variables and identity back exactly like a failed restore, and the
app resumes on them.

On app hostnames, the dashboard policy checks `/_/`, the superuser routes
and batches carrying superuser or unclassifiable credentials. A denied
request receives `403 forbidden` before any state-dependent answer
and before any wake (D29).

## Capacity and eviction (D30)

When a cap is configured (D54; unset means no platform limit, so this
section does not apply) and a wake finds `max_active_workers` taken, the least recently used worker
that is `on-demand`, `deployed`, `running`, holds no operation lock, has no
ordinary request and has been quiet for at least 1 s (60 s with open SSE
or WebSocket streams, D91 and D145) is stopped
(reason `evicted`) and its slot is reused. Always-on, `disabled`,
transitioning (`starting`/`stopping`/`maintenance`) and scheduled apps (D36:
with the host setting off, kept awake for a known schedule or the always-on
fallback; with it on, a job due or running) are never evicted
or idle-stopped. Scheduled protection is judged live from the active
release's recorded discovery at eviction time, not from the reconciler
tick's cached flag. Candidates are only `try_lock`ed and re-checked under their slot
lock, so a request cannot be in flight on an evicted generation. With no
candidate the answer is `503 capacity` and nothing is queued. Activation and
explicit restart use the same eviction to find their slot.

## Transitions

```text
                    POST /apps (human or managed superuser provisioned)
                              │
                              ▼
   ┌──────────────── undeployed ◄────────────────────────────┐
   │  PUT /active             │ ▲                             │
   │  (preflight ok)          │ │ target failed, no previous  │
   ▼                          │ │ (outcome failed)            │
maintenance ──────────────────┘ │                             │
   │  target ready  ────────────┼──► deployed (active=target, health ok)
   │  target failed, previous ready ─► deployed (active=previous, outcome reverted)
   │  target failed, previous failed ► deployed (active=previous, mode unchanged,
   │                                            health start_failed, outcome revert_failed)
   │  gateway crash ──(next start)──► prior lifecycle, outcome interrupted
   │  outcome not recorded ──(~5 s)──► prior lifecycle, outcome interrupted (D130)
   ▼
deployed ── PUT /active (other version, or unhealthy same version) ──► maintenance
deployed ── PATCH variables (running worker, runtime change) ──► maintenance ─► deployed
           (restart failed: health start_failed, settings stay committed, D11)
deployed ── POST /restart (host) ──► maintenance ─► deployed (health per result)
deployed ── PATCH mode=disabled (running worker) ──► maintenance ─► deployed (worker stopped)
deployed ── POST /backups (manual archive) ──► maintenance (copy) ──► deployed
absent ── POST /imports (validate + publish) ──► undeployed (inactive release)
any (not maintenance) ── DELETE /apps/{id} ──► deleting ─► (gone)
```

Hosts can write `PLATFORM_MODE` directly. Deploy holders can enable and
disable the addressed app (D79). Mode changes are allowed in `undeployed` and `deployed`, refused in `maintenance`/`deleting`
with `409 operation_in_progress`:

| From → to | Effect |
| --- | --- |
| any → `disabled` | the PATCH or `POST /disable` (D79) enters `maintenance` (intent `kind: "mode"`), drains ordinary requests (≤ 5 s), stops the worker (SSE and WebSockets close), leaves `maintenance`; hostname 503 `app_disabled` (D30) |
| `disabled` → `on-demand` | no start; next request wakes (`POST /enable`, D79) |
| `disabled` → `always-on` | reconciler starts the worker |
| `on-demand` ↔ `always-on` | reconciler keeps / idle-stops as usual |

### Route-level start and stop (D53)

`POST /apps/{id}/start` and `/stop` act on the **running** worker only. They
are not mode transitions: no row in the table above applies, `mode`,
`lifecycle`, `health` and `active_version` are unchanged, and no `maintenance`
intent is written. Start is the ordinary wake path with no request to proxy, so
an `on-demand` app still idle-stops after its timeout and an `always-on` app
keeps running; Stop drains (≤ 5 s) and stops the worker, and the next ordinary
request wakes it under the normal rules. Start is refused `409
app_not_startable` for a `disabled` or undeployed app. Stop on a deployed
`always-on` app suspends automatic recovery even between attempts. A successful
launch, mode change or gateway restart clears this in-memory state. Scheduled
jobs may be missed while stopped.

Enabling a mode never re-validates by itself; if the active release is
`start_failed`, the first start reports it again.

## Activation matrix (lifecycle × mode)

| Starting state | Mode | Activation behaviour |
| --- | --- | --- |
| `undeployed` | `on-demand` | start target privately, readiness, then stop it (wakes on demand) |
| `undeployed` | `always-on` | start target, keep it running and routed on success |
| `undeployed` | `disabled` | validate privately, then stop; mode stays `disabled` (D15) |
| `deployed`, worker running | `on-demand`/`always-on` | drain → stop → start target; on-demand keeps the fresh worker until idle |
| `deployed`, manually stopped | `always-on` | start target and keep it running on success |
| `deployed`, dormant | `on-demand` | no drain needed; validate target, then stop |
| `deployed` | `disabled` | validate privately, then stop; never routed |
| `maintenance` | any | `409 operation_in_progress` |
| `deleting` | any | `404 app_not_found` |

Failure handling is identical in every row (D14). "Previous" means the
`active_version` before the attempt; an undeployed app has none.

Only `health: ok` qualifies for the same-version no-op. An explicit PUT
revalidates a selected release with `health: unknown` after recovery.
During maintenance the drain counts ordinary requests only. SSE and WebSocket streams
close when the worker stops. A `504 activation_timeout` ends the caller's
wait, and any persisted intent remains pollable until the task finishes.

## Backups and restores (D59, D106)

Manual, scheduled and pre-activation captures share the host destination.
Manual and scheduled remote captures restore prior service after staging and
retain the operation lock until upload finishes. Deploy always waits
for upload before promotion. A required capture failure or blocking upload
failure emits the backup failure event and enters the previous-release
restart path before the target can start.

A deploy policy lookup failure also blocks activation (D112).

A scheduled or manual backup and a restore enter the same `maintenance` state as an
activation, under the same exclusive operation lock: new ordinary requests get
`503 app_unavailable`, a second deploy or restore gets
`409 operation_in_progress`, and the reconciler cannot wake or stop the app.
Ordinary requests drain for up to 5 s and the worker is then stopped with its
normal graceful signal (never force-killed for a backup). A drain that does not
finish is a logged scheduled skip with the app left serving, or an aborted
restore with nothing changed. Afterwards the prior run/sleep/disabled behaviour
is put back: always-on keeps its worker, on-demand keeps it only if it was
running, disabled is validated and stopped. A restore keeps the previous data
at `.restore-old` and the previous release as the active one until the restored
pair passes readiness. A durable rollback row holds the prior configuration,
backup settings, variables and managed identity until the intent clears.
Then cleanup can discard both rollback copies. Before commit a failure or
interruption triggers rollback. If recovery cannot inspect or restore the old
data, the app keeps its intent and stays in maintenance (D130).

## Failure cases

- **Failed activation, previous exists**: previous is started once against
  the same `pb_data`. Success → `reverted`. Migrations the target applied
  stay applied (`data_may_have_changed: true`).
- **Failed revert** (`revert_failed`, D129) reports both failures. The previous
  release stays selected, health becomes `start_failed` and mode stays unchanged.
  Further automatic starts observe the cooldown. A working deploy can restore service.

- **No previous release**: app stays `undeployed`, outcome `failed`, mode
  untouched (nothing runs, so nothing needs disabling).
- **Disabled-app validation**: as above; a disabled app never receives
  traffic, including during and after validation.
- **Gateway crash mid-activation**: the launcher's parent-death signal kills
  the worker. On the next start, any app with a persisted
  `activation_intent` gets `last_activation.outcome = interrupted`, the
  intent is cleared, `lifecycle` returns to `deployed` if `active_version` is
  set (the previous release, since the selection is only written after
  readiness) or `undeployed` otherwise, and `health` becomes `unknown`.
  Nothing is retried automatically. Always-on apps start their (previous)
  active release through the normal reconciler.
- **Crash mid-mode-change / variable-restart / explicit restart / backup**: same intent
  record (`kind` names the operation, D27); on start the lifecycle returns to
  `deployed`, the outcome is `interrupted`, and committed settings stay
  committed.
- **Manual backup** (D80) requires an active release. The capture holds the app
  operation lock, drains and stops the worker, writes the ZIP or stages the remote
  tree, then restores the prior running or stopped state and stored mode. A worker
  that cannot restart is reported with its actual state.
- **Import interruption**: an incomplete upload is removed. After upload, the
  accepted operation finishes independently of the connection. The directory
  becomes routable only after the app, variables and release transaction
  commits. Startup removes unpublished staging and app directories without
  a committed row.
- **Client disconnect during a variable patch**: an accepted patch and its
  restart continue under the operation lock. `GET /active` reads the intent,
  outcome, selection and persisted app state from the same database view.
- **Crash mid-deletion**: the `deleting` row is resumed (D16).
- **Egress broker exit after readiness** (D39): outbound fails closed, the
  worker keeps serving inbound traffic without an automatic restart, served
  health is `degraded` (in memory), and `app.egress_broker_failed` is logged
  once. A failed connection to a destination leaves worker health unchanged.
  An explicit restart (or the next
  ordinary stop/start) spawns a fresh broker. A broker that never signals
  ready within the start deadline, or exits before readiness, fails the start
  through the ordinary `start_failed` + D30 cooldown path.

## Invariants

1. `maintenance` exists only while the per-app lock is held or an intent row
   is present. Startup keeps the intent of any restore it cannot safely roll
   back. That app stays in maintenance while the gateway serves other apps
   and retries recovery (D130).
2. `active_version` changes only after a readiness success, in the same
   transaction as `last_activation`.
3. A `disabled` app never has a routed worker.
4. No worker runs for an `undeployed` app except a private validation start
   inside the per-app lock.
5. Each worker has a generation number; a stale generation can never be
   killed, routed to, or reported as current.

## D111 managed-access change

Create/remove of managed access is `recorded` (desired state and a pending marker committed) →
`applied` (account provisioned or removed, under the app operation lock) → `clear` (marker
removed). Any interruption leaves it at `recorded`; the reconcile loop re-enters it for pending
apps only, skipping a busy app, with a 5 s to 5 min backoff, and stops at `needs_attention` after
six failures or a verified identity conflict until the operator repeats the request. Disabling
refuses account-backed features from `recorded` on.

## D42 delegated requests

Host-only superuser and D104 account operations use the ordinary request limits and wake path under
the app operation lock. They require a deployed, enabled app and its managed
identity, independent of collection policy or public admin access. Normal
idle shutdown applies after the request.

Collection discovery and record CRUD (D127) can wake idle workers and respect explicit Stop.
Users and settings run only against the already-running worker for
the current active version. Undeployed, disabled, dormant, exited and wrong
generation workers return `503 pocketbase_unavailable`. Maintenance or a
concurrent app operation returns `409 operation_in_progress`. No delegated
call retries a write. Host-only identity rotations
serialize with lifecycle changes and may stop a worker to run the private
provisioning step. Key permissions and the managed
identity are outside the release generation and survive activations.

D49 requires broker readiness for every worker before routing. With egress off, a later broker exit leaves existing inbound service running and new binds fail closed.

### Custom releases (D135)

The server gate, host switch and app switch are all needed, and every launch and
provisioning reads them live. Turning a switch off commits first, then waits for
the app's operation lock and worker slot and stops its custom worker, so an
in-flight activation, start, wake or recovery cannot leave one running. It
blocks every subsequent custom launch, including recovery. The stored release and data remain. A stock activation is explicit.
A failed disposable validation follows activation failure recovery.

## Public preview lifecycle

A host POST to `/apps/{id}/preview` starts one in-memory connector for an enabled,
deployed app. Concurrent starts share its result. The URL becomes available after
registration. Startup failure, connector exit, DELETE on that path, app stop, sleep,
disable, deletion or gateway shutdown ends sharing. A new start requires another
host action. The connector holds no worker lease and makes no change to app mode.
