//! The management dashboard: static HTML/CSS/JS embedded in the binary and served only on
//! the management hostname (the host dispatch in `server.rs` never routes app hostnames
//! here). The assets are documents, not API operations, so they are deliberately not part
//! of the `Routes` table or the OpenAPI contract: they carry no data and grant nothing.
//! All authorisation happens in the management API itself; the frontend never provides it.
//!
//! Credentials: the browser code keeps a pasted host key only in memory (see
//! `dashboard/api.js`). The planned session transport (D10) is a client-side seam only;
//! the session endpoints themselves are implemented by the Phase 7 second slice.

use crate::naming::{
    DASHBOARD_API_SCRIPT_PATH, DASHBOARD_CONFIG_SCRIPT_PATH, DASHBOARD_PATH, DASHBOARD_SCRIPT_PATH,
    DASHBOARD_STYLE_PATH,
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

/// A tight policy for a same-origin, dependency-free single-page app: code and styles
/// only from this origin, connections only to this origin, no framing or plugins.
const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; \
img-src 'self' data:; connect-src 'self'; object-src 'none'; base-uri 'none'; \
form-action 'self'; frame-ancestors 'none'";

fn asset(content_type: &'static str, body: &'static str) -> Response {
    let mut resp = axum::response::Response::new(axum::body::Body::from(body));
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
    router
        .route(
            DASHBOARD_PATH,
            get(|| async { asset("text/html; charset=utf-8", INDEX_HTML) }),
        )
        .route(
            DASHBOARD_CONFIG_SCRIPT_PATH,
            get(|| async { asset("text/javascript; charset=utf-8", CONFIG_JS) }),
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
                "{name} contains the working-title literal"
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
        // D71: both console buttons go through the ticket endpoint, never a direct URL.
        assert!(
            APP_JS.contains("/console") && APP_JS.contains("data-console"),
            "console buttons present"
        );
        assert!(
            APP_JS.contains("confirm="),
            "exact-ID deletion confirmation"
        );
    }
}
