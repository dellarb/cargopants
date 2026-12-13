# Deploying from GitHub Actions

Two inert, copyable workflow templates for deploying a normal PocketBase app
to a platform instance. Nothing in this directory runs as part of this
repository's own CI: the files carry a `.yml.template` suffix, so GitHub
Actions never picks them up, and no secret, key, hostname or repository here
is real. Copy one into **your** app repository as
`.github/workflows/deploy.yml` and fill in the placeholders.

| Template | Trigger | Use it for |
| --- | --- | --- |
| [`deploy-on-tag.yml.template`](deploy-on-tag.yml.template) | push of a `v*` release tag | **Live**, recommended |
| [`deploy-on-main.yml.template`](deploy-on-main.yml.template) | every green push to `main` | Continuous deployment of an app whose `main` is its live line |

Both do the same five things, in this order, and stop at the first failure:

1. **Test the exact commit** being deployed — with the app's own test
   command, at the commit the event refers to, never a later tip.
2. **Build the release ZIP** in the supported bundle layout.
3. **Upload** it to the app's releases (`POST /api/v1/apps/{id}/releases`).
4. **Activate** it (`PUT /api/v1/apps/{id}/active`) and survive the
   platform's 58-second response deadline.
5. **Check the active release** (bounded polling on `GET /api/v1/apps/{id}/active`)
   and fail with the platform's own diagnosis if the release did not go live.

The API is the one in this repository: [`contract/SKILL.md`](../../contract/SKILL.md)
(the workflow guide) and [`contract/openapi.yaml`](../../contract/openapi.yaml)
(the authoritative contract, also served at `/openapi.json` on a running
platform). The worked curl equivalent of the same flow is
[`../curl-workflow.sh`](../curl-workflow.sh).

This guide covers deployment only. It changes no platform behaviour, needs
no host key, exposes nothing new and requires no GitHub integration: the
workflow is an ordinary API client with an **app key**.

---

## 1. What you need once (operator, before the first run)

Nothing below is done by the workflow.

1. **A pre-created app.** Create it with a host key — the workflow cannot
   do this (creating apps is host-only):

   ```sh
   export API=https://manage.example.com
   export HOST_KEY=...                  # a host key, from your credential store
   curl -fsS -X POST -H "Authorization: Bearer $HOST_KEY" \
     -H "Content-Type: application/json" \
     -d '{"id":"notes","superuser":{"email":"admin@example.test","password":"<8-71 chars>"}}' \
     "$API/api/v1/apps"
   ```

   The app is created **undeployed**: its hostname answers `503
   app_undeployed` and no worker runs until the first successful activation.

2. **A deploy-only app key, scoped to that one app.** An app key can upload
   releases, activate them, set ordinary variables and read logs — and
   nothing else. It cannot create apps, issue keys, change `PLATFORM_*`
   settings, restart/start/stop, export or delete. Narrow it further with an
   explicit permissions object: an omitted `permissions` keeps the legacy
   Deploy bundle, while an explicit object defaults every switch off, so
   `{"deploy": true}` is Deploy and nothing more.

   ```sh
   curl -fsS -X POST -H "Authorization: Bearer $HOST_KEY" \
     -H "Content-Type: application/json" \
     -d '{"name":"github deploy notes","scope":{"type":"app","app":"notes","permissions":{"deploy":true}}}' \
     "$API/api/v1/keys"
   ```

   The response carries `token` **once**. Copy it straight into the GitHub
   secret in step 3; it is never retrievable again. Give it no expiry or a
   bounded one — either way, revoke it with `DELETE /api/v1/keys/{id}` the
   moment the pipeline is retired.

3. **Variables the release needs.** If the manifest lists
   `required_variables`, set them before the first activation (activation
   refuses with `422 missing_variables` otherwise). Secrets are write-only
   and are best set by hand rather than from CI:

   ```sh
   curl -fsS -X PATCH -H "Authorization: Bearer $HOST_KEY" \
     -H "Content-Type: application/json" \
     -d '{"variables":{"SMTP_PASSWORD":{"value":"...","secret":true}}}' \
     "$API/api/v1/apps/notes/variables"
   ```

