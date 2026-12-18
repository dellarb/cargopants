# Threat model and invariants

Scope (spec §1): trusted, single-operator private hosting, **not hostile
multi-tenancy**. App code is operator-trusted but may be buggy or
agent-written; the platform still keeps apps apart as far as the tested
sandbox allows and never claims more.

## Assets

| Asset | Where |
| --- | --- |
| Host keys, app keys, session tokens | hashes in `platform.db` |
| Secret variables | sealed in `platform.db` (D12) |
| Encryption key | `<data>/platform.key` or `<ENV>_ENCRYPTION_KEY` (D12) |
| Configured management key | `<ENV>_MANAGEMENT_KEY`; only its hash in `platform.db` (D45) |
| Superuser passwords | in transit only (D6); bcrypt in each app's `pb_data` |
| App data | `apps/<id>/pb_data` |
| App archives (D59, D80) | `<data>/backups/<app>/<trigger>/*.zip`: plain ZIPs of one app's active release, settings and, optionally, its variables (plaintext) and `pb_data`, mode 0600 in 0700 directories owned by the runtime user; a host key, or an app key with Administer on that app, can download or delete them |
| Release code | `apps/<id>/releases/<version>` (immutable) |

## Actors

| Actor | Can | Must not |
| --- | --- | --- |
| Anonymous internet client | reach app hostnames; discovery on the management host | reach management operations, app inventory or config |
| App end user | use the app via native PocketBase auth | reach `/_/` or the superuser APIs unless the app's policy allows their address (D29) |
| App key holder (agent) | manage releases, activation, ordinary variables, logs of the apps its key names (one app, or an explicit set with per-app permissions, D60). A key with only Upload Releases (D85) can store a release but never run, activate, replace or delete one | touch an app outside its scope, `PLATFORM_*`, keys, hostnames, export; delete or create apps unless an app-set key was issued that duty (D64). With Administer this app (D69) it also manages that app's native superusers, which outlive the key (see D69) |
| Host key holder (operator, admin agent) | everything through the API | read secret values or other keys' tokens |
| App code (hooks, migrations) in a worker | its own `pb_data`, tmp, read its release | other apps' files, `platform.db`, the key file, management API, other workers' signals |
| Someone with the whole `./data` mount | everything | — (out of scope, documented) |

## Invariants

Each must be backed by a test.

