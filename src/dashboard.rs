//! The management dashboard: static HTML/CSS/JS embedded in the binary and served only on
//! the management hostname (the host dispatch in `server.rs` never routes app hostnames
//! here). The assets are documents, not API operations, so they are deliberately not part
//! of the `Routes` table or the OpenAPI contract: they carry no data and grant nothing.
//! All authorisation happens in the management API itself; the frontend never provides it.
//!
//! Credentials: the browser code keeps a pasted host key only in memory (see
//! `dashboard/api.js`). The planned session transport (D10) is a client-side seam only;
//! the session endpoints themselves are implemented server-side.

use crate::naming::{
    DASHBOARD_API_SCRIPT_PATH, DASHBOARD_BRAND_PREFIX, DASHBOARD_CONFIG_SCRIPT_PATH,
    DASHBOARD_FAVICON_PATH, DASHBOARD_PATH, DASHBOARD_SAMPLE_PATH, DASHBOARD_SCRIPT_PATH,
    DASHBOARD_STYLE_PATH, PRODUCT_NAME,
};
use axum::{
    Router,
    http::{HeaderValue, header},
    response::Response,
    routing::get,
};

const INDEX_HTML: &str = include_str!("dashboard/index.html");
const CONFIG_JS: &str = include_str!("dashboard/config.js");
const APP_CSS: &str = include_str!("dashboard/app.css");
const API_JS: &str = include_str!("dashboard/api.js");
const APP_JS: &str = include_str!("dashboard/app.js");

/// D117: the brand images served under `DASHBOARD_BRAND_PREFIX` (file name, media type, bytes).
const BRAND_ASSETS: &[(&str, &str, &[u8])] = &[
    (
        "mark-light.svg",
        "image/svg+xml",
        include_bytes!("dashboard/brand/mark-light.svg"),
    ),
    (
        "mark-dark.svg",
        "image/svg+xml",
        include_bytes!("dashboard/brand/mark-dark.svg"),
    ),
    (
        "stacked-light.svg",
        "image/svg+xml",
        include_bytes!("dashboard/brand/stacked-light.svg"),
    ),
    (
        "stacked-dark.svg",
        "image/svg+xml",
        include_bytes!("dashboard/brand/stacked-dark.svg"),
    ),
    (
        "favicon.svg",
        "image/svg+xml",
        include_bytes!("dashboard/brand/favicon.svg"),
    ),
    (
        "favicon.ico",
        "image/x-icon",
        include_bytes!("dashboard/brand/favicon.ico"),
    ),
    (
        "apple-touch-icon.png",
        "image/png",
        include_bytes!("dashboard/brand/apple-touch-icon.png"),
    ),
    (
        "favicon-192.png",
        "image/png",
        include_bytes!("dashboard/brand/favicon-192.png"),
    ),
    (
        "favicon-512.png",
        "image/png",
        include_bytes!("dashboard/brand/favicon-512.png"),
    ),
    (
        "maskable-192.png",
        "image/png",
        include_bytes!("dashboard/brand/maskable-192.png"),
    ),
    (
        "maskable-512.png",
        "image/png",
        include_bytes!("dashboard/brand/maskable-512.png"),
    ),
];

/// D117: the web manifest takes its name from the naming constants, never a literal.
fn manifest() -> String {
    let icon = |file: &str, size: u32, purpose: &str| {
        serde_json::json!({
            "src": format!("{DASHBOARD_BRAND_PREFIX}{file}"),
            "sizes": format!("{size}x{size}"),
            "type": "image/png",
            "purpose": purpose,
        })
    };
    serde_json::json!({
        "name": PRODUCT_NAME,
        "short_name": PRODUCT_NAME,
        "start_url": DASHBOARD_PATH,
        "display": "standalone",
        "theme_color": "#27272A",
        "background_color": "#27272A",
        "icons": [
            icon("favicon-192.png", 192, "any"),
            icon("favicon-512.png", 512, "any"),
            icon("maskable-192.png", 192, "maskable"),
            icon("maskable-512.png", 512, "maskable"),
        ],
    })
    .to_string()
}

/// A tight policy for a same-origin, dependency-free single-page app: code and styles
/// only from this origin, connections only to this origin, no framing or plugins.
const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; \
img-src 'self' data:; connect-src 'self'; object-src 'none'; base-uri 'none'; \
form-action 'self'; frame-ancestors 'none'";

