//! Dashboard serving tests: the static UI is served only on the
//! management hostname, carries a locked-down CSP, and leans on the existing API for
//! every flow. Browser execution evidence lives with the Playwright spec in
//! tests/browser/ (run separately; see scripts/browser-test.sh) — these tests cover
//! serving and the API flows the UI drives, not a browser.

mod common;

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{HeaderMap, Request, StatusCode},
};
use common::*;
use platform_gateway::naming;
use serde_json::json;
use tower::ServiceExt;

async fn get_text(router: &Router, host: &str, path: &str) -> (StatusCode, HeaderMap, String) {
    let req = Request::builder()
        .method("GET")
        .uri(path)
        .header("host", host)
        .body(Body::empty())
        .unwrap();
    let resp = router.clone().oneshot(req).await.unwrap();
    let (parts, body) = resp.into_parts();
    let bytes = to_bytes(body, 8 * 1024 * 1024).await.unwrap();
    (
        parts.status,
        parts.headers,
        String::from_utf8_lossy(&bytes).into_owned(),
    )
}

fn code_of(v: &serde_json::Value) -> &str {
    v["error"]["code"]
        .as_str()
        .unwrap_or_else(|| panic!("not an error body: {v}"))
}

#[tokio::test]
async fn dashboard_is_served_on_the_management_host_with_locked_down_headers() {
    let h = Harness::new().await;
    let (s, headers, body) = get_text(&h.shared, MGMT, "/").await;
    assert_eq!(s, StatusCode::OK);
    assert!(
        headers["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/html"),
        "{headers:?}"
    );
    let csp = headers["content-security-policy"].to_str().unwrap();
    assert!(csp.contains("default-src 'self'"), "{csp}");
    assert!(csp.contains("frame-ancestors 'none'"), "{csp}");
    assert!(csp.contains("connect-src 'self'"), "{csp}");
    assert_eq!(headers["x-content-type-options"], "nosniff");
    assert_eq!(headers["referrer-policy"], "no-referrer");
    assert_eq!(headers["cache-control"], "no-store");
    // The shell wires the two scripts and the stylesheet, and starts in bearer mode:
    // the mode that works against today's implemented API.
    assert!(body.contains("/assets/app.css"), "{body}");
    assert!(body.contains("/assets/api.js"), "{body}");
    assert!(body.contains("/assets/app.js"), "{body}");
    assert!(body.contains("/assets/config.js"), "{body}");
    assert!(
        body.contains("src=\"/assets/brand/mark-dark.svg\""),
        "{body}"
    );
    assert!(
        body.contains("name=\"theme-color\" content=\"#27272A\""),
        "{body}"
    );
    // No credentials, inventory or config in the anonymous shell.
    assert!(!body.contains(BOOTSTRAP), "shell must not embed a key");

    for (path, ct) in [
        (naming::DASHBOARD_CONFIG_SCRIPT_PATH, "text/javascript"),
        (naming::DASHBOARD_STYLE_PATH, "text/css"),
        (naming::DASHBOARD_API_SCRIPT_PATH, "text/javascript"),
        (naming::DASHBOARD_SCRIPT_PATH, "text/javascript"),
    ] {
        let (s, headers, asset) = get_text(&h.shared, MGMT, path).await;
        assert_eq!(s, StatusCode::OK, "{path}");
        assert!(
            headers["content-type"].to_str().unwrap().starts_with(ct),
            "{path}: {headers:?}"
        );
        assert!(!asset.is_empty(), "{path} is empty");
        assert!(
            !asset.to_ascii_lowercase().contains(concat!("e", "sky")),
            "{path} contains the product name literal"
        );
    }

    // D117: brand images, the favicon and the generated manifest are served too.
    for (path, ct) in [
        ("/assets/brand/mark-light.svg", "image/svg+xml"),
        ("/assets/brand/stacked-dark.svg", "image/svg+xml"),
        ("/assets/brand/favicon.svg", "image/svg+xml"),
        ("/assets/brand/apple-touch-icon.png", "image/png"),
        ("/assets/brand/maskable-512.png", "image/png"),
        (naming::DASHBOARD_FAVICON_PATH, "image/x-icon"),
        (
            "/assets/brand/site.webmanifest",
            "application/manifest+json",
        ),
    ] {
        let (s, headers, _) = get_text(&h.shared, MGMT, path).await;
        assert_eq!(s, StatusCode::OK, "{path}");
        assert_eq!(headers["content-type"], ct, "{path}");
    }
    let (_, _, manifest) = get_text(&h.shared, MGMT, "/assets/brand/site.webmanifest").await;
    let manifest: serde_json::Value = serde_json::from_str(&manifest).unwrap();
    assert_eq!(manifest["name"], naming::PRODUCT_NAME);
    assert_eq!(manifest["theme_color"], "#27272A");
    assert_eq!(manifest["background_color"], "#27272A");

    // Unknown assets keep the one JSON error shape; writes to the shell are 405.
    let (s, _, b) = raw(&h.shared, "GET", MGMT, "/assets/nope.js", None, None).await;
    assert_eq!((s, code_of(&b)), (StatusCode::NOT_FOUND, "not_found"));
    let (s, hd, b) = raw(&h.shared, "POST", MGMT, "/", None, None).await;
    assert_eq!(
        (s, code_of(&b)),
        (StatusCode::METHOD_NOT_ALLOWED, "method_not_allowed")
    );
    assert!(hd.contains_key("allow"));
}

