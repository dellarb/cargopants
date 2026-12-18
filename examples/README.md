# Examples

Runnable, synthetic-only examples for the management API and the dashboard.
You need only the management URL and a host key — no CLI or MCP.

| File | What it shows |
| --- | --- |
| [`curl-workflow.sh`](curl-workflow.sh) | The full agent flow: identity check, optional base domain, app provisioning, variables (including a write-only secret), release upload, activation, status and logs, plus export and delete commands to run deliberately. |
| [`package-release.sh`](package-release.sh) | Packages [`example-app/`](example-app/) into a release ZIP, tar.gz or tar with `manifest.json` at the root (output suffix chooses the format). |
| [`example-app/`](example-app/) | A minimal stock PocketBase app: manifest, one hook (`/api/hello` reads `EXAMPLE_GREETING`), one static page. |
| [`github-actions/`](github-actions/README.md) | Inert, copyable GitHub Actions templates: deploy on a `v*` release tag (recommended for live) or on every green push to `main`, using a deploy-only app key. |
| [`github-actions/` §4 note snippet](github-actions/README.md#optional-attach-a-release-note-from-ci-d58) | One opt-in snippet that attaches a release note from CI (`X-Release-Notes`), taking a commit tag message or commit subject as **data**, never as shell. |

## Try it

```sh
examples/package-release.sh            # writes examples/release.zip
export API=https://manage.example.com  # your management URL (behind your TLS proxy)
export KEY=...                         # a host key, from your credential store
export SUPERUSER_PASSWORD=...          # 8-71 chars; sent once, never stored by the platform
./examples/curl-workflow.sh
```

The app is served at `<id>.<app base>` (the management hostname is the base
unless you set `BASE_DOMAIN`, the optional app base).
The manifest's `pocketbase` field must equal the app's pinned runtime
version (check `GET /api/v1/info` → `pocketbase_version`); a contract test
keeps the example in step with the newest version in `pocketbase.lock`.

## Dashboard equivalent

Everything above also works in the browser dashboard served at the
management URL root (`/`): sign in with a host key, then use **Apps** (New
app; an app page with **Releases**, **Settings**, **Variables**, **Backups**,
**Scheduled jobs**, **Superusers** and **Logs** tabs, and a danger zone to
delete), **Host** (host settings, live status with each limit's true
enforcement kind, notifications) and **Keys** (App keys and Host Admin Keys:
create with the token shown once, edit, rotate, revoke). The authoritative API
behaviour is the served agent guide — `GET /SKILL.md` on your management host
— and the contract at `/openapi.json`.