4. **Certificates and DNS** for the app hostname: `<app>.<app base>`, e.g.
   `notes.apps.example.com`. The platform routes it immediately; the TLS
   certificate and the DNS record in front of it are yours to provide (see
   [`../../docs/reverse-proxy.md`](../../docs/reverse-proxy.md)).

### GitHub secrets and repository setup

Store these as **repository secrets** (Settings → Secrets and variables →
Actions) — not variables, not files in the repo:

| Secret | Value |
| --- | --- |
| `PLATFORM_API_URL` | management base URL, `https://manage.example.com` — **HTTPS only**, no trailing slash |
| `PLATFORM_APP_KEY` | the app key token from step 2 |
| `PLATFORM_APP_ID` | the pre-created app ID, e.g. `notes` |
| `PLATFORM_APP_HOSTNAME` | the hostname the app answers on, e.g. `notes.apps.example.com` |

If the app also needs the platform's bundled PocketBase version for its
manifest, read it once with `curl -fsS -H "Authorization: Bearer $KEY"
"$API/api/v1/info" | jq -r .pocketbase_version` and pin it in your
`manifest.json`; the manifest's `pocketbase` field must equal it exactly.

Then protect the trusted refs so only reviewed code can deploy:

- **Branch protection / rulesets on `main`**: require a pull request and at
  least one approving review, require the status checks to pass, and block
  force pushes and deletion.