fn asset(content_type: &'static str, body: &'static str) -> Response {
    asset_bytes(content_type, axum::body::Body::from(body))
}

fn asset_bytes(content_type: &'static str, body: axum::body::Body) -> Response {
    let mut resp = axum::response::Response::new(body);
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    // Assets are embedded in the binary, so a fresh deploy must not be masked by a
    // cached older copy, and nothing dashboard-related is stored by intermediaries.
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// Attach the dashboard routes to the management router (before its JSON fallback).
pub fn attach(router: Router) -> Router {
    let mut router = router;
    for &(file, content_type, bytes) in BRAND_ASSETS {
        let serve = move || async move { asset_bytes(content_type, axum::body::Body::from(bytes)) };
        router = router.route(&format!("{DASHBOARD_BRAND_PREFIX}{file}"), get(serve));
        if file == "favicon.ico" {
            router = router.route(DASHBOARD_FAVICON_PATH, get(serve));
        }
    }
    router
        .route(
            &format!("{DASHBOARD_BRAND_PREFIX}site.webmanifest"),
            get(|| async {
                asset_bytes(
                    "application/manifest+json",
                    axum::body::Body::from(manifest()),
                )
            }),
        )
        .route(
            "/assets/packaging.txt",
            get(|| async {
                asset(
                    "text/plain; charset=utf-8",
                    include_str!("dashboard/packaging.txt"),
                )
            }),
        )
        .route(
            DASHBOARD_SAMPLE_PATH,
            get(|| async {
                let mut r = asset_bytes(
                    "application/zip",
                    axum::body::Body::from(crate::sample::archive()),
                );
                r.headers_mut().insert(
                    header::CONTENT_DISPOSITION,
                    HeaderValue::from_static("attachment; filename=\"sample-app.zip\""),
                );
                r
            }),
        )
        .route(
            DASHBOARD_PATH,
            get(|| async { asset("text/html; charset=utf-8", INDEX_HTML) }),
        )
        .route(
            DASHBOARD_CONFIG_SCRIPT_PATH,
            get(|| async {
                // D152: the one link built from the product's name.
                let script = format!(
                    "{CONFIG_JS}window.DASHBOARD_CONFIG.installDocs = \"{}\";\n",
                    crate::naming::INSTALL_DOCS_URL
                );
                asset_bytes("text/javascript; charset=utf-8", script.into())
            }),
        )
        .route(
            DASHBOARD_STYLE_PATH,
            get(|| async { asset("text/css; charset=utf-8", APP_CSS) }),
        )
        .route(
            DASHBOARD_API_SCRIPT_PATH,
            get(|| async { asset("text/javascript; charset=utf-8", API_JS) }),
        )
        .route(
            DASHBOARD_SCRIPT_PATH,
            get(|| async { asset("text/javascript; charset=utf-8", APP_JS) }),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    // Assembled at compile time so the literal itself never appears in this file.
    const PRODUCT_LITERAL: &str = concat!("e", "sky");

    #[test]
    fn assets_carry_no_product_literal_or_browser_storage_use() {
        for (name, body) in [
            ("index", INDEX_HTML),
            ("config.js", CONFIG_JS),
            ("css", APP_CSS),
            ("api.js", API_JS),
            ("app.js", APP_JS),
        ] {
            let lower = body.to_ascii_lowercase();
            assert!(
                !lower.contains(PRODUCT_LITERAL),
                "{name} contains the product name literal"
            );
            for forbidden in [
                "localstorage",
                "sessionstorage",
                "document.cookie",
                "indexeddb",
            ] {
                assert!(
                    !lower.contains(forbidden),
                    "{name} must not persist credentials ({forbidden})"
                );
            }
        }
    }

    #[test]
    fn assets_wire_the_auth_seam_and_required_flows() {
        // Browser sessions (D10) are the default sign-in; bearer remains the config fallback.
        assert!(
            CONFIG_JS.contains("authMode: \"session\""),
            "session default"
        );
        assert!(INDEX_HTML.contains("/assets/config.js"), "config wired");
        assert!(API_JS.contains("/api/v1/sessions"), "session seam present");
        assert!(APP_JS.contains("danger"), "danger zone present");
        assert!(
            APP_JS.contains("confirm="),
            "exact-ID deletion confirmation"
        );
    }
}
