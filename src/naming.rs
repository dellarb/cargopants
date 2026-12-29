//! The single home of every name derived from the product name (docs/internals/naming.md).
//! Code takes the name from here and never spells it.

pub const PRODUCT_NAME: &str = "Cargo Pants";
/// Gateway executable basename: neutral, not product-derived (`gateway`).
pub const BINARY_NAME: &str = "gateway";
/// D115: the branded process title (`PR_SET_NAME`), the `--version` product
/// line and the prefix of generated managed-identity emails. Independent of
/// the neutral executable name above.
pub const PROCESS_TITLE: &str = "cargopants";
/// Sandbox launcher executable, derived from `PROCESS_TITLE`.
pub const LAUNCHER_NAME: &str = concat!("cargopants", "-launcher");
/// Local image name; the Compose files default `PLATFORM_IMAGE` to `<IMAGE_NAME>:runtime`.
pub const IMAGE_NAME: &str = "cargopants";
/// Generated API keys look like `<KEY_TOKEN_PREFIX>_<43 base64url chars>`.
pub const KEY_TOKEN_PREFIX: &str = "cargopants";
/// D115: keys issued under the product's earlier name keep authenticating (lookup
/// is by hash) and keep being redacted from logs. Only new tokens use the
/// current prefix.
pub const LEGACY_KEY_TOKEN_PREFIXES: &[&str] = &["esky"];
pub const SESSION_COOKIE_SECURE: &str = "__Host-cargopants_session";
pub const SESSION_COOKIE_INSECURE: &str = "cargopants_session";
/// D76: the host's native-admin grant cookie on an app hostname.
pub const ADMIN_GRANT_COOKIE_SECURE: &str = "__Host-cargopants_admin_grant";
pub const ADMIN_GRANT_COOKIE_INSECURE: &str = "cargopants_admin_grant";
/// D105: gateway-only path on an app hostname where a live D76 grant
/// is exchanged, once, for a normal refreshable native superuser session in the stock UI.
pub const ADMIN_HANDOFF_PATH: &str = "/_/handoff/start";
/// D151: the dashboard's name under `BASE_DOMAIN` when `MANAGEMENT_HOST` is unset.
pub const DEFAULT_MANAGEMENT_LABEL: &str = "cargopants";
/// D139/D151: with neither address set, the platform answers on the machine it runs on.
pub const DEFAULT_MANAGEMENT_HOST: &str = concat!("cargopants", ".localhost");
pub const DEFAULT_APP_BASE: &str = "localhost";
/// D152: the install guide the dashboard's LAN banner links to.
pub const INSTALL_DOCS_URL: &str = concat!(
    "https://github.com/dellarb/",
    "cargopants",
    "/blob/main/docs/install.md"
);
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
/// D139: the long half of the agent guide, looked up by section.
pub const SKILL_REFERENCE_PATH: &str = "/SKILL-reference.md";
pub const CSRF_HEADER: &str = "X-CSRF-Token";
/// Optional plain-text release note on `POST /apps/{id}/releases` (D58).
pub const NOTES_HEADER: &str = "X-Release-Notes";
/// Dashboard document and its static assets, served on the management host only.
pub const DASHBOARD_PATH: &str = "/";
pub const DASHBOARD_CONFIG_SCRIPT_PATH: &str = "/assets/config.js";
pub const DASHBOARD_SCRIPT_PATH: &str = "/assets/app.js";
pub const DASHBOARD_API_SCRIPT_PATH: &str = "/assets/api.js";
pub const DASHBOARD_STYLE_PATH: &str = "/assets/app.css";
/// D117: brand images, favicons and the generated web manifest live under this prefix.
pub const DASHBOARD_BRAND_PREFIX: &str = "/assets/brand/";
/// D117: browsers ask for `/favicon.ico` unprompted; it serves the same icon.
pub const DASHBOARD_FAVICON_PATH: &str = "/favicon.ico";
/// D139: the embedded sample app as a release ZIP, a dashboard document like the assets.
pub const DASHBOARD_SAMPLE_PATH: &str = "/assets/sample-app.zip";
pub const CONTAINER_UID: u32 = 10001;

/// D72/D116: the worker environment variable that publishes the app's primary public
/// URL. The launcher is built with this exact name (`PUBLIC_URL_ENV` in
/// `gateway names`), so C never spells it.
pub fn public_url_env() -> String {
    "PUBLIC_URL_PRIMARY".to_string()
}

/// `KEY=value` lines for packaging scripts and the test harness
/// (`gateway names`). The only way non-Rust code learns these values.
pub fn render_names() -> String {
    let rows = [
        ("PRODUCT_NAME", PRODUCT_NAME),
        ("BINARY_NAME", BINARY_NAME),
        ("PROCESS_TITLE", PROCESS_TITLE),
        ("LAUNCHER_NAME", LAUNCHER_NAME),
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
    fn launcher_name_derives_from_process_title() {
        assert_eq!(LAUNCHER_NAME, format!("{PROCESS_TITLE}-launcher"));
    }

    #[test]
    fn default_host_is_the_label_under_the_default_base() {
        assert_eq!(
            DEFAULT_MANAGEMENT_HOST,
            format!("{DEFAULT_MANAGEMENT_LABEL}.{DEFAULT_APP_BASE}")
        );
    }

    #[test]
    fn legacy_prefix_differs_from_current() {
        assert!(!LEGACY_KEY_TOKEN_PREFIXES.contains(&KEY_TOKEN_PREFIX));
    }
}
