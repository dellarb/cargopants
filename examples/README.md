# Examples

Runnable, synthetic-only examples for the management API and the dashboard.
You need only the management URL and a host key — no CLI or MCP.

| File | What it shows |
| --- | --- |
| [`curl-workflow.sh`](curl-workflow.sh) | The full agent flow: identity check, optional base domain, app provisioning, variables (including a write-only secret), release upload, activation, status and logs, plus export and delete commands to run deliberately. |
| [`package-release.sh`](package-release.sh) | Packages [`example-app/`](example-app/) into a release ZIP with `manifest.json` at the root. |
| [`example-app/`](example-app/) | A minimal stock PocketBase app: manifest, one hook (`/api/hello` reads `EXAMPLE_GREETING`), one static page. |

## Try it

```sh
examples/package-release.sh            # writes examples/release.zip
export API=https://manage.example.com  # your management URL (behind your TLS proxy)
export KEY=...                         # a host key, from your credential store
export SUPERUSER_PASSWORD=...          # 8-71 chars; sent once, never stored by the platform
./examples/curl-workflow.sh
```

Set `BASE_DOMAIN` before running if your apps use `{id}.#` hostnames and the
host has no base domain yet; give the app a full hostname instead otherwise.
The manifest's `pocketbase` field must equal the platform's bundled version
(check `GET /api/v1/info` → `pocketbase_version`); a contract test keeps the
example in step with `pocketbase.lock`.

## Dashboard equivalent

Everything above also works in the browser dashboard served at the
management URL root (`/`): sign in with the host key, then use Apps (create,
upload, activate, variables/settings, logs, export/import, danger-zone
delete), Host (settings, live status, honest limit kinds) and Keys (create
with the token shown once, revoke). The authoritative API behaviour is the
served agent guide — `GET /SKILL.md` on your management host — and the
contract at `/openapi.json`.