- **Tag protection** (rulesets → target tags, pattern `v*`): restrict who may
  create them, and block updates and deletion. A release tag is a permanent
  claim, so protect it even though the platform treats re-tagging a moved
  version differently (see [code rollback vs data](#code-rollback-vs-data-restore)).
- **Environments (optional but recommended for live)**: create an environment
  named `production`, add the four secrets there instead, and add required
  reviewers. The `environment:` key is already in both templates; delete it
  if you do not want the approval gate.

The templates ask for `permissions: contents: read` and nothing else. They
need no `GITHUB_TOKEN` scope beyond reading the checkout, never push
anything back, and never write to the issue/PR API.

---

## 2. Runner reachability

The runner must be able to reach the management URL over HTTPS:

- **GitHub-hosted runners** (what the templates assume, `runs-on:
  ubuntu-24.04`) come from GitHub's published address ranges, so the
  platform must be reachable from the public internet, or at least from
  those ranges. GitHub publishes them at
  <https://api.github.com/meta> (`actions` keys). If the platform sits behind
  a corporate egress filter or an IP allow-list, add the ranges — or put the
  management hostname behind your normal VPN/zero-trust front door and let
  the runner use it there.
- **Self-hosted runners** are the alternative when the platform is private:
  set `runs-on` to your runner label(s). Keep the runner in the same trust
  boundary as the deploy key and do not let untrusted pull requests run on
  it (see [untrusted input](#do-not-mix-untrusted-prs-with-deployment-secrets)).
- **TLS**: use a certificate the runner trusts. Do not add `-k` /
  `--insecure`; the templates use `curl -fsS` so a broken chain fails the
  job instead of silently leaking the key to a downgraded connection.
- **No host key** ever goes to the runner. The app key is the whole
  credential: it acts on one app, cannot change host settings, and cannot
  create other apps or keys.

---

## 3. The app's own test and package commands

Both templates have exactly two marked blocks to adapt. Everything else —
the deploy steps — stays as written.

```yaml
      # --- APP: test command -----------------------------------------
      - name: Test
        run: npm ci && npm test          # ← your app's own test command
      # ---------------------------------------------------------------

      - name: Build the release ZIP
        run: |
          # --- APP: package command -----------------------------------
          # Write the bundle layout to $RUNNER_TEMP/... (see below).
          # ...
          # -------------------------------------------------------------
```

Substitution rules:

- **Test command.** Anything that exits non-zero on failure. It must not
  depend on the platform: the app is stock PocketBase, so the same command
  you run locally is the right one. If your tests need the platform's exact
  PocketBase version, download it in this step from the official site and
  run the tests against `./pocketbase`.
- **Package command.** It must produce a ZIP **at the path the workflow
  uploads**, containing `manifest.json` **at the ZIP root** and otherwise
  only the four supported entries:

  ```text
  manifest.json
  pb_hooks/          # *.pb.js
  pb_migrations/     # *.js
  pb_public/         # built static frontend
  ```

  Do **not** include `pb_data/`, `node_modules/`, symlinks or native
  binaries; the platform refuses them. The easiest correct command is the
  one in [`../package-release.sh`](../package-release.sh) (standard library
  only, deterministic output). The templates show three common variants:
  copy-and-zip, a frontend build into `pb_public/`, and a
  pre-built-assets download.

  `manifest.json` is part of the bundle:

  ```json
  {"version": "1.0.0", "pocketbase": "0.43.1", "required_variables": ["SMTP_PASSWORD"]}
  ```

  `version` is any safe tag (`[A-Za-z0-9][A-Za-z0-9._+-]*`, ≤ 64 chars, no
  `..`); it is **not** ordered, so pick a fresh tag for every change. The
  templates derive it from the tag name (`v1.4.0` → `1.4.0`) or from the
  commit (`0.0.0+<sha>`), and print it, so the tag and the release version
  stay easy to correlate.

> **Version reuse.** Re-uploading identical content under the same version
> is a safe no-op (`200`, `created: false`). The same version with
> *different* content is `409 version_conflict`: bump the version instead of
> deleting and re-pushing a tag. The `main` template derives the version from
> the commit, so every commit gets its own version automatically.

---

## 4. What the deploy steps do (exact API calls)

Both templates run these, in this order, with `set -euo pipefail`.

| Step | Request | Notes |
| --- | --- | --- |
| Identity check | `GET $API/api/v1/info` | Prints only `caller.scope.type` and `caller.scope.app`. Must report `app` and the configured app ID, otherwise the job stops before touching anything — a host key or a key for another app never gets used. |
| Version check | `GET /api/v1/info` → `pocketbase_version` | Compared to the ZIP's `manifest.json` `pocketbase`. A mismatch would be `422 incompatible_runtime` on upload; catching it here gives a clearer message. |
| Upload | `POST /api/v1/apps/$APP/releases`, `Content-Type: application/zip`, `--data-binary @release.zip` | `201` stored, `200` already present (idempotent), `409 version_conflict` different content under a used version. |
| Upload (opt-in note) | same request plus `-H "X-Release-Notes: …"` | D58. Optional; without it the request is exactly the one above. |
| Activate | `PUT /api/v1/apps/$APP/active`, JSON `{"version": "..."}` | Waits up to 58 s. `200` with `outcome` `activated` (done), `unchanged` (already live), `reverted` (new release failed, previous code restarted), `revert_failed` (both failed, app disabled), `failed` or `interrupted`. |
| 504 handling | `GET /api/v1/apps/$APP/active` | On `504 activation_timeout` the template polls up to 12 times, 5 s apart (≈ 60 s more), and matches `details.attempt_id` from the 504 against `intent.attempt_id` or `last.attempt_id` — never a blind retry of the PUT. |
| Verify | `GET /api/v1/apps/$APP/active` | Must show `active_version` equal to the deployed version and `in_progress: false`, with a final `last.outcome`. Anything else fails the job. |
| Diagnostics | `GET /api/v1/info`, `GET /api/v1/apps/$APP` | On failure only: the app's `state` (lifecycle, mode, health) and the redacted `errors[]` from the activation result. |
| Logs | `GET /api/v1/apps/$APP/logs?limit=50` | On failure only, host keys or app keys with Deploy. Secrets are redacted when written, so this is safe to read in a job log. |
| Smoke test | `GET https://$APP_HOSTNAME/` | Through the app's own hostname, so routing is exercised too. `503` `app_undeployed` / `app_unavailable` is reported as "not serving yet" with `Retry-After`, not as a crash. |

Responses are read with `python3`, never `jq`, so the only tool needed on
the runner is `curl` and a stock `python3` (both present on
`ubuntu-24.04`). Nothing is ever printed that could contain the key: no
`set -x`, no `curl -v`, no echoed headers. If a failed request's body might
mention a secret, only `error.code` and `error.details` are shown — the
platform never puts secret values in either.

Every request is made to `$PLATFORM_API_URL`, which the template refuses
unless it starts with `https://`. There is no other outbound host in the
workflow except `https://api.github.com` (addresses) and your app's own
hostname.

### Optional: attach a release note from CI (D58)

A release can carry a short plain-text note shown beside the version in the
dashboard. It is **opt-in**: leave the header out and the upload is exactly
the request in the table above. To attach a note, pass one more header to the
same call — nothing else changes, and the ZIP is never rebuilt for it:

```sh
# A release note is DATA. Take it from the ref message or commit subject,
# never from anything you would evaluate as shell.
subject="$(git log -1 --format=%s "$GITHUB_SHA")"           # one line, already
tag_message="$(git tag -l --format='%(contents:subject)' "$GITHUB_REF_NAME" 2>/dev/null || true)"
note="${tag_message:-$subject}"

printf '%s\n' "$note" > "$RUNNER_TEMP/notes.txt"
note="$(head -c 1000 "$RUNNER_TEMP/notes.txt" | tr -d '[:cntrl:]')"

if [ -n "$note" ]; then
  status="$(curl -sS --proto '=https' --max-time 180 -o "$out" -w '%{http_code}' \
    -X POST -H "Authorization: Bearer $key" -H "Content-Type: application/zip" \
    -H "X-Release-Notes: $note" \
    --data-binary "@$zip_path" "$api/api/v1/apps/$app/releases" || echo 000)"
else
  status="$(curl -sS --proto '=https' --max-time 180 -o "$out" -w '%{http_code}' \
    -X POST -H "Authorization: Bearer $key" -H "Content-Type: application/zip" \
    --data-binary "@$zip_path" "$api/api/v1/apps/$app/releases" || echo 000)"
fi
```

Rules that keep it safe, and that this snippet follows:

- **The note is data.** It is stored and displayed verbatim; the platform
  never renders it as Markdown/HTML and never evaluates it. Treat the
  variable the same way: quote it, never `eval` it, never build a command
  line out of it. `-H "X-Release-Notes: $note"` is the only place it goes.
- **One line, bounded.** Trim to at most 1000 characters and strip control
  characters (a newline in a header value would be refused by any HTTP
  stack). `400 release_notes_invalid` is the platform's answer to anything
  outside the rule; blank means no note.
- **Never on a retry of a stored version.** Notes are write-once: an
  identical re-upload returns `200 created: false` with the note stored the
  first time, so a re-run can never silently rewrite the history of a version
  that is already there. If the message changed, publish a new version.
- **No secrets in notes.** A tag message is public in the repository anyway,
  but do not splice anything from the environment into it.

The templates here stay as they are: this example is opt-in and is not wired
into them, so nothing about the pinned acceptance run below changes.

---

## 5. Concurrency behaviour

Both templates declare a concurrency group on the **app ID**:

```yaml
concurrency:
  group: app-deploy-${{ github.repository_id }}-<app-id>
  cancel-in-progress: false
```

That gives three properties:

- **No overlapping deploys.** A second run waits instead of racing. The
  platform would also refuse a second activation with `409
  operation_in_progress`, but serializing in the workflow means the waiting
  run deploys its own version afterwards, rather than failing.
- **Nothing is ever cancelled.** `cancel-in-progress: false` matters: an
  activation that has already entered maintenance **keeps the app's lock
  until it finishes**. Cancelling the job does not stop the platform's
  work — it only throws away the job that would have reported the result, and
  the app keeps running whatever activation was mid-flight. A cancelled
  GitHub run can therefore look failed while the release is live.
- **Queued runs are ordered by arrival.** If you prefer "latest commit wins",
  set `cancel-in-progress: true` **only** for runs that have not started
  deploying — the templates deliberately do not do this. A pragmatic
  alternative keeps it simple: leave `false`, and let the newest run deploy
  last.

If several apps deploy from one repository, give each its own workflow file
with its own app ID in the group; different apps do not serialize against
each other on the platform either.

---

## 6. Code rollback vs data restore

Read this before your first release that ships a migration.

**Activation failure is handled for you.** If the new release does not come
up healthy, the platform stops it and starts the previous release once —
**code only**. The API reports `outcome: reverted` and
`data_may_have_changed: true`:

- Release files are swapped back. The old code runs again.
- **Migrations that already ran are never undone.** PocketBase's `pb_data`
  moved forward and stays there. If the new migration dropped a column or
  reformatted values, the old code now runs against the new schema.
- If the revert also fails, the app is **disabled** (`revert_failed`) and
  stays disabled until a host key changes `PLATFORM_MODE`. The workflow
  cannot do that — app keys cannot write `PLATFORM_*`.

**Rolling back a version on purpose** is just another activation — activate
the earlier version (`PUT /api/v1/apps/{id}/active` with that version). It is
still a *code* rollback, with the same caveat: data is not rewound. Deleting
an old release (`DELETE /api/v1/apps/{id}/releases/{version}`) removes the
option to roll back to it, so keep at least the previous known-good version
stored. An app key can delete releases, so do not wire that into CI by
accident.

**Restoring data is a different operation with a different key.** A
portable backup is taken with `POST /api/v1/apps/{id}/export` (host key,
passphrase 16–1024 UTF-8 bytes) and restored with `POST /api/v1/imports`
(host key) into an app; export and import are **host-only** and deliberately
not available to a deploy key. That is the right boundary: a CI pipeline
that can silently overwrite production data on a failed deploy is a
foot-gun, and the platform does not offer it.

So, for any release that ships a migration:

1. **Export before the deploy** (host key, operator-run, kept off the
   runner), and keep the previous release version stored.
2. **Write migrations the previous version can tolerate**, or that are safe
   to re-run: additive changes (new tables, new optional fields) roll back
   cleanly in code; destructive ones (dropped columns, rewritten values) do
   not.
3. If a destructive migration must go out, treat "roll back" as
   **restore a backup into a fresh app**, not "activate the old version":
   the code reverted cleanly but the data did not follow.
4. Two-step changes are your friend: (a) deploy code that writes both the
   old and new shape and ships the additive migration; (b) in a later
   deploy, stop writing the old shape and drop it once the previous release
   is no longer a rollback candidate.

---

## 7. Untrusted input and secret hygiene

- **Do not mix untrusted pull-request steps with deployment secrets.** The
  templates only run on `push` to a `v*` tag or on `push` to `main`, both of
  which require write access to the repository. Do not add a `pull_request`
  trigger to a workflow that holds `PLATFORM_APP_KEY`: a fork PR can change
  the test or package command, and secrets *are* passed to fork-triggered
  `pull_request` runs in some configurations. If you want a CI check on PRs,
  keep it in a separate workflow with no deployment secrets.
- **Never print the key** — no `set -x` in deploy steps, no `curl -v`, no
  `env` dumps, no `grep` over the secret. The templates keep the token in a
  shell variable passed to `curl` through a quoted `-H` argument.
- **Environment, not `with:`.** Do not pass the key as an action input; env
  vars are marked secret and are masked by Actions, inputs show up in the
  workflow log structure. (GitHub masks secret values in logs either way —
  treat masking as a backstop, not a strategy.)
- **Keep the artifact local.** The ZIP is built into `$RUNNER_TEMP` and
  sent only to `$PLATFORM_API_URL`. Do not upload it as a workflow artifact
  unless you intend to publish your app's source to every run's artifacts.
- **Pinned tooling.** The templates use official `actions/checkout@v4` and,
  for pre-built assets, `actions/download-artifact@v4` only; no third-party
  action ever sees the key. Pin them further (full commit SHA) if your policy
  requires it.

---

## 8. Troubleshooting

| Symptom | Meaning | What to do |
| --- | --- | --- |
| `identity check failed` | The key is not an app key, or is scoped to another app. | Re-issue the app key; check the value in `PLATFORM_APP_KEY`. |
| `401` on any call | Key revoked, expired or mistyped. | Issue a new deploy key and update the secret. |
| `404 app_not_found` | Wrong `PLATFORM_APP_ID`, or the key is for another app (an app key always sees `404`, never `403`). | Fix the secret; create the app first if it is missing. |
| `409 version_conflict` | This version is already stored with different content. | Bump the version (or push a new tag). |
| `422 incompatible_runtime` | `manifest.json` `pocketbase` differs from the platform's bundled version. | Match `/api/v1/info` → `pocketbase_version`. |
| `422 missing_variables` | `required_variables` are not all set. | Set them with a host key; see step 3. |
| `422 activation_failed`, `outcome: reverted` | The new release failed to start; the previous code is running again. | Read `details.errors[].message` (PocketBase output excerpt) and the job's logs step. |
| `422 activation_failed`, `outcome: revert_failed` | Both releases failed; the app is **disabled**. | A host key must fix it and change `PLATFORM_MODE` back. |
| `409 operation_in_progress` | Something else is operating on the app (another run, a dashboard action, a variable restart). | Wait and re-read `GET /active`; the workflow's concurrency group prevents the common case. |
| `503 capacity` | No worker slot free to validate the release. | Retry the job later; nothing was changed. |
| `504 activation_timeout` | The platform is still working. | The template already polls `GET /active` for the matching `attempt_id`; do not re-run the PUT by hand blindly. |
| Smoke test `503 app_undeployed` | Activation did not complete. | Check `GET /active` and the app state. |
| Smoke test `503 app_unavailable` | The app is cooling down after failed starts. | Fix the release; a restart, activation or variable change by a host key clears the cooldown. |

## 9. Checking the templates

The templates are inert here: the `.yml.template` suffix means GitHub never
runs them, so this repository's CI is unaffected by them.

- **Syntax.** Both files are plain YAML with no anchors, aliases or
  multi-document streams. A YAML parser reports the `on:` trigger under the
  boolean key `true` (that is standard YAML 1.2; GitHub Actions takes the
  unquoted form literally).
- **API shape.** Every request in the templates is one contract operation
  with the payload the template sends:

  | Request | Operation | Payload / what it reads |
  | --- | --- | --- |
  | `GET /api/v1/info` | `getInfo` | none; `caller.scope`, `pocketbase_version` |
  | `POST /api/v1/apps/{id}/releases` | `uploadRelease` | raw ZIP, `Content-Type: application/zip` |
  | `PUT /api/v1/apps/{id}/active` | `activateRelease` | `{"version": "<version>"}` |
  | `GET /api/v1/apps/{id}/active` | `getActive` | none; `active_version`, `in_progress`, `intent`, `last` |
  | `GET /api/v1/apps/{id}` | `getApp` | none; `state` |
  | `GET /api/v1/apps/{id}/logs?limit=50` | `getLogs` | none; `entries` |

  All six accept an app key with Deploy, on its own app only (any other app
  is `404 app_not_found`; host-only routes are `403 forbidden_scope`).
  Upload answers `201`/`200`/`409`/`413`/`422`/`503`; activation answers `200`
  with `outcome`, `409 operation_in_progress`, `422 activation_failed`, `503
  capacity`, or `504 activation_timeout`.
- **When you adapt them.** Replace only the two marked APP blocks (section
  3), then re-check: `manifest.json` at the ZIP root; the version matches
  `^[A-Za-z0-9][A-Za-z0-9._+-]{0,63}$` with no `..`; nothing echoes the key
  and no `set -x`; `PLATFORM_API_URL` stays `https://`.

## 10. One-time acceptance run

These templates have not been run against a live platform from this
repository. Accept them once, by hand, with synthetic data:

1. Create app `notes` and a Deploy-only key for it (section 1); set the four
   repository secrets.
2. Fill in the two APP blocks in a copy of the tag template, commit it on a
   protected ref.
3. Push tag `v0.0.1`. Expect: Test → Build → upload `201` → activation
   `activated` → verified `active_version` → smoke test `200`. Independently,
   `GET /api/v1/apps/notes/active` shows `0.0.1` with `last.outcome:
   activated`.
4. Push `v0.0.2` while the first run is still going. Expect the second run
   to **wait** in the queue and then deploy: two sequential activations, no
   `409 operation_in_progress`, and the first run not cancelled.
5. Ship a deliberately broken release (a hook that throws at load). Expect
   `422 activation_failed` with `outcome: reverted`, the previous code
   serving again, a red job, the start errors and logs in the job output, and
   the "data may have changed" warning.
6. Repeat with the `main` template: one commit deploys; a newer commit pushed
   during the run is reported as `superseded` (when `GITHUB_TOKEN` is
   available) and deploys on its own run.
7. As a last check, break the key on purpose: the next run must fail at the
   identity step having made no change.