| # | Invariant |
| --- | --- |
| I1 | Management routes answer only on the management hostname; app hostnames proxy everything to PocketBase except the redemption path `/_/grant/<code>` inside the reserved `/_` (D76); unknown hosts wake nothing. |
| I2 | Scope is enforced centrally from the route table; a route without a declared scope cannot be registered. |
| I3 | Keys are stored only as SHA-256 hashes; tokens appear only in the create response; expired/revoked keys fail on the next request. |
| I4 | Bootstrap registers at most once; it never re-runs after revocation. ≥ 1 live non-expiring host key always exists. |
| I5 | Secret values never appear in API responses, errors, argv or the worker environment of another app. In logs, literal redaction at ingest (I14) removes the value ignoring ASCII case; D31 lists what matching cannot catch. |
| I6 | Superuser passwords never appear in argv, env, files, logs, responses or `/proc` (D6). |
| I7 | D49 gives each app its own UID/GID. Workers can write their own pb_data and private tmp, read their releases and composed hooks, and cannot access sibling trees or control-plane files. Seccomp and no-new-privileges are mandatory. A broker restricts explicit binds to the assigned loopback port and enforces D35. Landlock adds path and port restrictions when active. Required launcher setup failure exits 125. |
| I8 | Only ordinary app variables reach a worker (via the launcher's stdin, never argv, D25); the environment is otherwise cleared except for launcher-set names (D25, and the app's own directory paths, D44). |
| I9 | Archive extraction writes only under the staging directory; symlinks, hardlinks, special files, escapes, duplicates and oversize entries are refused before publish (D7). |
| I10 | Releases are immutable after publish; the active one cannot be deleted. |
| I11 | A worker generation is never confused with its successor: no stale kill, no stale route, no ambiguous write replay (only bodyless GET/HEAD connect failures are retried once). |
| I12 | `X-Forwarded-For` is read only from an explicitly trusted peer (`<ENV>_TRUSTED_PROXIES`, never `/0`); every forwarding header is stripped before the worker, and none affects routing, scheme or authentication (D28). The worker is told the resolved address only through the gateway-owned `Remote-Address` header, which PocketBase reads through its stock trusted-proxy setting; a caller's value for it is dropped and no app variable can set it (D43). Vanilla HTTPS needs no setting. |
| I13 | Native `/_/`, superuser API routes, and batches carrying superuser or unclassifiable credentials require the app's dashboard policy to allow the client address, or a live host grant (a signed-in host's dashboard session; one hostname, 30 minutes, bounded by that session; D76). PocketBase authenticates every credential and applies ordinary collection rules. The management host never serves these app routes (D29). |
| I14 | Logs are bounded by size and age, redacted at ingest (`pbinstall/` tokens, key tokens, the app's secret values matched ignoring ASCII case), and a slow reader or disk never blocks a worker (D31). Redaction is literal matching outside the central check, so only the accidental forms D31 lists are covered. |
| I15 | App ZIPs exclude host credentials and management keys. Treat every ZIP as a plaintext copy of app credentials. Imports never overwrite (D80). |
| I16 | Notification delivery never blocks lifecycle work and never recurses. |
| I17 | Unavailable capabilities fail closed and are reported, never silently degraded. |
| I18 | Default-off egress denies network connects. The private extension socketpair is broker-local (D95). With `on`, the broker filters requested destination addresses per D35 and must signal ready for startup per D39. Private destinations are added only when the app also has `PLATFORM_LAN_EGRESS=on` (D66), never by LAN alone, and the same broker still refuses loopback, link-local, cloud metadata and this container's own addresses. |
| I19 | PocketBase runs app jobs. By default (host setting `scheduled_jobs_may_sleep` off) the platform keeps a known-scheduled on-demand app awake and protects it from idle stop and eviction, so PocketBase can run its jobs; with the setting on, the app may sleep and the wake window protects during the window and observed execution (D36). |
| I20 | **Worker-key exception to I5/I6/I8.** For an app enrolled in delegated administration (D42) the launcher passes one random per-app PocketBase settings-encryption key to that app's own worker as `PLATFORM_INTERNAL_PB_SETTINGS_KEY` (read once by the launcher from a cleared environment, consumed by PocketBase's `--encryptionEnv`). It is not the managed superuser password, is never in argv, logs, responses or exports, and is visible to code running inside that worker (the trusted-release boundary). The managed identity password is never in argv or the environment. |

## Reserved management routes

The management host owns `/api/v1/*`, `/openapi.json`, `/SKILL.md` and the
dashboard at `/`. Nothing on it falls through to an app. On app hosts
the platform reserves **no** paths; the only interceptions are the native
dashboard policy (D29, I13) on `/_/` and PocketBase's superuser API routes, and the
host grant redemption `GET /_/grant/<code>` inside `/_` (D76).
The route list was verified against PocketBase 0.43.1 and is pinned by the
unit test `admin_route_surface`. For the 0.42.3 catalogue entry (D84) the
route strings embedded in the binary are a subset of 0.43.1's (0.43.1 adds only
the public `/api/oauth2-redirect/confirm`), so the gated surface is unchanged.
Re-verify before adding a version; the e2e `runtimes` group repeats the
admin-route, authentication, identity and sandbox regressions on each one.

## PocketBase runtimes (D84)

Runtime binaries come only from the image: each catalogue version is
checksum-verified against `pocketbase.lock` at build time and installed
root-owned and not writable by any app identity. The gateway resolves a binary
only from that catalogue and refuses (fails closed) an unsupported version, a
missing file, a symlink or a writable binary. Nothing an app controls (its
release, variables, data or archive) can name a path or supply a binary; an
archive or manifest can only name a version, which must be in the catalogue.
Pins change only through the host-only runtime upgrade or a restore of data
captured with another version.

## Archive path safety

See D7. Additionally: the platform resolves every path it writes relative to
an `openat`-style directory handle under `apps/<id>/`, refuses to follow
symlinks anywhere under `./data/apps`, and creates directories itself rather
than trusting archive directory entries.

