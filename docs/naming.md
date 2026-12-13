# Naming table

The product name is a **working title** and may change. Every name that
depends on it is a single constant, changeable in one place. Docs, the
OpenAPI contract and the skill doc use neutral terms (*the platform*) and the
symbolic names below, never the literal values.

## Rules

- Code defines every constant below exactly once, in one module (Phase 1:
  `src/naming.rs` in the gateway crate; the launcher receives values as
  arguments, never its own copy). Everything else derives from them.
- The literal working-title string may appear only in: this table, that one
  module, and the image/Compose name in packaging (which reads it from the
  same place in Phase 8). `scripts/check-naming.py` enforces this.
- Docs write operator variables as `<ENV>_NAME` (e.g. `<ENV>_BOOTSTRAP_KEY`).
  The served skill doc and OpenAPI description are rendered with the real
  prefix substituted at build time from the constant; the checked-in sources
  keep the `<ENV>` placeholder.

## Constants

| Constant | Current value | Used for | Fixed by |
| --- | --- | --- | --- |
| `PRODUCT_NAME` | `Esky` | Display name in `/api/v1/info`, dashboard title, log banner | Phase 0 |
| `BINARY_NAME` | `esky` | Gateway executable name, process title | Phase 0 |
| `LAUNCHER_NAME` | `${BINARY_NAME}-launcher` | Sandbox launcher executable (derived) | Phase 0 |
| `ENV_PREFIX` (`<ENV>`) | `ESKY` | Operator env vars `<ENV>_*` (table below) | Phase 0 |
| `IMAGE_NAME` | `esky` | Local image / Compose service name | Phase 0 |
| `KEY_TOKEN_PREFIX` | `esky` | Prefix of generated API keys `<prefix>_<43 chars>`, aids secret scanning | Phase 0 |
| `SESSION_COOKIE` | `__Host-esky_session` (secure) / `esky_session` (insecure mode) | Dashboard session cookie | Phase 0 |
| `SKILL_NAME` | `pocketbase-hosting` | `name:` in `/SKILL.md` front matter (neutral, not product-derived) | Phase 0 |
| `PLATFORM_DB_FILE` | `platform.db` | Platform DB under the data dir | Spec (fixed) |
| `MANIFEST_FILE` | `manifest.json` | Release manifest at archive root | Spec (fixed) |
| `RESERVED_VAR_PREFIX` | `PLATFORM_` | Reserved app-variable prefix (platform settings) | Spec (fixed) |
| `WORKER_ADDRESS_HEADER` | `Remote-Address` | Gateway-owned header that carries the resolved client address to a worker (D43) | Phase 3 follow-up |
| `ENCRYPTION_KEY_FILE` | `platform.key` | Generated secret-encryption key under the data dir (mode `0600`, D12) | Phase 0 |
| `BACKUP_DIR` | `backups` | The platform's private backup directory under the data dir (`<data>/backups/<app>/<trigger>/<id>.zip`, D59) | Phase 11 |
| `BACKUP_METADATA_FILE` | `backup.json` | Metadata entry inside every backup archive (D59) | Phase 11 |
| `LOCK_FILE` | `.platform.lock` | Singleton advisory lock under the data dir | Phase 0 |
| `EXPORT_MANIFEST_FILE` | `export.json` | Metadata file inside an export archive | Phase 0 |
| `API_BASE` | `/api/v1` | Management API base path | Spec (fixed) |
| `DISCOVERY_PATHS` | `/api/v1/info`, `/openapi.json`, `/SKILL.md` | Discovery on the management host | Spec (fixed) |
| `CSRF_HEADER` | `X-CSRF-Token` | Session CSRF header (neutral) | Phase 0 |
| `CONTAINER_UID` | `10001` | Non-root runtime UID/GID (the gateway's early bootstrap drops to this pair and verifies it before serving) | Phase 0 (from spike) |
| `DASHBOARD_PATH` | `/` | Management dashboard document (management host only) | Phase 7 |
| `DASHBOARD_CONFIG_SCRIPT_PATH` / `DASHBOARD_SCRIPT_PATH` / `DASHBOARD_API_SCRIPT_PATH` / `DASHBOARD_STYLE_PATH` | `/assets/config.js`, `/assets/app.js`, `/assets/api.js`, `/assets/app.css` | Dashboard static assets | Phase 7 |

## Operator environment variables

All are read once at start. Unknown `<ENV>_*` variables are a startup error
(typo protection). Nothing else in the process environment is read.

| Variable | Default | Meaning |
| --- | --- | --- |
| `<ENV>_ISOLATION` | `auto` | Worker isolation policy (D49). Also accepts `standard` or `strict`. |
| `<ENV>_DATA_DIR` | `/data` | The single bind mount. |
| `<ENV>_LISTEN` | `0.0.0.0:8080` | Main (app traffic) listener. |
| `<ENV>_MANAGEMENT_LISTEN` | unset = shared | Optional separate management listener. |
| `<ENV>_MANAGEMENT_HOST` | **required** | Dedicated management hostname (FQDN). |
| `<ENV>_CONSOLE_HOST` | unset = console off | Optional hostname (FQDN) of the host-only PocketBase console origin (D71). Must differ from the management host and from every app hostname; served on the listener that serves the management host and never routed to an app. |
| `<ENV>_BOOTSTRAP_KEY` | unset | First-start host key; ignored after that first registration (D3), regardless of other keys. |
| `<ENV>_MANAGEMENT_KEY` | unset | Standalone host key applied on every start; replaces only its own key row (D45). Empty or malformed values fail startup. |
| `<ENV>_ENCRYPTION_KEY` | unset (or empty) = generated file | Operator-supplied 32-byte key, base64url (D12). A non-empty value is authoritative and is never written to disk. |
| `<ENV>_TRUSTED_PROXIES` | empty | Comma-separated CIDRs whose forwarding headers are trusted. |
| `<ENV>_COOKIE_SECURE` | `true` | `false` only for plain-HTTP local testing (D10). |

Host-level settings that may change at runtime (base domain, worker cap,
storage floor, log retention, and `scheduled_jobs_may_sleep`, D36) live in
the platform DB, not env vars; the reserved prefix (`<ENV>_`) applies only to
startup-only operator variables.
