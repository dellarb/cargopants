# Naming table

The product is called **Cargo Pants**. That name is final. Human-readable docs use it; technical
names use `cargopants`. The specification, the OpenAPI contract and the agent guide say *the
platform*, so agents need no product name.

## Rules

- Code defines every constant below exactly once, in one module
  (`src/naming.rs` in the gateway crate; the launcher receives values as
  arguments, never its own copy). Everything else derives from them. One
  exception: `WORKER_ADDRESS_HEADER` and its lowercase twin are defined in
  `src/access.rs`, beside the D43 policy that consumes them.
- The product's earlier name may appear only in this table and that module, as
  the prefix of keys that still work. `tests/test_contract.py::test_naming_rule`,
  run through `scripts/check.sh`, enforces this.
- D115: the neutral gateway executable (`BINARY_NAME`, `gateway`) and the
  branded process title (`PROCESS_TITLE`, `cargopants`) are separate constants.
  The process title, the `--version` product line and generated managed
  identity emails derive from `PROCESS_TITLE`; keys issued under the earlier
  name's prefix (`LEGACY_KEY_TOKEN_PREFIXES`) keep authenticating and keep
  being redacted, because lookup is by SHA-256 and the prefix is only a shape
  hint. D116 drops the operator environment prefix altogether: bare variable
  names (`MANAGEMENT_HOST`, …), and the retired
  prefixed names are ignored, so an env file is edited once with its image.
- D116: operator variables have bare, unprefixed names (e.g. `MANAGEMENT_KEY`);
  docs and the contract spell them out. The cookie name is the one placeholder
  (`"SESSION_COOKIE"`) substituted at serve time from the naming constants.

## Constants