## Backup archives (D59)

- **Only the platform user can read them.** Archives are created `0600` inside
  `0700` directories owned by the runtime user. Workers run as their own
  identity with no capabilities, so an app cannot read another app's archive,
  its own archive, or the backup directory. Only host authority, or an app key holding Administer on that app (D69, D83), can download it.
- **No new privileged component.** The ZIP is written by the gateway itself
  with the data access it already has; there is no backup daemon, tool
  running with extra capabilities, repository credential or remote backend.
  The copy is only taken while the app's worker is stopped under its
  operation lock.
- **Plaintext credentials.** Data includes the managed password and settings
  key, which unlocks mail and storage credentials. Variables includes secrets.
  Protect the mount, downloads and extracted files. A clone retains authentication
  state, app permissions and network settings. Review trust and override access
  before activation. ZIP checksums detect corruption but anyone able to edit
  an archive can recompute them. Import only from trusted sources.
- **Restore is bounded and validated.** Only a recorded archive of the same app
  and the exact 64-hex ID can be restored; the ZIP is verified entry by entry
  (paths, sizes, digests), the PocketBase database must pass
  `PRAGMA integrity_check`, the release tree must hash to the stored release
  row, and the restored pair must pass readiness before the original is
  removed. A cross-app restore is impossible; host state and platform secrets
  are never touched.

## Worker identity and generation

Ports are assigned by the platform from a fixed range, checked free before
start (the spike's pre-bind check; hostile port races remain out of scope
because app code cannot bind other ports through the broker). Each start
increments a per-app generation; leases record it. The launcher sets
`PR_SET_PDEATHSIG` so a gateway crash kills workers; the singleton lock
prevents two gateways on one data directory.

## Residual exposure

