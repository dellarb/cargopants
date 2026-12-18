//! The single home of every name that depends on the product's working title
//! (docs/naming.md). Everything else derives from these constants. The literal
//! title may appear in this file and nowhere else in the code.

pub const PRODUCT_NAME: &str = "Esky";
pub const BINARY_NAME: &str = "esky";
/// Sandbox launcher executable, derived from `BINARY_NAME`.
pub const LAUNCHER_NAME: &str = concat!("esky", "-launcher");
/// Operator environment variable prefix; variables are `<ENV_PREFIX>_NAME`.
pub const ENV_PREFIX: &str = "ESKY";
pub const IMAGE_NAME: &str = "esky";
/// Generated API keys look like `<KEY_TOKEN_PREFIX>_<43 base64url chars>`.
pub const KEY_TOKEN_PREFIX: &str = "esky";
pub const SESSION_COOKIE_SECURE: &str = "__Host-esky_session";
pub const SESSION_COOKIE_INSECURE: &str = "esky_session";
/// D76: the host's native-admin grant cookie on an app hostname.
pub const ADMIN_GRANT_COOKIE_SECURE: &str = "__Host-esky_admin_grant";
pub const ADMIN_GRANT_COOKIE_INSECURE: &str = "esky_admin_grant";
/// Spike only (opt-in `ADMIN_HANDOFF`): gateway-only path on an app hostname where a live
/// D76 grant is exchanged for a short-lived native superuser session in the stock UI.
pub const ADMIN_HANDOFF_PATH: &str = "/_/handoff/start";
/// The worker environment names the gateway sets for the host-owned PocketBase handoff hook.
/// `PB_ADMIN_HANDOFF_KEY` is a per-start random nonce; `PB_ADMIN_HANDOFF_SUBJECT` is the record
/// id of the superuser the token is minted for. Neither can be set as an app variable.
pub const ADMIN_HANDOFF_KEY_ENV: &str = "PB_ADMIN_HANDOFF_KEY";
pub const ADMIN_HANDOFF_SUBJECT_ENV: &str = "PB_ADMIN_HANDOFF_SUBJECT";
/// The header the gateway sends with its server-side call to the host-owned handoff hook.
pub const ADMIN_HANDOFF_HEADER: &str = "X-PB-Handoff";
/// The host-owned hook file composed next to the cron hooks (launcher/cron).
pub const ADMIN_HANDOFF_HOOK: &str = "_platform_admin_handoff.pb.js";
pub const SKILL_NAME: &str = "pocketbase-hosting";

// Names fixed by the spec (not product-derived).
pub const PLATFORM_DB_FILE: &str = "platform.db";
pub const MANIFEST_FILE: &str = "manifest.json";
pub const RESERVED_VAR_PREFIX: &str = "PLATFORM_";
/// D74: the reserved domain of every app's managed PocketBase identity, whose
/// local part is `<BINARY_NAME>-managed-<32 hex chars>`.
pub const MANAGED_IDENTITY_DOMAIN: &str = "platform.invalid";
pub const ENCRYPTION_KEY_FILE: &str = "platform.key";
/// D59: the platform's private backup directory under the data dir (`<data>/backups`),
/// outside every app directory and every backup input.
pub const BACKUP_DIR: &str = "backups";
/// D59/D80: the metadata entry inside every archive.
pub const BACKUP_METADATA_FILE: &str = "backup.json";
pub const LOCK_FILE: &str = ".platform.lock";
pub const API_BASE: &str = "/api/v1";
pub const INFO_PATH: &str = "/api/v1/info";
pub const OPENAPI_PATH: &str = "/openapi.json";
pub const SKILL_PATH: &str = "/SKILL.md";
pub const CSRF_HEADER: &str = "X-CSRF-Token";
/// Optional plain-text release note on `POST /apps/{id}/releases` (D58).
pub const NOTES_HEADER: &str = "X-Release-Notes";
/// Dashboard document and its static assets, served on the management host only.
pub const DASHBOARD_PATH: &str = "/";
pub const DASHBOARD_CONFIG_SCRIPT_PATH: &str = "/assets/config.js";
pub const DASHBOARD_SCRIPT_PATH: &str = "/assets/app.js";
pub const DASHBOARD_API_SCRIPT_PATH: &str = "/assets/api.js";
pub const DASHBOARD_STYLE_PATH: &str = "/assets/app.css";
pub const CONTAINER_UID: u32 = 10001;

/// `<ENV_PREFIX>_<suffix>`.
pub fn env_name(suffix: &str) -> String {
    format!("{ENV_PREFIX}_{suffix}")
}

/// D72: the worker environment variable that publishes the app's primary public URL,
/// `<ENV_PREFIX>_PUBLIC_URL_PRIMARY`. The launcher is built with this exact name
/// (`PUBLIC_URL_ENV` in `gateway names`), so C never spells the product.
pub fn public_url_env() -> String {
    env_name("PUBLIC_URL_PRIMARY")
}

/// `KEY=value` lines for packaging scripts and the test harness
/// (`gateway names`). The only way non-Rust code learns these values.
pub fn render_names() -> String {
    let rows = [
        ("PRODUCT_NAME", PRODUCT_NAME),
        ("BINARY_NAME", BINARY_NAME),
        ("LAUNCHER_NAME", LAUNCHER_NAME),
        ("ENV_PREFIX", ENV_PREFIX),
        ("IMAGE_NAME", IMAGE_NAME),
        ("KEY_TOKEN_PREFIX", KEY_TOKEN_PREFIX),
        ("SESSION_COOKIE_SECURE", SESSION_COOKIE_SECURE),
        ("SESSION_COOKIE_INSECURE", SESSION_COOKIE_INSECURE),
        ("ADMIN_GRANT_COOKIE_SECURE", ADMIN_GRANT_COOKIE_SECURE),
        ("ADMIN_GRANT_COOKIE_INSECURE", ADMIN_GRANT_COOKIE_INSECURE),
        ("CSRF_HEADER", CSRF_HEADER),
        ("NOTES_HEADER", NOTES_HEADER),
        ("PLATFORM_DB_FILE", PLATFORM_DB_FILE),
        ("ENCRYPTION_KEY_FILE", ENCRYPTION_KEY_FILE),
        ("BACKUP_DIR", BACKUP_DIR),
        ("BACKUP_METADATA_FILE", BACKUP_METADATA_FILE),
        ("LOCK_FILE", LOCK_FILE),
    ];
    let public_url_env = public_url_env();
    rows.iter()
        .copied()
        .chain([("PUBLIC_URL_ENV", public_url_env.as_str())])
        .map(|(k, v)| format!("{k}={v}\n"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launcher_name_derives_from_binary_name() {
        assert_eq!(LAUNCHER_NAME, format!("{BINARY_NAME}-launcher"));
    }

    #[test]
    fn env_names_use_the_prefix() {
        assert_eq!(env_name("DATA_DIR"), format!("{ENV_PREFIX}_DATA_DIR"));
    }
}
