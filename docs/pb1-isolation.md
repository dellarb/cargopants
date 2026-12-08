# PB1 — PocketBase execution and isolation feasibility

Status: operator selected PocketBase as the sole application backend. This spike evaluates the isolation boundary before authorizing production or hostile-code use. The original Rust/Wasmtime M1 remains historical evidence, not a second supported backend.

## Keep the product small

One container, one data mount, no Docker socket, no required services. Start one shared stock PocketBase executable per active app, with separate directories, bound to a unique loopback port. Keep the existing Rust language for the initial supervisor/launcher; do not yet rewrite in Go or embed/fork PB. Two executables in one image are acceptable for the experiment, not a final packaging decision. Pin and verify the upstream release for AMD64/ARM64. No user data.

## Primary candidate: Landlock plus seccomp

Use Linux 6.12+ with Landlock ABI 6 or better, queried at startup (the container shares the host kernel). Do not silently fall back to unrestricted execution. Fail closed for isolation-required apps if the required ABI, LSM support or seccomp controls are unavailable. An older kernel can be considered for an explicitly separate trusted-code mode only with operator approval; do not implement it now.

Apply the sandbox in a small single-threaded launcher before exec of stock PocketBase, before migrations, hooks, or any app-controlled operation can execute. Set no_new_privs, clear inherited secrets/environment, close unrelated descriptors, restrict ptrace/proc access, and use default-deny path rules. Grant read-only app release directories (hooks, migrations, static files), read/write/create/delete only the app's pb_data and private temp directory, and minimal runtime read paths. No other apps, control plane database, host-wide credentials or Docker socket. Avoid broad /data, /proc, /sys or /dev grants. Protect immutable releases, backup/export directories and data path symlink/hardlink handling on the control plane too. Apply restrictions to descendants. Disable runtime hooks watching and schema auto-migration file generation where supported; verify dashboard schema changes do not undermine deploy/portability guarantees.

Use Landlock TCP port bind/connect restrictions and scoped signals/abstract Unix sockets (ABI 6). Initial policy: bind only allocated worker port; deny all worker-originated TCP connects. A port allowlist is not a destination/IP allowlist. Landlock ABI 6 does not provide general UDP or IP-address filtering. Supplement with a reviewed syscall policy that blocks unneeded socket families/types, raw/packet/netlink sockets, UDP, namespace creation, process introspection and other bypass paths while retaining Go threads/runtime. Inherited or pre-opened FDs, pathname Unix sockets, same-UID process access and metadata-only filesystem operations require specific tests and mitigations; Landlock is not a complete container sandbox. Do not claim a security boundary until verified against hostile hooks and native test helpers. If a necessary syscall cannot be restricted without breaking Go, record it rather than weaken the profile silently.

Outbound HTTP, SMTP, OAuth, DNS and external object storage may be unavailable under the first policy; make that explicit. Later investigate a trusted per-app authenticated egress proxy with destination/IP validation, redirects/DNS rebinding protection and default-deny internal endpoints, including Esky's management API. Do not enable arbitrary TCP 443 or a global open proxy as a shortcut. Keep that work outside PB1 unless needed to establish the isolation design.

Run the whole image non-root with default Docker seccomp, all capabilities dropped, no-new-privileges and read-only root filesystem. Never solve a failed sandbox setup by requiring privileged Docker, CAP_SYS_ADMIN or globally unconfined seccomp. Use private logs and app-specific env, and ensure shutdown/restart handles descendants.

## Alternatives and stop gates

- Separate UIDs: defense in depth and DAC protection for same-UID attacks, but requires a trusted UID-switching supervisor and permission management. Test only if the non-root same-UID path is insufficient; do not add root/CAP_SETUID/GID casually.
- Bubblewrap: provides mount/PID/user/network namespace separation, but nested namespace creation can conflict with default Docker seccomp/AppArmor/host userns policy. Investigate if Landlock cannot close critical gaps; preserve unprivileged install as a hard constraint.
- Separate containers: proven architectural alternative, but violates the chosen simple single-container/no-Docker-socket model. Requires an explicit design decision.
- Per-app CPU/memory/process limits: Landlock and seccomp do not enforce resource budgets. Explore available delegated cgroups or process-level limits and deadlines. Go's GOMEMLIMIT is advisory, not a hard RSS cap. If per-app hard limits are not available in ordinary Docker, report that limitation and stop for review before claiming hostile tenancy.

## PB1 tests and evidence

1. Start two vanilla PocketBase instances using native pb_hooks, pb_migrations and pb_public layouts, isolated pb_data, distinct ports, standard auth and REST API. Run the same fixture outside Esky unchanged.
2. Baseline startup, warm HTTP latency, RSS/PSS and size before adding policy. Compare with the original M1 and repeat under enforcement, ten active workers and one process termination/restart.
3. Synthetic hostile hooks and migrations attempt to read/write sibling app data, control-plane files, release files, inherited env and /proc process/FD information; spawn commands, signal other workers, access local endpoints or management API, bind other ports, connect externally, send UDP, use Unix sockets, and manipulate links/path metadata. Assert denial or explicitly identify uncovered gaps. Test sandbox applied before startup/migrations, and descendants cannot relax it.
4. Validate real PB CRUD/auth, hooks, file upload/download, realtime stream, migrations, data restart and export to stock PB under the policy. Check fail-closed behavior on insufficient kernel support. Exercise default Docker security on native AMD64 and ARM64; report host kernel and Landlock ABI. No public exposure.
5. If viable, proceed to minimal gateway (approved Host routing, wake/start deduplication, idle shutdown with inflight/realtime tracking, readiness timeouts) and then deployment lifecycle. If not viable, present exact failing tests and smallest alternative for decision. Do not build a second engine or dashboard.

References:
- https://github.com/pocketbase/pocketbase/security/policy
- https://pocketbase.io/jsvm/modules/_os.html
- https://pocketbase.io/docs/js-migrations/
- https://docs.kernel.org/userspace-api/landlock.html
- https://docs.rs/landlock/latest/landlock/enum.ABI.html
- https://docs.docker.com/engine/security/seccomp/
- https://github.com/containers/bubblewrap