#[tokio::test]
async fn dashboard_never_appears_on_app_hostnames_or_the_app_listener() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    h.create_app("alpha").await;
    // On the app's own hostname "/" is app traffic (here: undeployed), never the UI.
    let (s, _, body) = get_text(&h.shared, "alpha.example.test", "/").await;
    assert_ne!(s, StatusCode::OK, "app host served the dashboard: {body}");
    assert!(!body.contains("/assets/app.js"), "app host leaked assets");

    // Separate-port mode: the management-only listener serves it, the shared
    // listener does not serve management paths for the management host.
    let (main, only) = Harness::separate_routers(&h.p);
    let (s, _, body) = get_text(&only, MGMT, "/").await;
    assert_eq!(s, StatusCode::OK);
    assert!(body.contains("/assets/app.js"));
    let (s, _, body) = get_text(&main, MGMT, "/").await;
    assert_ne!(s, StatusCode::OK, "app listener served the dashboard");
    assert!(!body.contains("/assets/app.js"));
}

#[tokio::test]
async fn dashboard_assets_cover_every_planned_flow_without_persisting_credentials() {
    let h = Harness::new().await;
    let (_, _, js) = get_text(&h.shared, MGMT, naming::DASHBOARD_SCRIPT_PATH).await;
    let (_, _, api_js) = get_text(&h.shared, MGMT, naming::DASHBOARD_API_SCRIPT_PATH).await;
    let both = format!("{js}\n{api_js}");
    let lower = both.to_ascii_lowercase();
    // Every slice-one feature is present in the served code.
    for needle in [
        "danger zone",
        "?confirm=",
        "platform_admin_ui",
        "platform_egress",
        "platform_lan_egress",
        "platform_storage_allowance",
        "platform_memory_limit",
        "platform_notify",
        "/api/v1/host/notifications",
        "notification settings",
        "webhook_format",
        "/download",
        "/api/v1/backup-schedules",
        "/api/v1/backup-deploy",
        "create backup",
        "/api/v1/imports",
        "load older entries",
        "write-only",
        "activation_timeout",
        "load older",
    ] {
        assert!(
            lower.contains(needle),
            "dashboard is missing flow hook: {needle}"
        );
    }
    // Notifications (D41): the card and its endpoints
    // are wired, and it never echoes a stored credential back into a field
    // (the masked-keep behaviour is covered by tests/notifications.rs).
    assert!(
        lower.contains("/api/v1/host/notifications/test"),
        "test endpoint wired"
    );
    // D150: the unset-management-host banner hook and its settings field.
    for needle in [
        "management_host_defaulted",
        "Trial on this computer",
        "Trial on your network",
        "host-banner",
    ] {
        assert!(
            both.contains(needle) || js.contains(needle),
            "dashboard is missing the D150 banner hook: {needle}"
        );
    }
    // D66: the LAN egress toggle is labelled, states the trust increase, and is
    // disabled while its parent setting (ordinary egress) is off.
    for needle in [
        "Allow LAN egress",
        "Allows this application to connect to private network services. Enable only for trusted applications.",
        "Increases this application's trust level.",
        "warn: \"Increases this application's trust level.\"",
        "PLATFORM_LAN_EGRESS",
        "dependsOn: \"PLATFORM_EGRESS\"",
        "ed.control.disabled = !enabled",
    ] {
        assert!(
            js.contains(needle),
            "LAN egress control is missing: {needle}"
        );
    }
    // Credentials: no persistent browser storage APIs, no key in a URL.
    for forbidden in [
        "localstorage",
        "sessionstorage",
        "document.cookie",
        "indexeddb",
        "?key=",
        "&key=",
        "password=",
    ] {
        assert!(
            !lower.contains(forbidden),
            "forbidden credential handling: {forbidden}"
        );
    }
    // The session transport exists as a seam and says so honestly when the
    // backend (second slice) is not there yet.
    assert!(api_js.contains("/api/v1/sessions/current"), "session seam");
    assert!(api_js.contains("sessions_unavailable"), "honest seam error");
    assert!(api_js.contains("Authorization"), "bearer transport");
    assert!(
        api_js.contains("X-CSRF-Token"),
        "csrf-ready session transport"
    );
}