- **The TLS edge is inside the trust boundary.** The gateway refuses absolute-form
  targets, CONNECT and `Upgrade` (I1, D68), but only if the proxy in front passes them
  through, and stock Caddy does not (it turns an absolute-form target into an origin-form
  request routed by the target's authority). A pen test (2026-12-14) found a deployed
  edge that routed an absolute-form target by its `Host`, serving the management API on
  an app hostname; authentication and scope still held. The edge must refuse a request
  whose authority differs from the TLS server name and refuse `CONNECT` (Caddy:
  `servers { strict_sni_host on }`). Keep the proxy configuration under review and run
  the check in `reverse-proxy.md` after every change to it.
- **Metadata is not isolation (D68).** Landlock ABI 6 has no stat, readlink or
  traversal right (verified against the kernel: filesystem rights end at bit
  15), and a worker must traverse the `0711` data root and `apps/` to reach its
  own tree. So in every mode a worker that guesses an exact name can `stat` it:
  `platform.db` (existence, size, mtime) or an app directory (existence). Neither
  can be listed. App IDs are the public host labels, so existence is not a
  secret. The deployment trust model is: apps are isolated from each other, not
  invisible to each other; instances that must not learn of each other should be
  separate ([production](production.md#what-workers-can-still-see-without-landlock-trust-model)).
- Without Landlock, a worker can see other workers' `/proc` metadata:
  cmdline (data paths, ports, UIDs and the `--encryptionEnv` *name*, no
  secret values — the launcher never passes a key in argv), status
  (`Uid`/`Gid`/`Groups`) and process existence. Environ, memory and
  descriptors of another UID stay refused by the UID separation alone.
  Workers can also read world-readable image files (for example
  `/etc/passwd` or the gateway binary). Keep secrets out of image files and
  command arguments.
- The container's `/dev/shm` is one shared, writable tmpfs for every app
  identity, unless Landlock is active or the shipped Compose files' `0700`
  entry is used (below). The platform does not use it: the launcher points `HOME` and `TMPDIR` at
  the app's private `tmp/worker`, so this is incidental shared space, not a
  dependency. Ordinary Docker mounts it root-owned at mode `1777` and does
  not change that: without Landlock it stays a shared, writable directory,
  so treat predictable `/dev/shm` file names as a cross-app signalling
  channel — an app must not put secrets there, and must not trust a file it
  did not create in this worker generation. When active, the Landlock
  allow-list covers none of `/dev/shm` and closes this; per-app UID/GID does
  not, because a root-owned file left by another app is world-readable. The
  shipped Compose files close it without Landlock too, by mounting `/dev/shm`
  as a root-owned `0700` tmpfs (D68); a Compose file without that entry is back
  to the exposure described here.
  Rewriting the mode from the root bootstrap was implemented and withdrawn
  (D52): the platform cannot tell the runtime's own private tmpfs from a
  host directory shared with another container under the supported runtime
  contract, so the rewrite would either weaken a shared mount or refuse to
  start on every ordinary host. D49 declines the other alternative — a
  per-worker mount namespace — because `mount` needs CAP_SYS_ADMIN in the
  launcher after bootstrap, where every capability has been shed.
- A worker can replace itself via execve of an image binary. The filter
  forbids forking and no-new-privileges prevents privilege gain.
- UID separation is only as good as the launcher. A process running as the
  same app UID outside the launcher (under the Docker default profile alone)
  would regain Unix sockets, SysV IPC and fork; the launcher's seccomp filter,
  not the UID, is what removes them. Never run app code outside it.
- Calling listen on an unbound socket can allocate an ephemeral port.
  Startup rejects overlap with the worker range (20000–29999). Publish
  only the gateway port. All workers share the container network.
- No hard per-app RAM/CPU/disk limit: ordinary Docker gives no cgroup
  delegation (D37). Memory and runtime storage are reactive, CPU is observed
  only, and the storage admission checks are described in D32–D33.
- Log redaction is literal, ASCII-case-insensitive matching at ingest (D31).
  A partial, split, re-encoded or encrypted form of a secret value is not
  caught, and there is no read-time pass or stored history of earlier values.
  The worker holds its own values anyway, so redaction bounds accidental
  disclosure to other log readers; it is not a control against deliberate
  exfiltration by app code.
- Notification destinations are not filtered (D41). A host key may point a
  webhook at any resolvable address, including the platform's own loopback
  listener. Accepted: that key already holds host authority, the management
  API serves no secret value or key token, and redirects are not followed.
- A superuser token minted while the dashboard policy allowed it keeps working
  on ordinary record routes (D29 residual); the policy governs routes, not
  token lifetime. With no trusted proxy an IP restriction sees the proxy's
  address, so it cannot tell clients apart (D28).
- PocketBase sees the address the gateway resolves for each request (D43,
  I12): with no trusted proxies configured that is the proxy's own address
  for every client, so PocketBase's per-IP rate limiting and logs cannot
  tell clients behind the proxy apart; with `<ENV>_TRUSTED_PROXIES` set to
  the proxy, each client's own address is passed instead.
- Landlock ABI 6 (the minimum) is verified natively on AMD64 kernel 6.12; ABI 8 was tested in the spike; ABI 7 is untested.
- The no-Landlock configuration is verified only for amd64/x86_64 on kernel
  7.0.14 (LXC, shared PVE host kernel) against PocketBase 0.43.1; other
  kernels and architectures are not claimed. See [Deep inspection without
  Landlock](#deep-inspection-without-landlock).
- Egress validation covers the tested topology. See D35 for public sibling
  access and host routing caveats, and D66 for the optional LAN extension:
  an operator grant deliberately widens what that app's code can reach in
  the private network (other hosts and sibling containers), while loopback,
  link-local, cloud metadata and the platform's own container addresses stay
  refused. Host routing, NAT and forwarding still determine where an allowed
  connection ultimately goes.
- Scheduled-job discovery (D36) runs an image-owned hook inside each
  worker's PocketBase; app code in the same VM could alter what it reports,
  which only affects that app's own wakes.
- A request timeout does not stop app code still running inside the worker.

## Deep inspection without Landlock

On 2026-08, the platform was inspected end to end on a host with no Landlock at
all (fresh unprivileged LXC, kernel `7.0.14-32-pve`, the host LSM list without
`landlock`, syscall 444 returning `EOPNOTSUPP`). The pinned build was
`06d00a5`, built natively for amd64, against PocketBase 0.43.1. The point was
to show what the layers other than Landlock actually do, rather than to
claim they replace it.

- **Modes behaved as specified.** `auto` reported per-app-uid-gid, seccomp,
socket-broker and no-new-privileges with Landlock `unavailable` and the
EOPNOTSUPP reason; `standard` reported the same four mechanisms with
Landlock `disabled`; `strict` refused to start without ABI ≥ 6.
- **The launcher lane passed.** The `tests/e2e` launcher group, run with
`E2E_ISOLATION=standard` and `E2E_NO_LANDLOCK=1`, passed 14 of 14,
including a native check reporting `landlock_layer=off` and
`sibling_metadata_visible=no`.
- **Live hostile-app battery.** Hooks and migrations were installed as real
app code: one victim, two attacker apps and a hostile-migration app, as
UIDs 30000–30003. Every worker ran with uid equal to gid, no supplementary
groups, no effective or permitted capabilities, `NoNewPrivs=1` and seccomp
mode 2. Attempts to read or write sibling `pb_data` and SQLite files, list
sibling, `data/` or platform directories, read `platform.db` or
`platform.key`, write the platform root or its own release, traverse `..`,
read another UID's `/proc` environ or memory, signal, ptrace, exec, fork or
run `$os.cmd` from a hook, query a sibling database, reach the management
API or a sibling port over loopback or hostname, and reach private, LAN or
`169.254.169.254` metadata targets or DNS were all refused. With egress off
(the default) every outbound network connect was denied; with egress on for one app only,
`example.com` worked by design while loopback sibling and management ports,
the LAN gateway, metadata and sibling and management hostnames stayed
refused by the broker.
- **API scope held.** An app key used against another app returned
`404 app_not_found`, host-only routes returned `403 forbidden_scope`, and an
app attempting to set `PLATFORM_EGRESS` or `PLATFORM_LAN_EGRESS` received
`403 reserved_variable`, so no app key can grant itself LAN access.
No victim secret or record value, and no attacker or victim secret, appeared
in a peer environment, another UID's `/proc` or the logs.
- **App-set keys held (D60).** One credential naming several apps, each with
its own permission subset, was allowed only the addressed app's duties: an app
outside its set gave `404 app_not_found` exactly like a missing one, an entry
without the route's permission gave `403 forbidden_scope`, no duty from one
entry reached another app, host-only routes stayed `403`, and no session could
be minted from it.
- **App-management duties (D64).** Creating and deleting apps is a separate,
opt-in duty of an app-set key, default off. Creation is capped by one atomic
check that counts every app the key reaches, publishes the app and a
Deploy-bundle grant (Deploy and Upload Releases, D85) in one transaction and re-checks the key (live, duty held,
slot free) at that moment; deletion needs the duty, the app in scope and the
usual exact confirmation. Hostnames, superuser provisioning, host settings, key
issuance, backup policy and PocketBase delegation stay host-only (import needs the create duty; an app's own backups need Administer on it, D83).
- **Archive and migration paths held.** The hostile migration got the same
permission and fork denials as hooks; a symlink/escape archive was refused
`422 archive_invalid` and a compression-ratio bomb `413 payload_too_large`.

**What this proves.** In a configuration without Landlock, installed app
code could not read another app's data or secrets, bypass the management
API or escape the sandbox. Per-app UID/GID ownership and modes, the
launcher's seccomp filter, the socket broker and no-new-privileges carried
that. **What it does not prove:** that Landlock is unnecessary in general,
anything about other kernels or architectures, or isolation against
hostile multi-tenancy — this is the single-operator, trusted-release model
of the scope above, with app code assumed untrusted. The metadata,
world-readable image and `/dev/shm` exposure listed under
[residual exposure](#residual-exposure) is real here and is not reduced by
these controls.

## Capability fallbacks

| Capability | If unavailable |
| --- | --- |
| Per-app identity, seccomp or bind broker | worker start refused (exit 125, `app_unavailable`); never unrestricted |
| Landlock ABI ≥ 6 | Auto reports unavailable, standard disables it, strict refuses startup. Once selected any setup failure refuses the worker. The remaining layers carry isolation on their own; what they do not hide is listed under [residual exposure](#residual-exposure) and tested in [deep inspection without Landlock](#deep-inspection-without-landlock). |
| Protected egress | default-off fallback toggle (D35). Broker setup or readiness failure refuses the start (D39). |
| LAN egress (optional reach into a private network) | off by default and subordinate to egress (D66): with ordinary egress off, a LAN grant allows nothing. Enforced by the same broker, at connect time, on the destination the worker resolved. |
| Cron wake | kept-awake default (host setting off) with clear status; undetectable schedules are not pinned — explicit per-app always-on (D36) |
| Hard resource limits | reactive sampling/termination, labelled as such |

## Trusted extensions (D95)

Any code running in the app can use its effective extensions. Hosts should
review hooks before granting and when approving a release that declares a new
extension. Hooks must authenticate their own callers and treat text, embedded
files, names and links as untrusted. An app cannot choose another caller
identity, worker executable, argument, environment, isolation setting or
filesystem path, and cannot grant itself access: grants, approvals and host
enablement need a host key, never an app key (including Administer App). The
broker supplies the identity and the gateway checks host enablement, the grant
and the active release's declaration before upload and again before dispatch.
Staging, import and restore cannot confer a grant; an approved grant is written
only in the transaction that activates the release it was approved for.

PDFium (D95), Office Oxide (D96) and the email workers Mail Parser and MSG Parser
(D97) process hostile bytes outside the gateway
and PocketBase. Each call gets a separate UID/GID, cleared environment, no
capabilities, no network sockets, limited resources and a private scratch
directory. D49 applies with the same optional Landlock layer. Without it,
world-readable image files are visible. Keep secrets out of them. Workers share
the host kernel and container memory budget. Concurrent calls may compete for
RAM and the global slots. The limits bound work but do not ensure fairness.
Memory is bounded per worker with `RLIMIT_AS`, not across the container: no
cgroup is used, so the container's memory budget must allow the concurrency
(two PDFium workers of up to 1,536 MiB, two Office Oxide workers of up to
768 MiB each, two email workers of up to 256 MiB each). Office Oxide opens the
document from memory only: macros are
flagged (`has_macros`) and never executed or extracted, links, external
references, linked images and XML external entities are never fetched or
resolved, formulas are never calculated, and nothing is written to disk. The email
workers parse the message from memory only: HTML and scripts are inert text,
filenames are never paths, external resources are never fetched, attachments are
never auto-unpacked, and MIME/embedded-message nesting, part, header, attachment,
text and RTF-decompression bounds limit the work. Every call and refusal, every grant change and every
host enablement change is a lifecycle entry in the app's log (no content or
options), so a hook's use is reviewable. The log is bounded and clearable by
the host, so it is a record of use, not tamper-proof evidence.

**Workspace (D99).** An app's workspace is ordinary app data: `pb_data/workspace`, owned
by the app and carried by every backup. A workspace invocation lets the *gateway*, which
holds file-ownership capabilities, read and write files for the app, so the confusion
risk is the app steering the gateway at something that is not its own. That is closed
by construction: the extension worker never receives a path or a descriptor; the gateway
resolves each path one component at a time from the workspace's directory handle with
`O_NOFOLLOW` and a same-device check (so a link, a swapped directory or a mount cannot
redirect it, whenever the app plants it); it reads only regular files that are owned by
the app and not hard-linked, rechecks them after reading, and refuses everything else by
name; it writes only to requested destinations inside the workspace, through a private
staging directory the app cannot enter, with `RENAME_NOREPLACE` and `RENAME_EXCHANGE`
and a full rollback, so a concurrent app write is detected rather than overwritten. The
confinement tests plant links, FIFOs, hard links and foreign-owned files, traversal and
absolute paths, and check that another app's workspace and `pb_data` are never read or
written. Residual: a file the app rewrites between the gateway's final check and the
atomic swap is detected after the swap and rolled back, but the app's own write is then
in the displaced file; two invocations over one scope are refused rather than ordered;
the app's own workspace permissions (who may put what there) are the app's to enforce,
and extracted text, attachments and file names are as untrusted in a file as in a
response. A workspace holds data an extension may read only if the app names it.
