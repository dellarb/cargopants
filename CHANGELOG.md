# Changelog

Unreleased candidate. **Nothing here is tagged, published or deployed.** The
product name is a working title (see `docs/naming.md`).

## V1 candidate (Phases 0-7, 6 and 10 add-ons, closeout fixes)

- Phase 0-5: contract, sandboxed per-app PocketBase workers behind a hostname
  gateway, immutable release upload and transactional activation, per-app
  variables with write-only secrets, proxy trust and native-admin policy,
  bounded logs, resource limits, egress broker, scheduled-job handling,
  passphrase-protected export/import.
- Phase 6 (D41): host notifications (webhook/ntfy, Telegram, SMTP) from sealed
  settings with bounded delivery.
- Phase 7: management dashboard with browser sessions and CSRF.
- Dashboard UI refinement: page headers with primary actions, a labelled host
  summary strip, one-line app list with clickable rows and labelled status
  chips, underline tabs, grouped settings, single-reading local timestamps
  with the zone named, and a real mobile layout (two-row top bar, stacked
  table records, bottom-sheet dialogs). No API or behaviour change.
- Notifications card: delivery health (D48 counters) opens from a button in the
  card head as a dialog instead of an unstyleable `<details>` expander.
- Phase 9 (optional): ARM64 packaging is code-ready; **ARM64 support is not
  claimed**.
- Phase 10 (optional, **default off**): delegated PocketBase administration
  (D42). Per-app opt-in; no app is enrolled and no key has these switches unless
  a host configures it. Unreleased pending an independent review and operator
  go; the native dashboard handoff is not provided.
- Closeout: the Phase 10 static scan fails honestly on missing inputs or
  findings; a slow delegated call no longer holds the worker lock against
  ordinary app traffic (calls for one app stay serialized); the dashboard warns
  against authenticated plain SMTP (behaviour and defaults unchanged); release
  Compose UAT asserts the upload/rollback responses; the dashboard client-IP
  allow-list has browser coverage.
- Stock layout (D47): a worker's hooks run from a stock-shaped root, so
  `__hooks + "/../pb_public"` (and `../pb_migrations`, `../pb_data`) resolve as
  under stock PocketBase; an unmodified stock bundle that serves its SPA shell
  that way no longer answers 404. No sandbox, flag or scheduled-job change.
- Account administration (D46): an app key with the explicitly enabled
  Administer this app switch can create and update ordinary accounts in a
  non-system auth collection, including its own schema-defined scalar fields
  (for example a required role), validated by stock PocketBase. Manage users,
  deploy-only keys and the default (off) are unchanged.
- Notification reliability (D48): background delivery retries a channel at
  most twice more (1 s, 4 s backoff, unchanged 10 s per-attempt timeout and
  4-way concurrency) for refused connections, HTTP/Telegram 429 or 5xx, SMTP
  4xx. Permanent rejections and uncertain acceptances (timeouts, a connection
  lost around end-of-data) are never retried. Webhooks can process a request
  before sending an error response, so retries can duplicate effects.
  The settings read reports `delivery` counters (delivered, dropped, failed, retried,
  recovered — never payloads, addresses or URLs) and the dashboard shows them.
  SMTP messages now carry an RFC 5322 `Date`, a `Message-ID` that is stable
  across retries of one delivery, and a UTF-8 body with an RFC 2047 Subject
  when non-ASCII; CR/LF refusal, dot-stuffing, the DATA bound, the TLS modes
  and the trust configuration are unchanged. The test endpoint stays
  single-attempt.
- Release uploads now share four buffering slots. Excess uploads return
  `503 capacity`. Archive transfers reserve space across apps, incomplete
  allowance measurements refuse release uploads, and export preserves
  release-relative path limits. Workers shut down concurrently.
- Log clears report incomplete operations. Deleting an app closes its log
  files before reuse. Background notification filtering stays bounded.
  Zero-attempt drops are counted separately from attempted failures.
- Native first boot: one platform service in both Compose files (no
  initializer service, no custom entrypoint, no manual `mkdir`/`chown`).
  The gateway binary initializes a missing or verified-empty `./data`
  bind mount to `10001:10001` mode `0700` during a strictly local early
  bootstrap — before any listener binds or worker launches — the only
  privileged step (exactly `CHOWN`/`DAC_READ_SEARCH`/`FOWNER`/`SETPCAP`/
  `SETGID`/`SETUID` in the container capability set). It then drops to
  `10001:10001`, clears every capability set including the bounding set,
  and verifies uid/gid/groups/capabilities before serving, failing
  closed if the drop cannot be guaranteed. Existing correctly-owned
  data (encryption key included) is left untouched; non-empty data with
  the wrong owner, a symlink `/data`, or an unsupported user-namespace
  mapping fails closed with host-side recovery guidance and nothing is
  changed. The read-only rootfs, `no-new-privileges`, default seccomp,
  Landlock worker sandbox and loopback listener are unchanged.
  Rootless/user-namespace automatic initialization remains unproven
  (pre-create the directory with the mapped host ownership there).
- Operator credentials (D45): a standalone management key
  (`<ENV>_MANAGEMENT_KEY`) configured from the environment and re-applied on
  every start replaces only the key row it owns. Encryption-key handling keeps
  the existing format and data compatibility, treats a non-empty supplied key
  as authoritative, an empty one as absent, publishes a generated key
  atomically and refuses missing or wrong keys over existing encrypted data
  without regenerating or rewriting anything. No recovery command or endpoint;
  operator handling, backup and replacement are in `docs/credentials.md`.