#[tokio::test]
async fn api_flows_the_ui_drives_mask_secrets_and_gate_deletion() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    h.create_app("alpha").await;

    // Variables: a secret the UI sets is never read back (value null), while a
    // platform setting the UI edits persists and reports its restart outcome.
    let (s, b) = h
        .send(
            "PATCH",
            "/api/v1/apps/{id}/variables",
            "/api/v1/apps/alpha/variables",
            BOOTSTRAP,
            json!({"variables": {
                "SMTP_PASSWORD": {"value": "ui-flow-secret-value", "secret": true},
                "PLATFORM_MODE": {"value": "always-on", "secret": false},
            }}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = h
        .get(
            "/api/v1/apps/{id}/variables",
            "/api/v1/apps/alpha/variables",
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let text = b.to_string();
    assert!(
        !text.contains("ui-flow-secret-value"),
        "secret leaked on read: {text}"
    );
    let secret = b["variables"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["name"] == "SMTP_PASSWORD")
        .expect("secret row");
    assert_eq!(secret["secret"], true);
    assert!(
        secret["value"].is_null(),
        "secret value must be null: {secret}"
    );
    let mode = b["variables"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["name"] == "PLATFORM_MODE")
        .expect("mode row");
    assert_eq!(mode["value"], "always-on");

    // Keys: the token exists only in the create response (the UI's once-only
    // panel); the list the UI renders never contains it.
    let (s, b) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": "ui agent", "scope": {"type": "app", "app": "alpha"}}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let token = b["token"].as_str().unwrap().to_string();
    let (s, b) = h.get("/api/v1/keys", "/api/v1/keys", Some(BOOTSTRAP)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert!(
        !b.to_string().contains(&token),
        "key token leaked into the list"
    );

    // Danger zone contract: only the exact app ID confirms deletion.
    let (s, _, b) = raw(
        &h.shared,
        "DELETE",
        MGMT,
        "/api/v1/apps/alpha?confirm=alph",
        Some(BOOTSTRAP),
        None,
    )
    .await;
    assert_eq!(
        (s, code_of(&b)),
        (StatusCode::UNPROCESSABLE_ENTITY, "confirmation_mismatch")
    );
    let (s, _, b) = raw(
        &h.shared,
        "DELETE",
        MGMT,
        "/api/v1/apps/alpha?confirm=alpha",
        Some(BOOTSTRAP),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["deleted"], true);
    assert_eq!(b["id"], "alpha");
}