| Constant | Current value | Used for | Fixed by |
| --- | --- | --- | --- |
| `PRODUCT_NAME` | `Cargo Pants` | Display name in `/api/v1/info`, dashboard title, log banner | Contract set |
| `BINARY_NAME` | `gateway` | Gateway executable basename (neutral, not product-derived) | Contract set |
| `PROCESS_TITLE` | `cargopants` | Branded process title (`PR_SET_NAME`), `--version` product line, managed-identity email prefix (D115) | Contract set |
| `LAUNCHER_NAME` | `${PROCESS_TITLE}-launcher` | Sandbox launcher executable (derived) | Contract set |
| `IMAGE_NAME` | `cargopants` | Local image name; the Compose files default `PLATFORM_IMAGE` to `<IMAGE_NAME>:runtime` | Contract set |
| `KEY_TOKEN_PREFIX` | `cargopants` | Prefix of generated API keys `<prefix>_<43 chars>`, aids secret scanning | Contract set |
| `LEGACY_KEY_TOKEN_PREFIXES` | `esky` | The earlier name's key prefix, still authenticating and redacted (D115) | D4, D115 |
| `SESSION_COOKIE_SECURE` | `__Host-cargopants_session` | Dashboard session cookie (secure mode) | D10 |
| `SESSION_COOKIE_INSECURE` | `cargopants_session` | Dashboard session cookie (plain-HTTP local mode) | D10 |
| `ADMIN_GRANT_COOKIE_SECURE` | `__Host-cargopants_admin_grant` | Native-admin grant cookie on an app hostname (secure mode) | D76 |
| `ADMIN_GRANT_COOKIE_INSECURE` | `cargopants_admin_grant` | Native-admin grant cookie (plain-HTTP local mode) | D76 |
| `SKILL_NAME` | `pocketbase-hosting` | `name:` in `/SKILL.md` front matter (neutral, not product-derived) | Contract set |
| `PLATFORM_DB_FILE` | `platform.db` | Platform DB under the data dir | Spec (fixed) |
| `MANIFEST_FILE` | `manifest.json` | Release manifest at archive root | Spec (fixed) |
| `RESERVED_VAR_PREFIX` | `PLATFORM_` | Reserved app-variable prefix (platform settings) | Spec (fixed) |
| `MANAGED_IDENTITY_DOMAIN` | `platform.invalid` | Domain of every app's generated managed PocketBase identity, `<PROCESS_TITLE>-managed-<32 hex>@<domain>` (D42, D70, D75, D115) | Spec (fixed) |
| `WORKER_ADDRESS_HEADER` | `Remote-Address` | Gateway-owned header that carries the resolved client address to a worker (D43) | D43 |
| `ENCRYPTION_KEY_FILE` | `platform.key` | Generated secret-encryption key under the data dir (mode `0600`, D12) | D12 |
| `BACKUP_DIR` | `backups` | The platform's private backup directory under the data dir (`<data>/backups/<app>/<trigger>/<id>.zip`, D59) | D59 |
| `BACKUP_METADATA_FILE` | `backup.json` | Metadata entry inside every archive (D59, D80) | D80 |
| `LOCK_FILE` | `.platform.lock` | Singleton advisory lock under the data dir | Contract set |
| `API_BASE` | `/api/v1` | Management API base path | Spec (fixed) |
| `DISCOVERY_PATHS` | `/api/v1/info`, `/openapi.json`, `/SKILL.md`, `/SKILL-reference.md` | Discovery on the management host | Spec (fixed) |
| `CSRF_HEADER` | `X-CSRF-Token` | Session CSRF header (neutral) | D10 |
| `NOTES_HEADER` | `X-Release-Notes` | Optional plain-text release note on release upload (D58) | D58 |
| `PUBLIC_URL_PRIMARY` | — | Worker env var told the app's primary public URL at each start (D72, D116: unprefixed) | D72 |
| `CONTAINER_UID` | `10001` | Non-root runtime UID/GID (the gateway's early bootstrap drops to this pair and verifies it before serving) | Contract set (spike baseline) |
| `DASHBOARD_PATH` | `/` | Management dashboard document (management host only) | D10 |
| `DASHBOARD_CONFIG_SCRIPT_PATH` / `DASHBOARD_SCRIPT_PATH` / `DASHBOARD_API_SCRIPT_PATH` / `DASHBOARD_STYLE_PATH` | `/assets/config.js`, `/assets/app.js`, `/assets/api.js`, `/assets/app.css` | Dashboard static assets | D10 |
| `DASHBOARD_BRAND_PREFIX` / `DASHBOARD_FAVICON_PATH` | `/assets/brand/`, `/favicon.ico` | Brand images, favicons and the generated web manifest (its name is `PRODUCT_NAME`) | D117 |
| `DASHBOARD_SAMPLE_PATH` | `/assets/sample-app.zip` | The embedded sample app as a release ZIP | D139 |

## Operator environment variables

All are read once at start. Nothing else in the process environment is read
(D116: bare names; an unknown name passed to the config loader is an error, but
unrelated process variables and retired prefixed names are ignored).

| Variable | Default | Meaning |
| --- | --- | --- |
| `ISOLATION` | `auto` | Worker isolation policy (D49). Also accepts `standard` or `strict`. |
| `APPS_CUSTOM_RUNTIME` | `false` | `true` lets Host settings and each app's switch permit custom PocketBase releases (D135). |
| `DATA_DIR` | `/data` | The single bind mount. |
| `LISTEN` | `0.0.0.0:8080` | Main (app traffic) listener. |
| `MANAGEMENT_LISTEN` | unset = shared | Optional separate management listener. |
| `MANAGEMENT_HOST` | `manage.localhost` | Dedicated management hostname (FQDN). The default works only from the machine itself (D139). |
| `MANAGEMENT_KEY` | unset | Standalone host key applied on every start; replaces only its own key row (D45). Unset on a new install, one is generated and printed once in the log (D139). Empty or malformed values fail startup. Replaces the retired `BOOTSTRAP_KEY` (D122). |
| `ENCRYPTION_KEY` | unset (or empty) = generated file | Operator-supplied 32-byte key, base64url (D12). A non-empty value is authoritative and is never written to disk. |
| `TRUSTED_PROXIES` | empty; `compose.yaml` sets `gateway` | Comma-separated addresses or CIDRs whose `X-Forwarded-For` is believed. `gateway` means the container's default gateway: a proxy on the Docker host, through a port published on `127.0.0.1` (D132). |
| `COOKIE_SECURE` | `false` | `true` behind an HTTPS reverse proxy: cookies become Secure and `__Host-` named (D10, D128). |

Host-level settings that may change at runtime (base domain, worker cap,
storage floor, app request body limit D90, log retention, `scheduled_jobs_may_sleep` D36, and the unknown-host redirect URLs D88) live in
the platform DB, not env vars; `PLATFORM_` is the reserved prefix of app
variables and settings, not of the operator environment.
