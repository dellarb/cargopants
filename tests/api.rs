//! In-process API tests: auth, scopes, keys, apps, variables, host settings, discovery and
//! host routing, all against a real platform DB, with every response checked against
//! the OpenAPI contract.

mod common;
use axum::http::StatusCode;
use common::*;
use platform_gateway::{api, db, docs, keys::AppPermission, naming, runtime};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::atomic::Ordering;

fn code(b: &Value) -> &str {
    b["error"]["code"]
        .as_str()
        .unwrap_or_else(|| panic!("not an error body: {b}"))
}

#[tokio::test]
async fn route_table_equals_the_implemented_part_of_the_contract() {
    let h = Harness::new().await;
    let (_, table) = api::router(h.p.clone());
    let mut served = BTreeSet::new();
    for r in &table {
        let scopes: BTreeSet<String> = r
            .scopes
            .iter()
            .map(|s| format!("{s:?}").to_lowercase())
            .collect();
        let capability = r.capability.map(|c| match c {
            api::AppCapability::CreateApps => "create_apps",
            api::AppCapability::DeleteApps => "delete_apps",
        });
        let name = |permission: AppPermission| match permission {
            AppPermission::UploadReleases => "upload_releases",
            AppPermission::Deploy => "deploy",
            AppPermission::DataAccess => "data_access",
        };
        served.insert((
            r.method.to_string(),
            r.path.to_string(),
            scopes,
            r.app_permission.map(name),
            r.also_permission.map(name),
            capability,
        ));
    }
    let mut implemented = BTreeSet::new();
    for (path, item) in h.spec["paths"].as_object().unwrap() {
        for (method, op) in item.as_object().unwrap() {
            if op.get("x-status") == Some(&json!("implemented")) {
                let scopes = op["x-scopes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|s| s.as_str().unwrap().to_string())
                    .collect();
                implemented.insert((
                    method.to_uppercase(),
                    path.clone(),
                    scopes,
                    op["x-app-permission"].as_str(),
                    op["x-app-permission-also"].as_str(),
                    op["x-app-capability"].as_str(),
                ));
            }
        }
    }
    assert_eq!(
        served, implemented,
        "routes served != operations marked implemented (method, path, scopes)"
    );
    // The phase-10 operation blocks below are served alongside the core operations.
    for (path, item) in h.spec["paths"].as_object().unwrap() {
        for (method, op) in item.as_object().unwrap() {
            if let Some(phase) = op.get("x-phase") {
                let status = if phase.as_i64().unwrap() <= 6
                    || path.starts_with("/api/v1/sessions")
                    || phase == 10
                    || phase == 11
                {
                    "implemented"
                } else {
                    "planned"
                };
                assert_eq!(op["x-status"], status, "{method} {path} (phase {phase})");
            }
        }
    }
}

#[tokio::test]
async fn discovery_is_anonymous_and_leaks_nothing() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    h.create_app("alpha").await;
    let (s, b) = h.get("/api/v1/info", "/api/v1/info", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(b["product"], naming::PRODUCT_NAME);
    assert_eq!(b["pocketbase_version"], runtime::latest());
    // D62: the references are derived from the pin and name the canonical upstream.
    let r = &b["pocketbase_reference"];
    assert_eq!(
        r["upstream"],
        "https://ganigeorgiev.com/pocketbase/pocketbase"
    );
    assert_eq!(
        r["release"],
        format!(
            "https://ganigeorgiev.com/pocketbase/pocketbase/releases/tag/v{}",
            runtime::latest()
        )
    );
    assert_eq!(
        (r["docs"].as_str(), r["docs_scope"].as_str()),
        (Some("https://pocketbase.io/docs/"), Some("general"))
    );
    assert!(!b.to_string().contains("github.com"));
    assert!(b.get("caller").is_none());
    let text = b.to_string();
    assert!(
        !text.contains("alpha") && !text.contains(MGMT),
        "no inventory or config: {text}"
    );
    let (s, b) = h.get("/api/v1/info", "/api/v1/info", Some(BOOTSTRAP)).await;
    assert_eq!(
        (s, b["caller"]["scope"].clone(), b["caller"]["via"].clone()),
        (StatusCode::OK, json!({"type": "host"}), json!("bearer"))
    );
    let key = h.app_key("alpha").await;
    let (_, b) = h.get("/api/v1/info", "/api/v1/info", Some(&key)).await;
    assert_eq!(b["caller"]["scope"], json!({"type": "app", "app": "alpha"}));
    // D61: a legacy key stores no `scope.permissions`, but discovery still says what it can do.
    assert_eq!(
        b["caller"]["effective_permissions"],
        json!({"upload_releases": true, "deploy": true, "data_access": false})
    );
    // A bad credential on a route that accepts anonymous callers is still rejected.
    let (s, b) = h.get("/api/v1/info", "/api/v1/info", Some("invalid")).await;
    assert_eq!((s, code(&b)), (StatusCode::UNAUTHORIZED, "invalid_key"));
    // Static documents ignore credentials, and carry the substituted names.
    let (s, _, spec) = raw(
        &h.shared,
        "GET",
        MGMT,
        "/openapi.json",
        Some("garbage"),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(spec["openapi"], "3.1.0");
    let (s, hd, skill) = raw(&h.shared, "GET", MGMT, "/SKILL.md", None, None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(skill.as_str().unwrap().contains("/SKILL-reference.md"));
    let path = naming::SKILL_REFERENCE_PATH;
    let (s, _, reference) = raw(&h.shared, "GET", MGMT, path, None, None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(
        hd["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/markdown")
    );
    let reference = reference.as_str().unwrap();
    assert!(reference.contains("MANAGEMENT_KEY") && !reference.contains("<ENV>"));
    // Both guides name this install, not the stand-in they are written with.
    for guide in [skill.as_str().unwrap(), reference] {
        assert!(guide.contains(&format!("API=http://{MGMT}:")));
        assert!(!guide.contains(docs::EXAMPLE_URL));
    }
    assert!(spec.to_string().contains(naming::SESSION_COOKIE_INSECURE));
}

#[tokio::test]
async fn management_paths_exist_only_on_the_management_host() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    h.create_app("alpha").await;
    for path in [
        "/api/v1/info",
        "/api/v1/apps",
        "/openapi.json",
        "/SKILL.md",
        "/SKILL-reference.md",
        "/api/v1/keys",
    ] {
        let (s, _, b) = raw(
            &h.shared,
            "GET",
            "alpha.example.test",
            path,
            Some(BOOTSTRAP),
            None,
        )
        .await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::SERVICE_UNAVAILABLE, "app_undeployed"),
            "{path} must go to the app, not management"
        );
        let (s, _, b) = raw(
            &h.shared,
            "GET",
            "unknown.example.test",
            path,
            Some(BOOTSTRAP),
            None,
        )
        .await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::NOT_FOUND, "unknown_host"),
            "{path}"
        );
    }
    // Case and port are ignored for the management host.
    let (s, _, _) = raw(
        &h.shared,
        "GET",
        "Manage.Example.Test:8443",
        "/api/v1/info",
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    // Malformed hosts are 400 on every route.
    for host in ["", "a b"] {
        let (s, _, b) = raw(&h.shared, "GET", host, "/api/v1/info", None, None).await;
        assert_eq!((s, code(&b)), (StatusCode::BAD_REQUEST, "bad_host"));
    }
    // Separate-port mode (D19).
    let (main, only) = Harness::separate_routers(&h.p);
    let (s, _, b) = raw(&main, "GET", MGMT, "/api/v1/info", None, None).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::NOT_FOUND, "unknown_host"),
        "main listener treats the management host as unknown"
    );
    let (s, _, b) = raw(
        &main,
        "GET",
        "alpha.example.test",
        "/api/v1/apps",
        Some(BOOTSTRAP),
        None,
    )
    .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::SERVICE_UNAVAILABLE, "app_undeployed")
    );
    let (s, _, _) = raw(&only, "GET", MGMT, "/api/v1/info", None, None).await;
    assert_eq!(s, StatusCode::OK);
    let absolute = format!("http://{MGMT}/api/v1/info");
    for router in [&h.shared, &main, &only] {
        let (s, _, b) = raw(router, "GET", MGMT, &absolute, None, None).await;
        assert_eq!((s, code(&b)), (StatusCode::BAD_REQUEST, "bad_request"));
    }
    // The form is refused before the Host header is looked at: a mismatched, unknown or
    // malformed Host cannot turn an absolute-form target into a routed request.
    for host in [
        MGMT,
        "alpha.example.test",
        "unknown.example.test",
        "bad host",
        "",
    ] {
        for target in [
            format!("http://{MGMT}/api/v1/info"),
            "http://alpha.example.test/".to_string(),
            "https://unknown.example.test/x".to_string(),
        ] {
            for router in [&h.shared, &main, &only] {
                let (s, _, b) = raw(router, "GET", host, &target, None, None).await;
                assert_eq!(
                    (s, code(&b)),
                    (StatusCode::BAD_REQUEST, "bad_request"),
                    "{host} {target}"
                );
            }
        }
    }
    for host in ["alpha.example.test", "unknown.example.test"] {
        let (s, _, b) = raw(&only, "GET", host, "/", None, None).await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::MISDIRECTED_REQUEST, "misdirected_request")
        );
    }
}

#[tokio::test]
async fn unbootstrapped_platform_answers_503_except_for_discovery() {
    let h = Harness::with(&[]).await;
    let (s, b) = h.get("/api/v1/apps", "/api/v1/apps", Some(BOOTSTRAP)).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNAUTHORIZED, "invalid_key"),
        "a key that was never registered"
    );
    let (s, _, b) = raw(&h.shared, "GET", MGMT, "/api/v1/apps", None, None).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::SERVICE_UNAVAILABLE, "not_bootstrapped")
    );
    let (s, _, _) = raw(&h.shared, "GET", MGMT, "/api/v1/info", None, None).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _, _) = raw(&h.shared, "GET", MGMT, "/openapi.json", None, None).await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn authentication_failures_are_distinct_and_immediate() {
    let h = Harness::new().await;
    let (s, hd, b) = h
        .api("GET", "/api/v1/apps", "/api/v1/apps", None, None)
        .await;
    assert_eq!((s, code(&b)), (StatusCode::UNAUTHORIZED, "unauthorized"));
    assert_eq!(hd["www-authenticate"], "Bearer");
    let unknown = format!("{}_{}", naming::KEY_TOKEN_PREFIX, "a".repeat(43));
    for bad in [
        "",
        "short",
        "other_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        &unknown,
    ] {
        let (s, _, b) = h
            .api("GET", "/api/v1/apps", "/api/v1/apps", Some(bad), None)
            .await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::UNAUTHORIZED, "invalid_key"),
            "{bad:?}"
        );
    }
    // Non-Bearer scheme.
    let req = axum::http::Request::builder()
        .uri("/api/v1/apps")
        .header("host", MGMT)
        .header("authorization", format!("Basic {BOOTSTRAP}"))
        .body(axum::body::Body::empty())
        .unwrap();
    let resp = tower::ServiceExt::oneshot(h.shared.clone(), req)
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // Revocation is immediate.
    let (s, b) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": "second", "scope": {"type": "host"}}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED);
    let (tok, id) = (
        b["token"].as_str().unwrap().to_string(),
        b["id"].as_str().unwrap().to_string(),
    );
    assert_eq!(
        h.get("/api/v1/apps", "/api/v1/apps", Some(&tok)).await.0,
        StatusCode::OK
    );
    let (s, _, _) = h
        .api(
            "DELETE",
            "/api/v1/keys/{key_id}",
            &format!("/api/v1/keys/{id}"),
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let (s, b) = h.get("/api/v1/apps", "/api/v1/apps", Some(&tok)).await;
    assert_eq!((s, code(&b)), (StatusCode::UNAUTHORIZED, "key_revoked"));

    // Expiry is checked on every request with no grace period. The API refuses past
    // expiries, so age a valid key in the DB.
    let (_, b) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": "short", "scope": {"type": "host"}, "expires_at": in_days(30)}),
        )
        .await;
    let (tok, id) = (
        b["token"].as_str().unwrap().to_string(),
        b["id"].as_str().unwrap().to_string(),
    );
    assert_eq!(
        h.get("/api/v1/apps", "/api/v1/apps", Some(&tok)).await.0,
        StatusCode::OK
    );
    h.p.db.with(|c| {
        c.execute(
            "UPDATE keys SET expires_at = '2000-01-01T00:00:00Z' WHERE id = ?1",
            [&id],
        )
        .unwrap()
    });
    let (s, b) = h.get("/api/v1/apps", "/api/v1/apps", Some(&tok)).await;
    assert_eq!((s, code(&b)), (StatusCode::UNAUTHORIZED, "key_expired"));
}

#[tokio::test]
async fn scopes_are_enforced_centrally_for_every_route() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    h.create_app("alpha").await;
    h.create_app("beta").await;
    let alpha = h.app_key("alpha").await;
    let (_, table) = api::router(h.p.clone());
    for r in table {
        let host_ok = r.scopes.contains(&api::Scope::Host);
        let app_ok = r.scopes.contains(&api::Scope::App);
        let anon_ok = r.scopes.contains(&api::Scope::Anonymous);
        // D64: create/delete need an app-set key's management duty; a single-app key never has it.
        let legacy_app_ok = app_ok
            && r.capability.is_none()
            && matches!(
                r.app_permission,
                None | Some(AppPermission::Deploy | AppPermission::UploadReleases)
            );
        let path = r
            .path
            .replace("{id}", "alpha")
            .replace("{key_id}", "k_aaaaaaaaaaaaaaaa")
            .replace("{collection}", "pbc_123")
            .replace("{record}", "abcdefghijklmno");
        let other = r
            .path
            .replace("{id}", "beta")
            .replace("{key_id}", "k_aaaaaaaaaaaaaaaa")
            .replace("{collection}", "pbc_123")
            .replace("{record}", "abcdefghijklmno");
        // Malformed bodies still hit the scope check first, so use an empty JSON object.
        let call = |p: String, key: Option<String>| {
            let router = h.shared.clone();
            let method = r.method;
            async move {
                raw(
                    &router,
                    method,
                    MGMT,
                    &p,
                    key.as_deref(),
                    Some(("application/json", b"{}".to_vec())),
                )
                .await
            }
        };
        let (s, _, b) = call(path.clone(), None).await;
        // D159: open to anonymous callers, but only a claim code redeems anything.
        if r.path == "/api/v1/keys/claim" {
            for key in [None, Some(BOOTSTRAP.to_string()), Some(alpha.clone())] {
                let (s, _, b) = call(path.clone(), key).await;
                assert_eq!(
                    (s, code(&b)),
                    (StatusCode::UNAUTHORIZED, "invalid_claim"),
                    "claim without a claim code"
                );
            }
            continue;
        }
        if anon_ok {
            assert!(
                s != StatusCode::UNAUTHORIZED && s != StatusCode::FORBIDDEN,
                "{} {} anon -> {s}",
                r.method,
                r.path
            );
        } else {
            assert_eq!(
                (s, code(&b)),
                (StatusCode::UNAUTHORIZED, "unauthorized"),
                "{} {} anon",
                r.method,
                r.path
            );
        }
        let (s, _, b) = call(path.clone(), Some(alpha.clone())).await;
        if legacy_app_ok || anon_ok && r.scopes == vec![api::Scope::Anonymous] {
            assert!(
                s != StatusCode::UNAUTHORIZED && s != StatusCode::FORBIDDEN,
                "{} {} app key -> {s} {b}",
                r.method,
                r.path
            );
        } else {
            assert_eq!(
                (s, code(&b)),
                (StatusCode::FORBIDDEN, "forbidden_scope"),
                "{} {} app key",
                r.method,
                r.path
            );
        }
        if app_ok && r.path.contains("{id}") {
            let (s, _, b) = call(other.clone(), Some(alpha.clone())).await;
            assert_eq!(
                (s, code(&b)),
                (StatusCode::NOT_FOUND, "app_not_found"),
                "{} {} cross-app",
                r.method,
                r.path
            );
        }
        if host_ok && r.path == "/api/v1/sessions/current" {
            // Session-cookie only (permissions.md): a bearer host key passes the scope check
            // but has no session to end.
            let (s, _, b) = call(path.clone(), Some(BOOTSTRAP.to_string())).await;
            assert_eq!(
                (s, code(&b)),
                (StatusCode::UNAUTHORIZED, "unauthorized"),
                "bearer DELETE /api/v1/sessions/current"
            );
        } else if host_ok && r.path == "/api/v1/apps/{id}/admin-access" {
            // D76: a grant is bound to a dashboard session, which a bearer key does not have.
            let (s, _, b) = call(path.clone(), Some(BOOTSTRAP.to_string())).await;
            assert_eq!(
                (s, code(&b)),
                (StatusCode::FORBIDDEN, "forbidden_scope"),
                "bearer POST /api/v1/apps/{{id}}/admin-access"
            );
        } else if host_ok {
            let (s, _, b) = call(path.clone(), Some(BOOTSTRAP.to_string())).await;
            assert!(
                s != StatusCode::UNAUTHORIZED && s != StatusCode::FORBIDDEN,
                "{} {} host key -> {s} {b}",
                r.method,
                r.path
            );
        }
    }
}

#[tokio::test]
async fn app_set_keys_keep_each_app_duty_separate() {
    // D60: one credential, an explicit app set, and a separately chosen permission set per
    // app. Benign duties only: deploy on `alpha`, read records on `bravo`, none on
    // `charlie`, and `delta` is not in the set at all.
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    for id in ["alpha", "bravo", "charlie", "delta"] {
        h.create_app(id).await;
    }
    let (s, created) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({
                "name": "fleet agent",
                "scope": {"type": "apps", "apps": [
                    {"app": "charlie", "permissions": {}},
                    {"app": "alpha", "permissions": {"deploy": true}},
                    {"app": "bravo", "permissions": {"data_access": true}},
                ]},
                "expires_at": null
            }),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{created}");
    let token = created["token"].as_str().unwrap().to_string();
    let perms = |deploy, data| json!({"upload_releases":false,"deploy":deploy,"data_access":data});
    // The scope comes back as the explicit set, sorted by app ID, with every bit stated.
    assert_eq!(
        created["scope"],
        json!({"type": "apps", "apps": [
            {"app": "alpha", "permissions": perms(true, false)},
            {"app": "bravo", "permissions": perms(false, true)},
            {"app": "charlie", "permissions": perms(false, false)},
        ]}),
        "{created}"
    );

    // Discovery reports the same set, not a single app and not a host scope.
    let (s, info) = h.get("/api/v1/info", "/api/v1/info", Some(&token)).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(info["caller"]["scope"], created["scope"]);

    // List and status are limited to the named apps; an app outside the set is as
    // unreachable as a missing one.
    let (s, list) = h.get("/api/v1/apps", "/api/v1/apps", Some(&token)).await;
    assert_eq!(s, StatusCode::OK);
    let ids: Vec<&str> = list["apps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["alpha", "bravo", "charlie"], "{list}");
    // Status is the deploy duty's own route; denials are checked with raw requests because
    // the contract does not list 403 on every app-scope operation (a pre-existing gap, not
    // introduced here).
    let raw_call = |method: &'static str, path: String, key: String| {
        let router = h.shared.clone();
        async move { raw(&router, method, MGMT, &path, Some(&key), None).await }
    };
    let (s, _) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/alpha", Some(&token))
        .await;
    assert_eq!(s, StatusCode::OK);
    for (app, want) in [
        // `deploy` is the duty GET /apps/{id} requires; bravo has only data_access.
        ("bravo", StatusCode::FORBIDDEN),
        // charlie is deliberately in the set with no duties at all.
        ("charlie", StatusCode::FORBIDDEN),
        ("delta", StatusCode::NOT_FOUND),
    ] {
        let (s, _, b) = raw_call("GET", format!("/api/v1/apps/{app}"), token.clone()).await;
        assert_eq!(s, want, "GET /apps/{app}: {b}");
        if want == StatusCode::NOT_FOUND {
            assert_eq!(code(&b), "app_not_found");
        }
        if want == StatusCode::FORBIDDEN {
            assert_eq!(code(&b), "forbidden_scope");
        }
    }

    // A deploy duty works through the revalidated variable write on its own app only.
    let (s, b) = h
        .send(
            "PATCH",
            "/api/v1/apps/{id}/variables",
            "/api/v1/apps/alpha/variables",
            &token,
            json!({"variables": {"GREETING": {"value": "hello", "secret": false}}}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    for app in ["bravo", "charlie"] {
        let (s, b) = h
            .send(
                "PATCH",
                "/api/v1/apps/{id}/variables",
                &format!("/api/v1/apps/{app}/variables"),
                &token,
                json!({"variables": {"GREETING": {"value": "hello", "secret": false}}}),
            )
            .await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{app}: {b}");
    }
    // ... and a read-records duty passes the delegated gate on bravo only. The worker is
    // absent in this harness, so a request that clears authorisation stops at
    // `pocketbase_unavailable`; a request without the duty stops at 403 first.
    for (app, allowed) in [("bravo", true), ("alpha", false)] {
        let (s, b) = h
            .get(
                "/api/v1/apps/{id}/pocketbase/records/{collection}",
                &format!("/api/v1/apps/{app}/pocketbase/records/pbc_123"),
                Some(&token),
            )
            .await;
        if allowed {
            assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{app}: {b}");
            assert_eq!(code(&b), "pocketbase_unavailable");
        } else {
            assert_eq!(
                (s, code(&b)),
                (StatusCode::FORBIDDEN, "forbidden_scope"),
                "{app}"
            );
        }
    }

    // Host-only paths stay out of reach: no app creation or deletion, hostnames, restart,
    // backups, host settings, key issuing or revocation, and no session.
    for (method, path, body) in [
        ("GET", "/api/v1/keys", None),
        (
            "POST",
            "/api/v1/keys",
            Some(json!({"name": "x", "scope": {"type": "host"}})),
        ),
        ("DELETE", "/api/v1/keys/k_aaaaaaaaaaaaaaaa", None),
        ("POST", "/api/v1/apps", Some(json!({"id": "echo"}))),
        ("DELETE", "/api/v1/apps/alpha?confirm=alpha", None),
        ("POST", "/api/v1/apps/alpha/backups", Some(json!({}))),
        ("GET", "/api/v1/apps/alpha/backups", None),
        (
            "GET",
            "/api/v1/apps/alpha/backups/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/download",
            None,
        ),
        (
            "DELETE",
            "/api/v1/apps/alpha/backups/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            None,
        ),
        ("POST", "/api/v1/apps/alpha/restores", Some(json!({}))),
        (
            "POST",
            "/api/v1/apps/alpha/hostnames",
            Some(json!({"hostname": "a.example.test"})),
        ),
        ("GET", "/api/v1/host/settings", None),
        (
            "POST",
            "/api/v1/sessions",
            Some(json!({"key": token.clone()})),
        ),
    ] {
        let router = h.shared.clone();
        let body = body.map(|b| ("application/json", b.to_string().into_bytes()));
        let (s, _, b) = raw(&router, method, MGMT, path, Some(&token), body).await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::FORBIDDEN, "forbidden_scope"),
            "{method} {path}"
        );
    }

    // Issuing needs real apps, a non-empty list and no duplicates; a missing app is a 404.
    for (body, want) in [
        (
            json!({"name": "n", "scope": {"type": "apps", "apps": []}}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({"name": "n", "scope": {"type": "apps"}}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({"name": "n", "scope": {"type": "apps", "apps": [{"app": "alpha"}, {"app": "alpha"}]}}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({"name": "n", "scope": {"type": "apps", "apps": [{"app": "Bad_Id"}]}}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({"name": "n", "scope": {"type": "apps", "apps": [{"app": "alpha"}], "permissions": {"deploy": true}}}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({"name": "n", "scope": {"type": "app", "app": "alpha", "apps": [{"app": "bravo"}]}}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({"name": "n", "scope": {"type": "apps", "apps": [{"app": "alpha"}, {"app": "zulu"}]}}),
            StatusCode::NOT_FOUND,
        ),
    ] {
        let (s, b) = h
            .send(
                "POST",
                "/api/v1/keys",
                "/api/v1/keys",
                BOOTSTRAP,
                body.clone(),
            )
            .await;
        assert_eq!(s, want, "{body}: {b}");
    }
    let too_many: Vec<Value> = (0..33).map(|i| json!({"app": format!("app{i}")})).collect();
    let (s, _) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": "n", "scope": {"type": "apps", "apps": too_many}}),
        )
        .await;
    // D64: the old 32-app ceiling is gone, so a long list is judged like any other (here the
    // named apps do not exist).
    assert_eq!(s, StatusCode::NOT_FOUND);

    // The key is listed with its whole set and filterable by any app it names.
    let (_, all) = h.get("/api/v1/keys", "/api/v1/keys", Some(BOOTSTRAP)).await;
    let listed = all["keys"]
        .as_array()
        .unwrap()
        .iter()
        .find(|k| k["id"] == created["id"])
        .expect("the app-set key is listed");
    assert_eq!(listed["scope"], created["scope"]);
    let (_, filtered) = h
        .get("/api/v1/keys", "/api/v1/keys?app=bravo", Some(BOOTSTRAP))
        .await;
    assert_eq!(filtered["keys"].as_array().unwrap().len(), 1, "{filtered}");

    // Revocation is the existing control and takes effect immediately.
    let (s, _, body) = h
        .api(
            "DELETE",
            "/api/v1/keys/{key_id}",
            &format!("/api/v1/keys/{}", created["id"].as_str().unwrap()),
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert!(body["revoked_at"].is_string());
    assert_eq!(body["scope"], created["scope"]);
    let (s, b) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/alpha", Some(&token))
        .await;
    assert_eq!((s, code(&b)), (StatusCode::UNAUTHORIZED, "key_revoked"));

    // A deleted app leaves every set, so a later app reusing the ID inherits nothing.
    let (s, second) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": "fleet two", "scope": {"type": "apps", "apps": [
                {"app": "alpha", "permissions": {"deploy": true}},
                {"app": "bravo", "permissions": {"deploy": true}}]}}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{second}");
    let second = second["token"].as_str().unwrap().to_string();
    let (s, _, b) = h
        .api(
            "DELETE",
            "/api/v1/apps/{id}",
            "/api/v1/apps/bravo?confirm=bravo",
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    h.create_app("bravo").await;
    for (app, want) in [("alpha", StatusCode::OK), ("bravo", StatusCode::NOT_FOUND)] {
        let (s, b) = h
            .get(
                "/api/v1/apps/{id}",
                &format!("/api/v1/apps/{app}"),
                Some(&second),
            )
            .await;
        assert_eq!(s, want, "after recreation, {app}: {b}");
    }
    let (_, filtered) = h
        .get("/api/v1/keys", "/api/v1/keys?app=bravo", Some(BOOTSTRAP))
        .await;
    assert!(
        filtered["keys"].as_array().unwrap().is_empty(),
        "{filtered}"
    );

    // Existing single-app keys are untouched: same scope JSON, same routes, no union.
    let alpha_key = h.app_key("alpha").await;
    let bravo_key = h.app_key("bravo").await;
    for (key, own, other) in [
        (alpha_key.as_str(), "alpha", "bravo"),
        (bravo_key.as_str(), "bravo", "alpha"),
    ] {
        let (s, _) = h
            .get(
                "/api/v1/apps/{id}",
                &format!("/api/v1/apps/{own}"),
                Some(key),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{own} legacy key");
        let (s, b) = h
            .get(
                "/api/v1/apps/{id}",
                &format!("/api/v1/apps/{other}"),
                Some(key),
            )
            .await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::NOT_FOUND, "app_not_found"),
            "{own}"
        );
    }
    let (_, all) = h.get("/api/v1/keys", "/api/v1/keys", Some(BOOTSTRAP)).await;
    for key in all["keys"].as_array().unwrap() {
        if key["name"] == "alpha agent" || key["name"] == "bravo agent" {
            let app = if key["name"] == "alpha agent" {
                "alpha"
            } else {
                "bravo"
            };
            assert_eq!(key["scope"], json!({"type": "app", "app": app}), "{key}");
        }
    }

    // D149: a key whose every app is gone is deleted with the last one.
    let (s, _, b) = h
        .api(
            "DELETE",
            "/api/v1/apps/{id}",
            "/api/v1/apps/alpha?confirm=alpha",
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = h.get("/api/v1/info", "/api/v1/info", Some(&second)).await;
    assert_eq!((s, code(&b)), (StatusCode::UNAUTHORIZED, "invalid_key"));
}

#[tokio::test]
async fn key_lifecycle_and_lockout_rule() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    h.create_app("alpha").await;
    let expiry = in_days(30);
    let (s, b) = h.send("POST", "/api/v1/keys", "/api/v1/keys", BOOTSTRAP, json!({"name": "agent", "scope": {"type": "app", "app": "alpha"}, "expires_at": expiry})).await;
    assert_eq!(s, StatusCode::CREATED);
    let token = b["token"].as_str().unwrap();
    assert!(
        token.starts_with(&format!("{}_", naming::KEY_TOKEN_PREFIX))
            && token.len() == naming::KEY_TOKEN_PREFIX.len() + 1 + 43
    );
    assert_eq!(b["scope"], json!({"type": "app", "app": "alpha"}));
    assert_eq!(b["expires_at"], json!(expiry));
    // Only the hash is stored, never the token.
    let stored: String = h.p.db.with(|c| {
        c.query_row(
            "SELECT token_hash FROM keys WHERE id = ?1",
            [b["id"].as_str().unwrap()],
            |r| r.get(0),
        )
        .unwrap()
    });
    assert_ne!(stored, token);
    let dump = h.p.db.with(|c| {
        c.query_row(
            "SELECT group_concat(id || name || token_hash, '|') FROM keys",
            [],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    });
    assert!(!dump.contains(token));
    // Listing is metadata only, and filterable by app.
    let (_, l) = h.get("/api/v1/keys", "/api/v1/keys", Some(BOOTSTRAP)).await;
    assert_eq!(l["keys"].as_array().unwrap().len(), 2);
    assert!(
        !l.to_string().contains(token)
            && !l.to_string().contains(&stored)
            && !l.to_string().contains("token_hash")
    );
    let (_, l) = h
        .get("/api/v1/keys", "/api/v1/keys?app=alpha", Some(BOOTSTRAP))
        .await;
    assert_eq!(l["keys"].as_array().unwrap().len(), 1);
    // App keys cannot manage keys at all (D4).
    let (s, b2) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            token,
            json!({"name": "x", "scope": {"type": "app", "app": "alpha"}}),
        )
        .await;
    assert_eq!((s, code(&b2)), (StatusCode::FORBIDDEN, "forbidden_scope"));
    // Validation.
    let bad = [
        (
            json!({"name": "", "scope": {"type": "host"}}),
            "validation_failed",
        ),
        (
            json!({"name": "n", "scope": {"type": "host", "app": "alpha"}}),
            "validation_failed",
        ),
        (
            json!({"name": "n", "scope": {"type": "app"}}),
            "validation_failed",
        ),
        (
            json!({"name": "n", "scope": {"type": "root"}}),
            "validation_failed",
        ),
        (
            json!({"name": "n", "scope": {"type": "host"}, "expires_at": "2000-01-01T00:00:00Z"}),
            "validation_failed",
        ),
        (
            json!({"name": "n", "scope": {"type": "host"}, "expires_at": "2999-01-01T00:00:00Z"}),
            "validation_failed",
        ),
        (
            json!({"name": "n", "scope": {"type": "host"}, "expires_at": "tomorrow"}),
            "validation_failed",
        ),
        (
            json!({"name": "n", "scope": {"type": "app", "app": "Bad_Id"}}),
            "validation_failed",
        ),
    ];
    for (body, want) in bad {
        let (s, b) = h
            .send(
                "POST",
                "/api/v1/keys",
                "/api/v1/keys",
                BOOTSTRAP,
                body.clone(),
            )
            .await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::UNPROCESSABLE_ENTITY, want),
            "{body}"
        );
    }
    let (s, b) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": "n", "scope": {"type": "app", "app": "ghost"}}),
        )
        .await;
    assert_eq!((s, code(&b)), (StatusCode::NOT_FOUND, "app_not_found"));
    let (s, b) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": "n", "scope": {"type": "host"}, "extra": 1}),
        )
        .await;
    assert_eq!((s, code(&b)), (StatusCode::BAD_REQUEST, "bad_request"));
    // Lockout rule (D3): the last live non-expiring host key cannot be revoked.
    let (_, l) = h
        .get("/api/v1/keys", "/api/v1/keys?app=nope", Some(BOOTSTRAP))
        .await;
    assert!(l["keys"].as_array().unwrap().is_empty());
    let boot_id = h.ordinary_first_key();
    let (s, _, b) = h
        .api(
            "DELETE",
            "/api/v1/keys/{key_id}",
            &format!("/api/v1/keys/{boot_id}"),
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert_eq!((s, code(&b)), (StatusCode::CONFLICT, "last_host_key"));
    // An expiring host key never counts.
    let (_, exp) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": "temp", "scope": {"type": "host"}, "expires_at": in_days(30)}),
        )
        .await;
    let (s, _, b) = h
        .api(
            "DELETE",
            "/api/v1/keys/{key_id}",
            &format!("/api/v1/keys/{boot_id}"),
            Some(exp["token"].as_str().unwrap()),
            None,
        )
        .await;
    assert_eq!((s, code(&b)), (StatusCode::CONFLICT, "last_host_key"));
    let (_, perm) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": "perm", "scope": {"type": "host"}}),
        )
        .await;
    let (s, _, r1) = h
        .api(
            "DELETE",
            "/api/v1/keys/{key_id}",
            &format!("/api/v1/keys/{boot_id}"),
            Some(perm["token"].as_str().unwrap()),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    assert!(r1["revoked_at"].is_string());
    let (_, _, r2) = h
        .api(
            "DELETE",
            "/api/v1/keys/{key_id}",
            &format!("/api/v1/keys/{boot_id}"),
            Some(perm["token"].as_str().unwrap()),
            None,
        )
        .await;
    assert_eq!(r1["revoked_at"], r2["revoked_at"], "idempotent");
    let (s, _, b) = h
        .api(
            "DELETE",
            "/api/v1/keys/{key_id}",
            "/api/v1/keys/k_zzzzzzzzzzzzzzzz",
            Some(perm["token"].as_str().unwrap()),
            None,
        )
        .await;
    assert_eq!((s, code(&b)), (StatusCode::NOT_FOUND, "key_not_found"));
    let (s, _, b) = h
        .api(
            "DELETE",
            "/api/v1/keys/{key_id}",
            "/api/v1/keys/not-an-id",
            Some(perm["token"].as_str().unwrap()),
            None,
        )
        .await;
    assert_eq!((s, code(&b)), (StatusCode::NOT_FOUND, "key_not_found"));
    // A revoked key is not brought back by configuring it again: that start is refused.
    let dir = h.close();
    let err = start(
        dir.path(),
        &[("MANAGEMENT_KEY", BOOTSTRAP.to_string())],
        std::sync::Arc::new(FakeProvisioner::default()),
    )
    .await
    .err()
    .expect("refuses")
    .to_string();
    assert!(err.contains("already the token of existing key"), "{err}");
}

/// D122: `BOOTSTRAP_KEY` is gone. A new install that still uses it is told the new name; an
/// install whose key was registered with it keeps starting and keeps its key.
#[tokio::test]
async fn the_retired_first_key_variable_is_refused_only_where_it_would_lock_the_operator_out() {
    let dir = tempfile::tempdir().unwrap();
    let prov = || std::sync::Arc::new(FakeProvisioner::default());
    let old = || ("BOOTSTRAP_KEY", BOOTSTRAP.to_string());
    let err = start(dir.path(), &[old()], prov())
        .await
        .err()
        .expect("refuses")
        .to_string();
    assert!(
        err.contains("MANAGEMENT_KEY") && !err.contains(BOOTSTRAP),
        "{err}"
    );
    let works = async |p: &std::sync::Arc<platform_gateway::platform::Platform>| {
        let router = Harness::shared_router(p);
        raw(&router, "GET", MGMT, "/api/v1/apps", Some(BOOTSTRAP), None)
            .await
            .0
    };
    let new = ("MANAGEMENT_KEY", BOOTSTRAP.to_string());
    let p = start(dir.path(), std::slice::from_ref(&new), prov())
        .await
        .unwrap();
    // What an older version left behind: a key called `bootstrap` that no variable owns.
    p.db.with(|c| {
        platform_gateway::db::release_management_key(c).unwrap();
        c.execute("UPDATE keys SET name = 'bootstrap'", []).unwrap();
    });
    drop(p);
    let p = start(dir.path(), &[old()], prov()).await.unwrap();
    assert_eq!(works(&p).await, StatusCode::OK);
    drop(p);
    let p = start(dir.path(), &[new], prov()).await.unwrap();
    assert_eq!(works(&p).await, StatusCode::OK);
}

/// D77: a key can be switched off and on again; a disabled key is refused, keeps its
/// token, and the last enabled non-expiring host key cannot be disabled.
#[tokio::test]
async fn a_key_can_be_disabled_and_enabled_again() {
    let h = Harness::new().await;
    let (_, made) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": "agent", "scope": {"type": "host"}}),
        )
        .await;
    let id = made["id"].as_str().unwrap().to_string();
    let tok = made["token"].as_str().unwrap().to_string();
    assert_eq!(made["enabled"], true, "new keys start enabled: {made}");
    let path = format!("/api/v1/keys/{id}");

    let (s, b) = h
        .send(
            "PATCH",
            "/api/v1/keys/{key_id}",
            &path,
            BOOTSTRAP,
            json!({"enabled": false}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["enabled"], false);
    let (s, b) = h.get("/api/v1/apps", "/api/v1/apps", Some(&tok)).await;
    assert_eq!((s, code(&b)), (StatusCode::UNAUTHORIZED, "key_disabled"));
    // It stays in the ordinary list, not among the dead rows.
    let (_, b) = h.get("/api/v1/keys", "/api/v1/keys", Some(BOOTSTRAP)).await;
    let row = b["keys"]
        .as_array()
        .unwrap()
        .iter()
        .find(|k| k["id"] == id)
        .unwrap();
    assert_eq!(
        (row["enabled"].clone(), row["revoked_at"].clone()),
        (json!(false), json!(null))
    );

    // Switching it on restores the same token.
    let (s, b) = h
        .send(
            "PATCH",
            "/api/v1/keys/{key_id}",
            &path,
            BOOTSTRAP,
            json!({"enabled": true}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(
        h.get("/api/v1/apps", "/api/v1/apps", Some(&tok)).await.0,
        StatusCode::OK
    );

    // The lockout rule counts enabled keys: with the agent key disabled, the bootstrap
    // key is the only usable host key and cannot be disabled; with both on, it can.
    let (s, _) = h
        .send(
            "PATCH",
            "/api/v1/keys/{key_id}",
            &path,
            BOOTSTRAP,
            json!({"enabled": false}),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let boot = h.ordinary_first_key();
    let (s, b) = h
        .send(
            "PATCH",
            "/api/v1/keys/{key_id}",
            &format!("/api/v1/keys/{boot}"),
            BOOTSTRAP,
            json!({"enabled": false}),
        )
        .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::CONFLICT, "last_host_key"),
        "{b}"
    );
}

/// D63: a revoked or expired row can be deleted outright, a live one cannot, and the
/// supplied key (D45) is refused on this path too.
#[tokio::test]
async fn dead_key_rows_can_be_deleted_but_live_ones_cannot() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    let (_, made) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": "agent", "scope": {"type": "host"}}),
        )
        .await;
    let id = made["id"].as_str().unwrap().to_string();

    // A live key is never deleted in one step: revoke first, then delete the stub.
    let (s, _, b) = h
        .api(
            "DELETE",
            "/api/v1/keys/{key_id}",
            &format!("/api/v1/keys/{id}?purge=true"),
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert_eq!((s, code(&b)), (StatusCode::CONFLICT, "key_not_revoked"));
    let still: i64 = h.p.db.with(|c| {
        c.query_row("SELECT COUNT(*) FROM keys WHERE id = ?1", [&id], |r| {
            r.get(0)
        })
        .unwrap()
    });
    assert_eq!(still, 1, "a refused delete leaves the row alone");

    // Unknown and malformed IDs are 404 before anything is touched.
    for bad in ["k_zzzzzzzzzzzzzzzz", "not-an-id"] {
        let (s, _, b) = h
            .api(
                "DELETE",
                "/api/v1/keys/{key_id}",
                &format!("/api/v1/keys/{bad}?purge=true"),
                Some(BOOTSTRAP),
                None,
            )
            .await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::NOT_FOUND, "key_not_found"),
            "{bad}"
        );
    }

    // Revoked: the stub is now deletable, and the key stays invalid either way.
    let (s, _, _) = h
        .api(
            "DELETE",
            "/api/v1/keys/{key_id}",
            &format!("/api/v1/keys/{id}"),
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let (s, _, b) = h
        .api(
            "DELETE",
            "/api/v1/keys/{key_id}",
            &format!("/api/v1/keys/{id}?purge=true"),
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b, json!({"id": id, "deleted": true}));
    let (_, listed) = h.get("/api/v1/keys", "/api/v1/keys", Some(BOOTSTRAP)).await;
    assert!(
        !listed["keys"]
            .as_array()
            .unwrap()
            .iter()
            .any(|k| k["id"] == json!(id)),
        "a deleted row is gone from the listing: {listed}"
    );
    // The same URL still answers 404, so a repeated delete cannot resurrect anything.
    let (s, _, b) = h
        .api(
            "DELETE",
            "/api/v1/keys/{key_id}",
            &format!("/api/v1/keys/{id}?purge=true"),
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert_eq!((s, code(&b)), (StatusCode::NOT_FOUND, "key_not_found"));

    // Expired rows are dead too, so they can be deleted without a revoke. The API
    // refuses a past `expires_at`, so age a valid key in the DB.
    let (_, expiring) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": "aged", "scope": {"type": "host"}, "expires_at": in_days(1)}),
        )
        .await;
    let aged = expiring["id"].as_str().unwrap().to_string();
    h.p.db.with(|c| {
        c.execute(
            "UPDATE keys SET expires_at = '2020-01-01T00:00:00Z' WHERE id = ?1",
            [&aged],
        )
        .unwrap()
    });
    let (s, _, b) = h
        .api(
            "DELETE",
            "/api/v1/keys/{key_id}",
            &format!("/api/v1/keys/{aged}?purge=true"),
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");

    // The one live host key still protects itself: revoking it stays refused (D3), so
    // the delete path can never empty the platform of its last administrator.
    let boot_id = h.ordinary_first_key();
    let (s, _, b) = h
        .api(
            "DELETE",
            "/api/v1/keys/{key_id}",
            &format!("/api/v1/keys/{boot_id}?purge=true"),
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert_eq!((s, code(&b)), (StatusCode::CONFLICT, "key_not_revoked"));
}

#[tokio::test]
async fn rotating_a_key_replaces_only_its_token_and_keeps_its_scope() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    let (s, _) = h
        .send(
            "POST",
            "/api/v1/apps",
            "/api/v1/apps",
            BOOTSTRAP,
            json!({"id": "alpha"}),
        )
        .await;
    assert!(s.is_success(), "{s}");

    // A host key, an app-set key (its stored scope is the point) and a single-app key.
    let (_, host) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": "operator", "scope": {"type": "host"}}),
        )
        .await;
    let before_host = host["id"].as_str().unwrap().to_string();
    let (_, set) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": "release bot", "scope": {"type": "apps", "apps": [
                {"app": "alpha", "permissions": {"data_access": true, "deploy": true}}],
                "app_management": {"create_apps": true, "max_apps": 3}}}),
        )
        .await;
    let set_id = set["id"].as_str().unwrap().to_string();
    let set_scope = set["scope"].clone();
    let old_set_token = set["token"].as_str().unwrap().to_string();
    let (_, app) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": "notes agent", "scope": {"type": "app", "app": "alpha"},
                   "expires_at": in_days(30)}),
        )
        .await;
    let app_id = app["id"].as_str().unwrap().to_string();

    // D65: the new token works at once, in the stored shape, with the same row.
    let (s, _, rotated) = h
        .api(
            "POST",
            "/api/v1/keys/{key_id}/rotate",
            &format!("/api/v1/keys/{set_id}/rotate"),
            Some(BOOTSTRAP),
            Some(json!({})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{rotated}");
    let new_token = rotated["token"].as_str().unwrap().to_string();
    assert_ne!(new_token, old_set_token);
    assert_eq!(rotated["id"], json!(set_id));
    assert_eq!(rotated["name"], json!("release bot"));
    assert_eq!(rotated["scope"], set_scope, "scope unchanged: {rotated}");
    assert_eq!(rotated["revoked_at"], Value::Null);
    assert_eq!(rotated["supplied"], json!(false));
    let (s, _) = h
        .get("/api/v1/apps", "/api/v1/apps", Some(&new_token))
        .await;
    assert_eq!(s, StatusCode::OK, "the rotated token authenticates");
    let (s, old) = h
        .get("/api/v1/apps", "/api/v1/apps", Some(&old_set_token))
        .await;
    assert_eq!((s, code(&old)), (StatusCode::UNAUTHORIZED, "invalid_key"));
    // The old token is nowhere in storage; only the new hash is.
    let stored = h.p.db.with(|c| {
        c.query_row(
            "SELECT token_hash FROM keys WHERE id = ?1",
            [&set_id],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    });
    assert_eq!(stored, platform_gateway::keys::hash(&new_token));
    let listed = h
        .get("/api/v1/keys", "/api/v1/keys", Some(&new_token))
        .await
        .1;
    assert!(
        !listed.to_string().contains(&new_token) && !listed.to_string().contains(&stored),
        "a rotation token is shown once, like a create response: {listed}"
    );

    // Expiry, permissions and row identity survive: an expiring key keeps its expiry.
    let (s, _, rotated) = h
        .api(
            "POST",
            "/api/v1/keys/{key_id}/rotate",
            &format!("/api/v1/keys/{app_id}/rotate"),
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{rotated}");
    assert_eq!(rotated["expires_at"], app["expires_at"], "{rotated}");
    assert_eq!(rotated["scope"], app["scope"]);
    let app_token = rotated["token"].as_str().unwrap().to_string();
    assert_eq!(
        h.get("/api/v1/apps/{id}", "/api/v1/apps/alpha", Some(&app_token))
            .await
            .0,
        StatusCode::OK
    );

    // Only a host rotates. An app key is refused for any key, its own included.
    for (caller, target) in [(&app_token, &app_id), (&app_token, &before_host)] {
        let (s, _, b) = h
            .api(
                "POST",
                "/api/v1/keys/{key_id}/rotate",
                &format!("/api/v1/keys/{target}/rotate"),
                Some(caller),
                None,
            )
            .await;
        assert_eq!((s, code(&b)), (StatusCode::FORBIDDEN, "forbidden_scope"));
    }
    // Unknown and malformed IDs are 404, exactly like revoke.
    for bad in ["k_zzzzzzzzzzzzzzzz", "not-an-id"] {
        let (s, _, b) = h
            .api(
                "POST",
                "/api/v1/keys/{key_id}/rotate",
                &format!("/api/v1/keys/{bad}/rotate"),
                Some(BOOTSTRAP),
                None,
            )
            .await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::NOT_FOUND, "key_not_found"),
            "{bad}"
        );
    }

    // Revoking rotates in one step: the key is dead and its old value is unusable.
    let (s, _, revoked) = h
        .api(
            "DELETE",
            "/api/v1/keys/{key_id}",
            &format!("/api/v1/keys/{app_id}"),
            Some(BOOTSTRAP),
            Some(json!({"rotate": true})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{revoked}");
    assert!(revoked["revoked_at"].is_string(), "{revoked}");
    let retired = revoked["token"].as_str().unwrap().to_string();
    // The pre-rotation token is not the row's credential any more, so it is unknown; the
    // rotated token belongs to a revoked row. Neither authenticates anything.
    let (s, b) = h
        .get("/api/v1/apps", "/api/v1/apps", Some(&app_token))
        .await;
    assert_eq!((s, code(&b)), (StatusCode::UNAUTHORIZED, "invalid_key"));
    let (s, b) = h.get("/api/v1/apps", "/api/v1/apps", Some(&retired)).await;
    assert_eq!((s, code(&b)), (StatusCode::UNAUTHORIZED, "key_revoked"));
    // An absent body is still the ordinary revoke and reports no token.
    let (s, _, plain) = h
        .api(
            "DELETE",
            "/api/v1/keys/{key_id}",
            &format!("/api/v1/keys/{set_id}"),
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{plain}");
    assert!(plain.get("token").is_none(), "{plain}");
    assert!(plain["revoked_at"].is_string());
}

/// D159: `POST /api/v1/keys/claim` as a client sends it: the code as a bearer, no body.
async fn claim(h: &Harness, code: &str) -> (StatusCode, Value) {
    let (s, _, b) = h
        .api(
            "POST",
            "/api/v1/keys/claim",
            "/api/v1/keys/claim",
            Some(code),
            None,
        )
        .await;
    (s, b)
}

async fn works(h: &Harness, token: &str) -> bool {
    raw(&h.shared, "GET", MGMT, "/api/v1/info", Some(token), None)
        .await
        .0
        == StatusCode::OK
}

async fn new_key(h: &Harness, scope: Value, expires_at: Value) -> Value {
    let (s, key) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": "agent", "scope": scope, "expires_at": expires_at}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{key}");
    key
}

async fn rotate(h: &Harness, id: &str) -> Value {
    let (s, _, b) = h
        .api(
            "POST",
            "/api/v1/keys/{key_id}/rotate",
            &format!("/api/v1/keys/{id}/rotate"),
            Some(BOOTSTRAP),
            Some(json!({})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    b
}

async fn patch_key(h: &Harness, id: &str, body: Value) {
    let (s, b) = h
        .send(
            "PATCH",
            "/api/v1/keys/{key_id}",
            &format!("/api/v1/keys/{id}"),
            BOOTSTRAP,
            body,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

fn text<'a>(v: &'a Value, pointer: &str) -> &'a str {
    v.pointer(pointer).and_then(Value::as_str).unwrap()
}

#[tokio::test]
async fn a_claim_code_mints_one_secondary_key_for_an_app_key_only() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    h.create_app("alpha").await;

    let host = new_key(&h, json!({"type": "host"}), Value::Null).await;
    assert!(host.get("claim").is_none(), "{host}");
    let rotated_host = rotate(&h, text(&host, "/id")).await;
    assert!(rotated_host.get("claim").is_none(), "{rotated_host}");

    let scope = json!({"type": "app", "app": "alpha"});
    let key = new_key(&h, scope, Value::Null).await;
    let (id, primary, code) = (
        text(&key, "/id"),
        text(&key, "/token"),
        text(&key, "/claim/code"),
    );
    assert_ne!(primary, code);
    // The code is not a credential for anything else.
    assert!(!works(&h, code).await);
    let (s, _) = claim(&h, primary).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    // Concurrent redemption: exactly one wins.
    let (a, b, c) = tokio::join!(claim(&h, code), claim(&h, code), claim(&h, code));
    let results = [a, b, c];
    let won: Vec<_> = results
        .iter()
        .filter(|(s, _)| *s == StatusCode::OK)
        .collect();
    assert_eq!(won.len(), 1, "{results:?}");
    for (s, b) in results.iter().filter(|(s, _)| *s != StatusCode::OK) {
        assert_eq!(*s, StatusCode::UNAUTHORIZED);
        assert_eq!(b["error"]["code"], "invalid_claim");
    }
    let secondary = won[0].1.as_str().unwrap().to_string();
    assert!(secondary != primary && secondary != code);
    assert_eq!(claim(&h, code).await.0, StatusCode::UNAUTHORIZED, "replay");

    // Both credentials are the same key: same ID and scope.
    for token in [primary, secondary.as_str()] {
        let (s, _, info) = raw(&h.shared, "GET", MGMT, "/api/v1/info", Some(token), None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(info["caller"]["key_id"], id);
        assert_eq!(info["caller"]["scope"]["app"], "alpha");
        let (s, _, _) = raw(&h.shared, "GET", MGMT, "/api/v1/keys", Some(token), None).await;
        assert_eq!(s, StatusCode::FORBIDDEN);
    }
    // Only hashes are stored.
    let stored: String = h.p.db.with(|c| {
        c.query_row(
            "SELECT token_hash || coalesce(secondary_hash,'') || coalesce(claim_hash,'') FROM keys WHERE id = ?1",
            [id],
            |r| r.get(0),
        )
        .unwrap()
    });
    assert!(!stored.contains(&secondary) && !stored.contains(primary));

    // Disabled and enabled again: both follow.
    patch_key(&h, id, json!({"enabled": false})).await;
    assert!(!works(&h, primary).await && !works(&h, &secondary).await);
    patch_key(&h, id, json!({"enabled": true})).await;
    assert!(works(&h, primary).await && works(&h, &secondary).await);

    // Rotation ends both and the claim, and issues one new pair.
    let rotated = rotate(&h, id).await;
    assert!(!works(&h, primary).await && !works(&h, &secondary).await);
    let unused = text(&rotated, "/claim/code").to_string();
    let again = rotate(&h, id).await;
    assert_eq!(claim(&h, &unused).await.0, StatusCode::UNAUTHORIZED);
    let (s, second) = claim(&h, text(&again, "/claim/code")).await;
    assert_eq!(s, StatusCode::OK);
    let second = second.as_str().unwrap();
    assert!(works(&h, second).await);

    // Editing to host scope never turns the agent's copy into a host key.
    patch_key(&h, id, json!({"scope": {"type": "host"}})).await;
    assert!(works(&h, text(&again, "/token")).await);
    assert!(!works(&h, second).await);
}

#[tokio::test]
async fn a_claim_dies_with_its_key_and_its_clock_and_old_keys_are_unchanged() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    h.create_app("alpha").await;
    // A key that may create apps is an app key too.
    let creator =
        json!({"type": "apps", "apps": [], "app_management": {"create_apps": true, "max_apps": 2}});

    // The claim never outlives the key, at issue or after an edit.
    let soon = |seconds: i64| db::fmt(db::now() + time::Duration::seconds(seconds));
    let end = soon(120);
    let key = new_key(&h, creator.clone(), json!(end)).await;
    assert_eq!(text(&key, "/claim/expires_at"), end);
    let long = new_key(&h, creator.clone(), Value::Null).await;
    let id = text(&long, "/id");
    let shorter = soon(60);
    patch_key(&h, id, json!({"expires_at": shorter})).await;
    let claim_end = |id: &str| -> String {
        h.p.db.with(|c| {
            c.query_row(
                "SELECT claim_expires_at FROM keys WHERE id = ?1",
                [id],
                |r| r.get(0),
            )
            .unwrap()
        })
    };
    assert_eq!(claim_end(id), shorter);

    // Expired claim.
    h.p.db.with(|c| {
        c.execute(
            "UPDATE keys SET claim_expires_at = ?2 WHERE id = ?1",
            [id, soon(-1).as_str()],
        )
        .unwrap()
    });
    let (s, b) = claim(&h, text(&long, "/claim/code")).await;
    assert_eq!(
        (s, &b["error"]["code"]),
        (StatusCode::UNAUTHORIZED, &json!("invalid_claim"))
    );

    // A disabled key refuses without consuming the claim.
    let id = text(&key, "/id");
    let code = text(&key, "/claim/code");
    patch_key(&h, id, json!({"enabled": false})).await;
    assert_eq!(claim(&h, code).await.1["error"]["code"], "key_disabled");
    patch_key(&h, id, json!({"enabled": true})).await;
    assert_eq!(claim(&h, code).await.0, StatusCode::OK);

    // Revoked, with and without rotation.
    for body in [None, Some(json!({"rotate": true}))] {
        let key = new_key(&h, creator.clone(), Value::Null).await;
        let rotating = body.is_some();
        let (s, _, b) = h
            .api(
                "DELETE",
                "/api/v1/keys/{key_id}",
                &format!("/api/v1/keys/{}", text(&key, "/id")),
                Some(BOOTSTRAP),
                body,
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert!(b.get("claim").is_none());
        let (s, b) = claim(&h, text(&key, "/claim/code")).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        let expected = if rotating {
            "invalid_claim"
        } else {
            "key_revoked"
        };
        assert_eq!(b["error"]["code"], expected);
    }

    // Rotation racing redemption: whatever the order, nothing from before survives.
    for _ in 0..8 {
        let key = new_key(&h, creator.clone(), Value::Null).await;
        let (claimed, _) = tokio::join!(
            claim(&h, text(&key, "/claim/code")),
            rotate(&h, text(&key, "/id"))
        );
        if claimed.0 == StatusCode::OK {
            assert!(!works(&h, claimed.1.as_str().unwrap()).await);
        }
        assert!(!works(&h, text(&key, "/token")).await);
    }

    // A key from before this change: works as it did, gains a claim only by rotating.
    let old = new_key(&h, creator, Value::Null).await;
    let id = text(&old, "/id");
    h.p.db.with(|c| {
        c.execute(
            "UPDATE keys SET claim_hash = NULL, claim_expires_at = NULL WHERE id = ?1",
            [id],
        )
        .unwrap()
    });
    assert!(works(&h, text(&old, "/token")).await);
    assert!(rotate(&h, id).await.get("claim").is_some());
}

#[tokio::test]
async fn a_supplied_key_is_only_ever_rotated_through_its_variable() {
    const CONFIGURED: &str = "configured-management-key-0123456789-abc";
    let dir = tempfile::tempdir().unwrap();
    let p = start(
        dir.path(),
        &[("MANAGEMENT_KEY", CONFIGURED.into())],
        std::sync::Arc::new(FakeProvisioner::default()),
    )
    .await
    .unwrap();
    let router = Harness::shared_router(&p);
    let (s, _, keys) = raw(&router, "GET", MGMT, "/api/v1/keys", Some(CONFIGURED), None).await;
    assert_eq!(s, StatusCode::OK, "{keys}");
    let management = keys["keys"]
        .as_array()
        .unwrap()
        .iter()
        .find(|k| k["supplied"] == true)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    // D65/D45: the API cannot rotate it — the variable would restore its own value at the
    // next start, so the call changes nothing and says what to do instead.
    let (s, _, b) = raw(
        &router,
        "POST",
        MGMT,
        &format!("/api/v1/keys/{management}/rotate"),
        Some(CONFIGURED),
        None,
    )
    .await;
    assert_eq!((s, code(&b)), (StatusCode::CONFLICT, "supplied_key"));
    let (s, _, b) = raw(
        &router,
        "DELETE",
        MGMT,
        &format!("/api/v1/keys/{management}"),
        Some(CONFIGURED),
        Some(("application/json", br#"{"rotate":true}"#.to_vec())),
    )
    .await;
    assert_eq!((s, code(&b)), (StatusCode::CONFLICT, "supplied_key"));
    // The value still authenticates and nothing about the row moved.
    let (s, _, again) = raw(&router, "GET", MGMT, "/api/v1/keys", Some(CONFIGURED), None).await;
    assert_eq!(s, StatusCode::OK, "{again}");
    assert_eq!(
        again["keys"], keys["keys"],
        "a refused rotation writes nothing"
    );
    drop((p, router));

    // The variable is the rotation path: a new value replaces that same row's credential.
    const ROTATED: &str = "configured-management-key-0123456789-xyz";
    let p = start(
        dir.path(),
        &[("MANAGEMENT_KEY", ROTATED.into())],
        std::sync::Arc::new(FakeProvisioner::default()),
    )
    .await
    .unwrap();
    let router = Harness::shared_router(&p);
    let (s, _, b) = raw(&router, "GET", MGMT, "/api/v1/keys", Some(ROTATED), None).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let rows = b["keys"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{b}");
    assert_eq!(rows[0]["id"], json!(management), "same row: {b}");
    assert_eq!(rows[0]["supplied"], json!(true));
    let (s, _, old) = raw(&router, "GET", MGMT, "/api/v1/keys", Some(CONFIGURED), None).await;
    assert_eq!((s, code(&old)), (StatusCode::UNAUTHORIZED, "invalid_key"));
}

#[tokio::test]
async fn app_provisioning_listing_isolation_and_503() {
    let h = Harness::new().await;
    // No app base: the management hostname is the base. A custom name routes beside it.
    let (s, b) = h.send("POST", "/api/v1/apps", "/api/v1/apps", BOOTSTRAP, json!({"id": "alpha", "hostnames": ["Alpha.Example.Org.", "alpha.example.org"], "superuser": {"email": "a@example.test", "password": "correct-horse-battery"}})).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert_eq!(b["hostname"], "alpha.manage.example.test");
    assert_eq!(
        b["hostnames"],
        json!([
            {"hostname": "alpha.manage.example.test", "kind": "generated", "primary": true},
            {"hostname": "alpha.example.org", "kind": "custom", "primary": false}
        ])
    );
    assert!(b.get("hostname_template").is_none());
    assert_eq!(
        b["superuser"],
        json!({"email": "a@example.test", "created": true})
    );
    assert_eq!(
        b["state"],
        json!({"lifecycle": "undeployed", "mode": "on-demand", "health": "unknown", "runtime": "stopped", "active_version": null})
    );
    assert!(
        !b.to_string().contains("correct-horse"),
        "the password is never echoed"
    );
    for sub in ["pb_data", "releases", "logs", "tmp"] {
        assert!(h.p.app_dir("alpha").join(sub).is_dir());
    }
    h.set_base_domain("example.test").await;
    let (_, b) = h.send("POST", "/api/v1/apps", "/api/v1/apps", BOOTSTRAP, json!({"id": "beta", "mode": "disabled", "superuser": {"email": "b@example.test", "password": "correct-horse-battery"}})).await;
    assert_eq!(
        (b["hostname"].as_str(), b["state"]["mode"].as_str()),
        (Some("beta.example.test"), Some("disabled"))
    );
    // The password is not stored anywhere in the data dir (DB, WAL, files).
    for entry in walk(h.dir.path()) {
        let bytes = std::fs::read(&entry).unwrap_or_default();
        assert!(
            !bytes.windows(12).any(|w| w == b"correct-hors"),
            "password found in {}",
            entry.display()
        );
    }
    let (status, body) = h
        .send(
            "POST",
            "/api/v1/apps",
            "/api/v1/apps",
            BOOTSTRAP,
            json!({"id": "name-only"}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    assert!(body.get("superuser").is_none());
    let managed: i64 = h.p.db.run(|c| c.query_row("SELECT count(*) FROM delegated_admin WHERE app_id = 'name-only' AND policy IS NULL", [], |r| r.get(0))).await.unwrap();
    assert_eq!(managed, 1);
    // Default state: a human superuser does not replace the managed identity, and the
    // identity carries no policy (no delegated access until a host enrolls the app).
    let managed: i64 = h.p.db.run(|c| c.query_row("SELECT count(*) FROM delegated_admin WHERE app_id IN ('alpha','beta') AND policy IS NULL", [], |r| r.get(0))).await.unwrap();
    assert_eq!(managed, 2);
    // A failed managed step publishes nothing and stores no credential; the retry succeeds.
    let su_ok = json!({"email": "n@example.test", "password": "correct-horse-battery"});
    for body in [
        json!({"id": "nomanaged"}),
        json!({"id": "nomanaged", "superuser": su_ok}),
    ] {
        let (s, b) = h
            .send("POST", "/api/v1/apps", "/api/v1/apps", BOOTSTRAP, body)
            .await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::INTERNAL_SERVER_ERROR, "provisioning_failed")
        );
        let rows: i64 = h.p.db.run(|c| c.query_row("SELECT (SELECT count(*) FROM delegated_admin WHERE app_id='nomanaged')+(SELECT count(*) FROM apps WHERE id='nomanaged')", [], |r| r.get(0))).await.unwrap();
        assert_eq!(rows, 0);
        assert!(!h.p.app_dir("nomanaged").exists());
    }
    // Conflicts and validation.
    let su = json!({"email": "a@example.test", "password": "correct-horse-battery"});
    let cases = [
        (
            json!({"id": "alpha", "hostnames": ["other.example.org"], "superuser": su}),
            StatusCode::CONFLICT,
            "app_exists",
        ),
        (
            json!({"id": "gamma", "hostnames": ["alpha.example.org"], "superuser": su}),
            StatusCode::CONFLICT,
            "hostname_taken",
        ),
        (
            json!({"id": "gamma", "hostnames": [MGMT], "superuser": su}),
            StatusCode::CONFLICT,
            "hostname_taken",
        ),
        (
            json!({"id": "gamma", "hostnames": ["gamma.#.example.test"], "superuser": su}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_hostname",
        ),
        (
            json!({"id": "gamma", "hostnames": ["#"], "superuser": su}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_hostname",
        ),
        (
            json!({"id": "Gamma", "superuser": su}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
        ),
        (
            json!({"id": "gamma", "mode": "sleepy", "superuser": su}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
        ),
        (
            json!({"id": "gamma", "superuser": {"email": "a@example.test", "password": "short"}}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "superuser_invalid",
        ),
        (
            json!({"id": "gamma", "superuser": {"email": "not-an-email", "password": "correct-horse-battery"}}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "superuser_invalid",
        ),
        (
            json!({"id": "gamma", "superuser": {"email": "reject@example.test", "password": "correct-horse-battery"}}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "superuser_invalid",
        ),
        (
            json!({"id": "gamma", "superuser": {"email": "fail@example.test", "password": "correct-horse-battery"}}),
            StatusCode::INTERNAL_SERVER_ERROR,
            "provisioning_failed",
        ),
        (
            json!({"id": "gamma", "superuser": su, "extra": true}),
            StatusCode::BAD_REQUEST,
            "bad_request",
        ),
    ];
    for (body, status, want) in cases {
        let (s, b) = h
            .send(
                "POST",
                "/api/v1/apps",
                "/api/v1/apps",
                BOOTSTRAP,
                body.clone(),
            )
            .await;
        assert_eq!((s, code(&b)), (status, want), "{body}");
        assert!(!b.to_string().contains("correct-horse"));
    }
    assert!(
        !h.p.app_dir("gamma").exists()
            && h.p
                .db
                .with(|c| platform_gateway::db::get_app(c, "gamma").unwrap())
                .is_none(),
        "failed creations leave no trace"
    );
    // Listing, detail and cross-app isolation.
    let (_, l) = h.get("/api/v1/apps", "/api/v1/apps", Some(BOOTSTRAP)).await;
    assert_eq!(
        l["apps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["alpha", "beta", "name-only"]
    );
    let key = h.app_key("alpha").await;
    let (_, l) = h.get("/api/v1/apps", "/api/v1/apps", Some(&key)).await;
    assert_eq!(l["apps"].as_array().unwrap().len(), 1);
    assert_eq!(
        h.get("/api/v1/apps/{id}", "/api/v1/apps/alpha", Some(&key))
            .await
            .0,
        StatusCode::OK
    );
    let (s, b) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/beta", Some(&key))
        .await;
    assert_eq!((s, code(&b)), (StatusCode::NOT_FOUND, "app_not_found"));
    let (s, b) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/ghost", Some(BOOTSTRAP))
        .await;
    assert_eq!((s, code(&b)), (StatusCode::NOT_FOUND, "app_not_found"));
    // The undeployed hostname answers 503 without waking anything; unknown hosts 404.
    let (s, hd, b) = raw(&h.shared, "GET", "alpha.example.org", "/", None, None).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::SERVICE_UNAVAILABLE, "app_undeployed")
    );
    assert!(hd.get("retry-after").is_none());
    assert_eq!(
        h.p.runtimes.lock().unwrap()["alpha"].runtime_name(),
        "stopped"
    );
    assert_eq!(
        h.p.capacity
            .active
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );
    let (s, _, b) = raw(
        &h.shared,
        "POST",
        "beta.example.test",
        "/api/anything",
        None,
        Some(("application/json", b"{}".to_vec())),
    )
    .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::SERVICE_UNAVAILABLE, "app_undeployed")
    );
}

fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(walk(&p))
        } else {
            out.push(p)
        }
    }
    out
}

#[tokio::test]
async fn state_dependent_answers_for_app_hostnames() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    h.create_app("alpha").await;
    let host = "alpha.example.test";
    // Seeded as a deployed app looks: an active release recorded in the DB.
    let set = |lifecycle: &str| {
        h.p.db.with(|c| {
            c.execute(
                "UPDATE apps SET lifecycle = ?1, active_version = '1.0.0' WHERE id = 'alpha'",
                [lifecycle],
            )
            .unwrap()
        });
    };
    let set_mode = |mode: &str| {
        h.p.db.with(|c| c.execute("UPDATE app_variables SET value = ?1 WHERE app_id = 'alpha' AND name = 'PLATFORM_MODE'", [mode]).unwrap());
    };
    set("deployed");
    set_mode("disabled");
    h.p.reload_routes().await.unwrap();
    let (s, _, b) = raw(&h.shared, "GET", host, "/", None, None).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::SERVICE_UNAVAILABLE, "app_disabled")
    );
    set("maintenance");
    h.p.reload_routes().await.unwrap();
    let (s, hd, b) = raw(&h.shared, "GET", host, "/", None, None).await;
    assert_eq!(
        (s, code(&b), hd["retry-after"].to_str().unwrap()),
        (StatusCode::SERVICE_UNAVAILABLE, "app_unavailable", "5")
    );
    set("deleting");
    h.p.reload_routes().await.unwrap();
    let (s, _, b) = raw(&h.shared, "GET", host, "/", None, None).await;
    assert_eq!((s, code(&b)), (StatusCode::NOT_FOUND, "unknown_host"));
    // Deployed, on-demand but the release directory is missing: a clean 503, no worker, health recorded.
    set("deployed");
    set_mode("on-demand");
    h.p.reload_routes().await.unwrap();
    let (s, _, b) = raw(&h.shared, "GET", host, "/", None, None).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::SERVICE_UNAVAILABLE, "app_unavailable")
    );
    let (_, a) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/alpha", Some(BOOTSTRAP))
        .await;
    assert_eq!(
        (
            a["state"]["health"].as_str(),
            a["state"]["runtime"].as_str(),
            a["state"]["active_version"].as_str()
        ),
        (Some("start_failed"), Some("stopped"), Some("1.0.0"))
    );
    assert_eq!(
        h.p.capacity
            .active
            .load(std::sync::atomic::Ordering::SeqCst),
        0,
        "capacity is released after a failed start"
    );
}

#[tokio::test]
async fn deletion_is_confirmed_exact_and_complete() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    h.create_app("alpha").await;
    h.create_app("alphabet").await;
    let akey = h.app_key("alpha").await;
    let other = h.app_key("alphabet").await;
    let path = "/api/v1/apps/alpha";
    std::fs::write(h.p.app_dir("alpha").join("pb_data").join("data.db"), b"x").unwrap();
    // App keys cannot delete; a wrong or missing confirmation deletes nothing.
    let (s, _, b) = h
        .api("DELETE", "/api/v1/apps/{id}", path, Some(&akey), None)
        .await;
    assert_eq!((s, code(&b)), (StatusCode::FORBIDDEN, "forbidden_scope"));
    for q in [
        "",
        "?confirm=",
        "?confirm=alphabet",
        "?confirm=ALPHA",
        "?confirm=alpha%20",
    ] {
        let (s, _, b) = h
            .api(
                "DELETE",
                "/api/v1/apps/{id}",
                &format!("{path}{q}"),
                Some(BOOTSTRAP),
                None,
            )
            .await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::UNPROCESSABLE_ENTITY, "confirmation_mismatch"),
            "{q:?}"
        );
    }
    assert!(
        h.p.app_dir("alpha")
            .join("pb_data")
            .join("data.db")
            .exists()
    );
    let (s, _, b) = h
        .api(
            "DELETE",
            "/api/v1/apps/{id}",
            "/api/v1/apps/ghost?confirm=ghost",
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert_eq!((s, code(&b)), (StatusCode::NOT_FOUND, "app_not_found"));
    let (s, _, b) = h
        .api(
            "DELETE",
            "/api/v1/apps/{id}",
            &format!("{path}?confirm=alpha"),
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(
        (
            b["id"].as_str(),
            b["deleted"].as_bool(),
            b["keys_removed"].as_u64(),
            b["worker_stopped"].as_bool()
        ),
        (Some("alpha"), Some(true), Some(1), Some(false))
    );
    assert!(!h.p.app_dir("alpha").exists());
    assert!(
        h.p.app_dir("alphabet").is_dir(),
        "a prefix-sharing sibling is untouched"
    );
    assert!(
        std::fs::read_dir(h.p.app_dir("alphabet").parent().unwrap())
            .unwrap()
            .all(|e| !e
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".deleted-"))
    );
    let (s, b) = h.get("/api/v1/apps/{id}", path, Some(BOOTSTRAP)).await;
    assert_eq!((s, code(&b)), (StatusCode::NOT_FOUND, "app_not_found"));
    let (s, b) = h.get("/api/v1/apps", "/api/v1/apps", Some(&akey)).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNAUTHORIZED, "invalid_key"),
        "its keys went with it"
    );
    assert_eq!(
        h.get("/api/v1/apps/{id}", "/api/v1/apps/alphabet", Some(&other))
            .await
            .0,
        StatusCode::OK
    );
    let (s, _, b) = raw(&h.shared, "GET", "alpha.example.test", "/", None, None).await;
    assert_eq!((s, code(&b)), (StatusCode::NOT_FOUND, "unknown_host"));
    // The ID and hostname can be reused.
    h.create_app("alpha").await;
}

#[tokio::test]
async fn deletion_reports_failed_archive_cleanup_and_startup_retries() {
    let h = Harness::new().await;
    h.create_app("alpha").await;
    let root = h.dir.path().join("backups");
    let archive = root.join("alpha/manual/test.zip");
    std::fs::create_dir_all(archive.parent().unwrap()).unwrap();
    std::fs::write(&archive, b"synthetic").unwrap();
    let saved = root.with_file_name("saved");
    std::fs::rename(&root, &saved).unwrap();
    std::fs::write(&root, b"not a directory").unwrap();
    let (status, _, body) = h
        .api(
            "DELETE",
            "/api/v1/apps/{id}",
            "/api/v1/apps/alpha?confirm=alpha",
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(code(&body), "deletion_incomplete");
    assert_eq!(body["error"]["details"]["remaining"][0], "backup_archives");
    let dir = h.close();
    std::fs::remove_file(&root).unwrap();
    std::fs::rename(saved, root).unwrap();
    assert!(archive.exists());
    let _again = start(
        dir.path(),
        &[],
        std::sync::Arc::new(FakeProvisioner::default()),
    )
    .await
    .unwrap();
    assert!(!archive.exists());
}

#[tokio::test]
async fn deletion_resumes_after_a_crash() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    h.create_app("alpha").await;
    h.create_app("beta").await;
    h.create_app("sibling").await;
    // Recover both before and after the directory rename, and sweep already committed deletions.
    h.p.db.with(|c| {
        assert!(platform_gateway::db::mark_deleting(c, "alpha").unwrap());
        assert!(platform_gateway::db::mark_deleting(c, "beta").unwrap());
    });
    let staged = h.dir.path().join("apps/.deleted-beta-1");
    std::fs::rename(h.p.app_dir("beta"), &staged).unwrap();
    std::fs::create_dir_all(h.dir.path().join("apps/.deleted-ghost-1/pb_data")).unwrap();
    let dir = h.close();
    let again = start(
        dir.path(),
        &[],
        std::sync::Arc::new(FakeProvisioner::default()),
    )
    .await
    .unwrap();
    assert!(
        again
            .db
            .with(|c| platform_gateway::db::get_app(c, "alpha").unwrap())
            .is_none()
    );
    assert!(!again.app_dir("alpha").exists() && !dir.path().join("apps/.deleted-ghost-1").exists());
    assert!(!staged.exists() && !again.app_dir("beta").exists());
    assert!(
        again
            .db
            .with(|c| platform_gateway::db::get_app(c, "beta").unwrap())
            .is_none()
    );
    assert!(again.app_dir("sibling").is_dir());
}

#[tokio::test]
async fn variables_secrets_and_reserved_settings() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    h.create_app("alpha").await;
    h.create_app("beta").await;
    let akey = h.app_key("alpha").await;
    let url = "/api/v1/apps/alpha/variables";
    let t = "/api/v1/apps/{id}/variables";
    let (_, b) = h.get(t, url, Some(&akey)).await;
    let names: Vec<_> = b["variables"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["name"].as_str().unwrap())
        .collect();
    // D72: the platform-set public URL is listed beside the settings, read-only.
    let url_env = platform_gateway::naming::public_url_env();
    let mut expected = vec![
        "PLATFORM_ADMIN_UI",
        "PLATFORM_EGRESS",
        "PLATFORM_EXEC_TIMEOUT",
        "PLATFORM_IDLE_TIMEOUT",
        "PLATFORM_LAN_EGRESS",
        "PLATFORM_MEMORY_LIMIT",
        "PLATFORM_MODE",
        "PLATFORM_NOTIFY",
        "PLATFORM_STORAGE_ALLOWANCE",
        url_env.as_str(),
    ];
    expected.sort_unstable();
    assert_eq!(names, expected);
    assert!(
        b["variables"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["reserved"] == true && (v["read_only"] == (v["name"] == url_env.as_str())))
    );
    // An app key sets ordinary variables and a secret.
    let (s, b) = h.send("PATCH", t, url, &akey, json!({"variables": {"SMTP_HOST": {"value": "smtp.example.test"}, "SMTP_PASSWORD": {"value": "s3cret-value-xyz", "secret": true}}})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["restart"]["outcome"], "dormant");
    let text = b.to_string();
    assert!(
        !text.contains("s3cret-value-xyz"),
        "secrets are redacted in the PATCH response"
    );
    let vars = b["variables"].as_array().unwrap();
    let pw = vars.iter().find(|v| v["name"] == "SMTP_PASSWORD").unwrap();
    assert_eq!(
        (
            pw["secret"].clone(),
            pw["value"].clone(),
            pw["reserved"].clone()
        ),
        (json!(true), Value::Null, json!(false))
    );
    let host = vars.iter().find(|v| v["name"] == "SMTP_HOST").unwrap();
    assert_eq!(host["value"], "smtp.example.test");
    // Redacted on read for every caller, including the host key.
    for key in [akey.as_str(), BOOTSTRAP] {
        let (_, b) = h.get(t, url, Some(key)).await;
        assert!(!b.to_string().contains("s3cret-value-xyz"));
    }
    // Sealed at rest: no plaintext anywhere in the data dir, and it decrypts with the key and the right AAD.
    h.p.db.with(|c| {
        c.query_row("PRAGMA wal_checkpoint(FULL)", [], |_| Ok(()))
            .unwrap()
    });
    for entry in walk(h.dir.path()) {
        let bytes = std::fs::read(&entry).unwrap_or_default();
        assert!(
            !bytes.windows(16).any(|w| w == b"s3cret-value-xyz"),
            "plaintext secret in {}",
            entry.display()
        );
    }
    let sealed: Vec<u8> = h.p.db.with(|c| {
        c.query_row(
            "SELECT sealed FROM app_variables WHERE app_id='alpha' AND name='SMTP_PASSWORD'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    });
    assert_eq!(
        h.p.crypto
            .open(
                &sealed,
                &platform_gateway::crypto::aad("alpha", "SMTP_PASSWORD")
            )
            .unwrap(),
        b"s3cret-value-xyz"
    );
    assert!(
        h.p.crypto
            .open(
                &sealed,
                &platform_gateway::crypto::aad("beta", "SMTP_PASSWORD")
            )
            .is_err()
    );
    // Turning a secret into a plain value needs a new value and changes the flag.
    let (s, b) = h
        .send(
            "PATCH",
            t,
            url,
            &akey,
            json!({"variables": {"SMTP_PASSWORD": {"value": "now-public"}}}),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    assert!(
        b["variables"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["name"] == "SMTP_PASSWORD"
                && v["secret"] == false
                && v["value"] == "now-public")
    );
    // Delete with null; deleting a missing variable is fine.
    let (_, b) = h
        .send(
            "PATCH",
            t,
            url,
            &akey,
            json!({"variables": {"SMTP_PASSWORD": null, "NEVER_SET": null}}),
        )
        .await;
    assert!(
        b["variables"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["name"] != "SMTP_PASSWORD")
    );
    // Atomic: one bad entry changes nothing.
    let (s, b) = h
        .send(
            "PATCH",
            t,
            url,
            &akey,
            json!({"variables": {"GOOD_ONE": {"value": "1"}, "HOME": {"value": "/x"}}}),
        )
        .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNPROCESSABLE_ENTITY, "reserved_variable")
    );
    let (_, b) = h.get(t, url, Some(&akey)).await;
    assert!(
        b["variables"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["name"] != "GOOD_ONE")
    );
    // Validation catalogue.
    let rejected = [
        (
            json!({"variables": {"lower": {"value": "x"}}}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
        ),
        (
            json!({"variables": {"A": {"value": "x\u{0}y"}}}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
        ),
        (
            json!({"variables": {"A": {"value": "x".repeat(32 * 1024 + 1)}}}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
        ),
        (
            json!({"variables": {"LD_PRELOAD": {"value": "x"}}}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "reserved_variable",
        ),
        // D11: launcher-owned names are refused for every caller, including the two that
        // were missing from the platform's classifier (pen test, 2026-12-12).
        (
            json!({"variables": {"PB_TRUSTED_PROXY_HEADERS": {"value": "Remote-Address"}}}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "reserved_variable",
        ),
        (
            json!({"variables": {"PB_CLIENT_ADDRESS": {"value": "Remote-Address"}}}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "reserved_variable",
        ),
        // D43: the worker client-address channel is gateway-owned. Both spellings are refused
        // before anything is stored, so no app variable can ever reach a worker under this name.
        (
            json!({"variables": {"remote-address": {"value": "203.0.113.9"}}}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
        ),
        (
            json!({"variables": {"Remote-Address": {"value": "203.0.113.9"}}}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
        ),
        (
            json!({"variables": {"TZ": {"value": "x"}}}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "reserved_variable",
        ),
        (
            json!({"variables": {"A": "plain string"}}),
            StatusCode::BAD_REQUEST,
            "bad_request",
        ),
        (
            json!({"variables": {"A": {"value": 1}}}),
            StatusCode::BAD_REQUEST,
            "bad_request",
        ),
        (
            json!({"variables": {"A": {"value": "x", "secret": "yes"}}}),
            StatusCode::BAD_REQUEST,
            "bad_request",
        ),
        (
            json!({"variables": {"A": {"value": "x", "extra": 1}}}),
            StatusCode::BAD_REQUEST,
            "bad_request",
        ),
        (
            json!({"variables": {}}),
            StatusCode::BAD_REQUEST,
            "bad_request",
        ),
        (json!({}), StatusCode::BAD_REQUEST, "bad_request"),
    ];
    for (body, status, want) in rejected {
        let (s, b) = h.send("PATCH", t, url, &akey, body.clone()).await;
        assert_eq!(
            (s, code(&b)),
            (status, want),
            "{}",
            body.to_string().chars().take(100).collect::<String>()
        );
    }
    let many: serde_json::Map<String, Value> = (0..9)
        .map(|i| (format!("BIG{i}"), json!({"value": "x".repeat(32 * 1024)})))
        .collect();
    let (s, b) = h
        .send("PATCH", t, url, &akey, json!({"variables": many}))
        .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNPROCESSABLE_ENTITY, "validation_failed"),
        "256 KiB total cap"
    );
    // Reserved settings: app keys get 403 before any other check; host keys manage them.
    let (s, b) = h
        .send(
            "PATCH",
            t,
            url,
            &akey,
            json!({"variables": {"PLATFORM_MODE": {"value": "disabled"}}}),
        )
        .await;
    assert_eq!((s, code(&b)), (StatusCode::FORBIDDEN, "reserved_variable"));
    let (s, b) = h
        .send(
            "PATCH",
            t,
            url,
            &akey,
            json!({"variables": {"PLATFORM_NOPE": null}}),
        )
        .await;
    assert_eq!((s, code(&b)), (StatusCode::FORBIDDEN, "reserved_variable"));
    for (name, want) in [
        ("PLATFORM_EGRESS", "validation_failed"),
        ("PLATFORM_LAN_EGRESS", "validation_failed"),
        ("PLATFORM_MEMORY_LIMIT", "validation_failed"),
        ("PLATFORM_NOTIFY", "validation_failed"),
        ("PLATFORM_NOPE", "reserved_variable"),
    ] {
        let (s, b) = h
            .send(
                "PATCH",
                t,
                url,
                BOOTSTRAP,
                json!({"variables": {name: {"value": "1"}}}),
            )
            .await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::UNPROCESSABLE_ENTITY, want),
            "{name}"
        );
    }
    for body in [
        json!({"PLATFORM_MODE": {"value": "sleepy"}}),
        json!({"PLATFORM_MODE": {"value": "disabled", "secret": true}}),
        json!({"PLATFORM_IDLE_TIMEOUT": {"value": "0"}}),
        json!({"PLATFORM_IDLE_TIMEOUT": {"value": "86401"}}),
        json!({"PLATFORM_IDLE_TIMEOUT": {"value": "ten"}}),
        json!({"PLATFORM_IDLE_TIMEOUT": {"value": "+5"}}),
    ] {
        let (s, b) = h
            .send(
                "PATCH",
                t,
                url,
                BOOTSTRAP,
                json!({"variables": body.clone()}),
            )
            .await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::UNPROCESSABLE_ENTITY, "validation_failed"),
            "{body}"
        );
    }
    let (s, b) = h.send("PATCH", t, url, BOOTSTRAP, json!({"variables": {"PLATFORM_MODE": {"value": "always-on"}, "PLATFORM_IDLE_TIMEOUT": {"value": "60"}}})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["state"]["mode"], "always-on");
    assert_eq!(
        h.p.route_snapshot()["alpha.example.test"].idle.as_secs(),
        60
    );
    // Deleting a platform setting resets it to its default.
    let (_, b) = h
        .send(
            "PATCH",
            t,
            url,
            BOOTSTRAP,
            json!({"variables": {"PLATFORM_MODE": null, "PLATFORM_IDLE_TIMEOUT": null}}),
        )
        .await;
    let get = |n: &str| {
        b["variables"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["name"] == n)
            .unwrap()["value"]
            .clone()
    };
    assert_eq!(
        (get("PLATFORM_MODE"), get("PLATFORM_IDLE_TIMEOUT")),
        (json!("on-demand"), json!("300"))
    );
    // The single-name setting was replaced by the hostname endpoints (D51).
    let (s, b) = h
        .send(
            "PATCH",
            t,
            url,
            BOOTSTRAP,
            json!({"variables": {"PLATFORM_HOSTNAME": {"value": "notes.example.test"}}}),
        )
        .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNPROCESSABLE_ENTITY, "unsupported_setting")
    );
    let (_, a) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/alpha", Some(BOOTSTRAP))
        .await;
    assert_eq!(a["hostname"], "alpha.example.test");
    // Cross-app writes are impossible.
    let (s, b) = h
        .send(
            "PATCH",
            t,
            "/api/v1/apps/beta/variables",
            &akey,
            json!({"variables": {"X": {"value": "1"}}}),
        )
        .await;
    assert_eq!((s, code(&b)), (StatusCode::NOT_FOUND, "app_not_found"));
    let (s, b) = h.get(t, "/api/v1/apps/beta/variables", Some(&akey)).await;
    assert_eq!((s, code(&b)), (StatusCode::NOT_FOUND, "app_not_found"));
}

#[tokio::test]
async fn a_launcher_controlled_row_from_an_older_version_is_never_passed_to_a_worker() {
    // D11: an older version could store PB_TRUSTED_PROXY_HEADERS as an app variable. It must
    // not reach a worker (the launcher would refuse the entry and the start would fail), and
    // it must stay deletable so the row can be removed rather than stranded.
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    h.create_app("alpha").await;
    let url = "/api/v1/apps/alpha/variables";
    let t = "/api/v1/apps/{id}/variables";
    h.p.db.with(|c| {
        c.execute(
            "INSERT INTO app_variables(app_id,name,value,secret,updated_at) \
                 VALUES('alpha','PB_TRUSTED_PROXY_HEADERS','Remote-Address',0,'t')",
            [],
        )
        .unwrap()
    });
    let (env, _) = h.p.worker_env("alpha").await.unwrap();
    assert!(
        !env.iter().any(|(k, _)| k == "PB_TRUSTED_PROXY_HEADERS"),
        "a stored launcher-controlled name reaches no worker: {env:?}"
    );
    let (s, b) = h
        .send(
            "PATCH",
            t,
            url,
            BOOTSTRAP,
            json!({"variables": {"PB_TRUSTED_PROXY_HEADERS": null}}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let rows =
        h.p.db
            .with(|c| platform_gateway::db::list_variables(c, "alpha").unwrap());
    assert!(!rows.iter().any(|r| r.name == "PB_TRUSTED_PROXY_HEADERS"));
}

#[tokio::test]
async fn host_settings_reports_the_default_management_host_as_defaulted() {
    use platform_gateway::config::{Config, DEFAULT_MANAGEMENT_HOST};
    // D150, D151: no address set -> the local default, flagged as defaulted, apps beside it.
    let dir = tempfile::tempdir().unwrap();
    let cfg = Config::from_pairs(&[
        ("DATA_DIR".to_string(), dir.path().display().to_string()),
        ("LISTEN".to_string(), "127.0.0.1:0".to_string()),
        ("MANAGEMENT_KEY".to_string(), BOOTSTRAP.to_string()),
    ])
    .unwrap();
    assert!(cfg.management_host_defaulted);
    seed_runtimes(dir.path());
    let p = platform_gateway::startup::build(
        cfg,
        paths(dir.path()),
        std::sync::Arc::new(FakeProvisioner::default()),
    )
    .await
    .unwrap();
    let router = <Harness>::shared_router(&p);
    let req = axum::http::Request::builder()
        .method("GET")
        .uri("/api/v1/host/settings")
        .header("host", DEFAULT_MANAGEMENT_HOST)
        .header("authorization", format!("Bearer {BOOTSTRAP}"))
        .body(axum::body::Body::empty())
        .unwrap();
    let resp = tower::ServiceExt::oneshot(router.clone(), req)
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    let b: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(b["management_host"], DEFAULT_MANAGEMENT_HOST);
    assert_eq!(b["management_host_defaulted"], true);
    assert_eq!(b["app_base"], "localhost");
    assert_eq!(b["base_domain_supplied"], false);
    // These fields are read-only: a PATCH naming one is refused.
    for field in [
        "management_host",
        "management_host_defaulted",
        "app_base",
        "base_domain_supplied",
    ] {
        let req = axum::http::Request::builder()
            .method("PATCH")
            .uri("/api/v1/host/settings")
            .header("host", DEFAULT_MANAGEMENT_HOST)
            .header("authorization", format!("Bearer {BOOTSTRAP}"))
            .header("content-type", "application/json")
            .body(axum::body::Body::from(
                serde_json::json!({ field: "x" }).to_string(),
            ))
            .unwrap();
        let resp = tower::ServiceExt::oneshot(router.clone(), req)
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{field}");
    }
}

#[tokio::test]
async fn base_domain_from_the_environment_sets_both_addresses_and_wins() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = platform_gateway::config::Config::from_pairs(&[
        ("DATA_DIR".to_string(), dir.path().display().to_string()),
        ("LISTEN".to_string(), "127.0.0.1:0".to_string()),
        ("MANAGEMENT_KEY".to_string(), BOOTSTRAP.to_string()),
        ("BASE_DOMAIN".to_string(), "example.org".to_string()),
    ])
    .unwrap();
    seed_runtimes(dir.path());
    let p = platform_gateway::startup::build(
        cfg,
        paths(dir.path()),
        std::sync::Arc::new(FakeProvisioner::default()),
    )
    .await
    .unwrap();
    let router = <Harness>::shared_router(&p);
    let call = |method: &'static str, uri: &'static str, body: Value| {
        let router = router.clone();
        async move {
            let req = axum::http::Request::builder()
                .method(method)
                .uri(uri)
                .header("host", "cargopants.example.org")
                .header("authorization", format!("Bearer {BOOTSTRAP}"))
                .header("content-type", "application/json")
                .body(axum::body::Body::from(body.to_string()))
                .unwrap();
            let resp = tower::ServiceExt::oneshot(router, req).await.unwrap();
            let status = resp.status();
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
                .await
                .unwrap();
            (status, serde_json::from_slice::<Value>(&bytes).unwrap())
        }
    };
    let settings = "/api/v1/host/settings";
    let (s, b) = call("GET", settings, json!({})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["management_host"], "cargopants.example.org");
    assert_eq!(b["management_host_defaulted"], false);
    assert_eq!(b["base_domain"], "example.org");
    assert_eq!(b["app_base"], "example.org");
    assert_eq!(b["base_domain_supplied"], true);
    let (s, b) = call("POST", "/api/v1/apps", json!({"id": "alpha"})).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert_eq!(b["hostname"], "alpha.example.org");
    // The dashboard's own name is never an app.
    let (s, b) = call("POST", "/api/v1/apps", json!({"id": "cargopants"})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    // The environment owns the value: another one is refused, the same one is harmless.
    for other in [json!("other.org"), Value::Null] {
        let (s, b) = call("PATCH", settings, json!({"base_domain": other})).await;
        assert_eq!(s, StatusCode::CONFLICT, "{b}");
        assert_eq!(b["error"]["code"], "supplied_base_domain");
    }
    let (s, b) = call(
        "PATCH",
        settings,
        json!({"base_domain": "example.org", "log_max_age_days": 7}),
    )
    .await;
    assert_eq!((s, &b["log_max_age_days"]), (StatusCode::OK, &json!(7)));
}

#[tokio::test]
async fn host_settings_persist_and_move_hostnames_atomically() {
    let h = Harness::new().await;
    let t = "/api/v1/host/settings";
    let (_, b) = h.get(t, t, Some(BOOTSTRAP)).await;
    // D54: nothing configured yet, so no worker cap (null), not a default.
    assert_eq!(
        b,
        json!({"application_defaults": {"egress": true, "lan_egress": false, "admin_ui": false, "managed_access": true, "mode": "on-demand", "idle_timeout": 300, "exec_timeout": 30, "storage_allowance": "unlimited", "memory_limit": "unlimited"}, "base_domain": null, "app_base": "manage.example.test", "base_domain_supplied": false, "lan_base": null, "max_active_workers": null, "storage_floor_bytes": 268435456u64,
               "request_body_max_bytes": 134217728u64, "log_max_bytes": 20971520u64, "log_max_age_days": 14, "scheduled_jobs_may_sleep": false, "timezone": null,
               "custom_runtimes_available": false, "allow_custom_runtimes": false,
               "management_host": "manage.example.test", "management_host_defaulted": false,
               "unknown_app_redirect_url": null, "unknown_host_redirect_url": null})
    );
    assert_eq!(
        h.p.capacity.max.load(std::sync::atomic::Ordering::SeqCst),
        0
    );
    let (status, created) = h
        .send(
            "POST",
            "/api/v1/apps",
            "/api/v1/apps",
            BOOTSTRAP,
            json!({"id": "factory"}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    h.set_base_domain("Old.Test").await;
    h.create_app("alpha").await;
    h.create_app("beta").await;
    let admin_policy = |app: &str| {
        h.p.db.with(|c| {
            platform_gateway::db::list_variables(c, app)
                .unwrap()
                .into_iter()
                .find(|v| v.name == "PLATFORM_ADMIN_UI")
                .unwrap()
                .value
                .unwrap()
        })
    };
    assert_eq!(admin_policy("factory"), "off");
    assert_eq!(admin_policy("alpha"), "off");
    let (s, b) = h
        .send(
            "PATCH",
            t,
            t,
            BOOTSTRAP,
            json!({"application_defaults": {"egress": true, "lan_egress": false, "admin_ui": true, "mode": "on-demand", "idle_timeout": 300, "exec_timeout": 30, "storage_allowance": "unlimited", "memory_limit": "unlimited"}, "base_domain": "new.test", "max_active_workers": 3}),
        )
        .await;
    assert_eq!(
        (s, b.clone()),
        (
            StatusCode::OK,
            json!({"application_defaults": {"egress": true, "lan_egress": false, "admin_ui": true, "managed_access": true, "mode": "on-demand", "idle_timeout": 300, "exec_timeout": 30, "storage_allowance": "unlimited", "memory_limit": "unlimited"}, "base_domain": "new.test", "app_base": "new.test", "base_domain_supplied": false, "max_active_workers": 3, "storage_floor_bytes": 268435456u64,
                   "request_body_max_bytes": 134217728u64, "log_max_bytes": 20971520u64, "log_max_age_days": 14, "scheduled_jobs_may_sleep": false, "timezone": null,
               "custom_runtimes_available": false, "allow_custom_runtimes": false,
               "management_host": "manage.example.test", "management_host_defaulted": false,
               "unknown_app_redirect_url": null, "unknown_host_redirect_url": null})
        )
    );
    assert_eq!(
        admin_policy("alpha"),
        "off",
        "host default edits do not change existing apps"
    );
    let (status, created) = h
        .send(
            "POST",
            "/api/v1/apps",
            "/api/v1/apps",
            BOOTSTRAP,
            json!({"id": "gamma"}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(
        admin_policy("gamma"),
        "on",
        "configured host default applies to new apps"
    );
    assert_eq!(
        h.p.capacity.max.load(std::sync::atomic::Ordering::SeqCst),
        3
    );
    let (s, _, b) = raw(&h.shared, "GET", "alpha.new.test", "/", None, None).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::SERVICE_UNAVAILABLE, "app_undeployed")
    );
    // The old generated name is kept (retained), not dropped.
    let (s, _, b) = raw(&h.shared, "GET", "alpha.old.test", "/", None, None).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::SERVICE_UNAVAILABLE, "app_undeployed")
    );
    // Collision with the management host: the whole change is refused and reports the offender.
    h.create_app("manage").await;
    let (s, b) = h
        .send(
            "PATCH",
            t,
            t,
            BOOTSTRAP,
            json!({"base_domain": "example.test", "max_active_workers": 9}),
        )
        .await;
    assert_eq!((s, code(&b)), (StatusCode::CONFLICT, "hostname_conflict"));
    assert_eq!(
        b["error"]["details"],
        json!({"conflicts": [{"app": "manage", "hostname": "manage.example.test", "reason": "management_host", "owner": null}]})
    );
    let (_, b) = h.get(t, t, Some(BOOTSTRAP)).await;
    assert_eq!(
        (b["base_domain"].as_str(), b["max_active_workers"].as_i64()),
        (Some("new.test"), Some(3)),
        "nothing changed"
    );
    let (s, _, b) = raw(&h.shared, "GET", "manage.new.test", "/", None, None).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::SERVICE_UNAVAILABLE, "app_undeployed")
    );
    // D54: null unsets an explicit cap; the stored value is gone, not reset.
    let (s, b) = h
        .send(
            "PATCH",
            t,
            t,
            BOOTSTRAP,
            json!({"max_active_workers": null}),
        )
        .await;
    assert_eq!(
        (s, b["max_active_workers"].clone()),
        (StatusCode::OK, Value::Null)
    );
    assert_eq!(
        h.p.capacity.max.load(std::sync::atomic::Ordering::SeqCst),
        0
    );
    let (_, b) = h
        .get(
            "/api/v1/host/status",
            "/api/v1/host/status",
            Some(BOOTSTRAP),
        )
        .await;
    assert!(b["max_active_workers"].is_null(), "{b}");
    let kind = b["limits"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["name"] == "max_active_workers")
        .map(|l| l["kind"].as_str().unwrap().to_string())
        .expect("worker-cap limit entry");
    assert_eq!(kind, "unsupported", "no cap configured: {b}");
    // ... and setting one again applies immediately.
    let (s, b) = h
        .send("PATCH", t, t, BOOTSTRAP, json!({"max_active_workers": 3}))
        .await;
    assert_eq!(
        (s, b["max_active_workers"].as_i64()),
        (StatusCode::OK, Some(3))
    );
    assert_eq!(
        h.p.capacity.max.load(std::sync::atomic::Ordering::SeqCst),
        3
    );
    let (_, b) = h
        .get(
            "/api/v1/host/status",
            "/api/v1/host/status",
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(b["max_active_workers"], json!(3), "{b}");
    let kind = b["limits"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["name"] == "max_active_workers")
        .map(|l| l["kind"].as_str().unwrap().to_string())
        .expect("worker-cap limit entry");
    assert_eq!(kind, "hard", "explicit cap configured: {b}");
    // Unsetting the app base makes the management hostname the base again.
    let (s, _) = h
        .send("PATCH", t, t, BOOTSTRAP, json!({"base_domain": null}))
        .await;
    assert_eq!(s, StatusCode::OK);
    let (s, _, b) = raw(
        &h.shared,
        "GET",
        "alpha.manage.example.test",
        "/",
        None,
        None,
    )
    .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::SERVICE_UNAVAILABLE, "app_undeployed")
    );
    // Validation.
    for (body, status, want) in [
        (json!({}), StatusCode::BAD_REQUEST, "bad_request"),
        (json!({"nope": 1}), StatusCode::BAD_REQUEST, "bad_request"),
        (
            json!({"max_active_workers": 0}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
        ),
        (
            json!({"max_active_workers": 257}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
        ),
        (
            json!({"max_active_workers": "ten"}),
            StatusCode::BAD_REQUEST,
            "bad_request",
        ),
        (
            json!({"base_domain": "bad domain"}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_hostname",
        ),
        (
            json!({"base_domain": 5}),
            StatusCode::BAD_REQUEST,
            "bad_request",
        ),
        (
            json!({"storage_floor_bytes": -1}),
            StatusCode::BAD_REQUEST,
            "bad_request",
        ),
        (
            json!({"log_max_bytes": 1000}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
        ),
        (
            json!({"log_max_age_days": 0}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
        ),
    ] {
        let (s, b) = h.send("PATCH", t, t, BOOTSTRAP, body.clone()).await;
        assert_eq!((s, code(&b)), (status, want), "{body}");
    }
    // Everything survives a restart.
    let dir = h.close();
    let again = start(
        dir.path(),
        &[],
        std::sync::Arc::new(FakeProvisioner::default()),
    )
    .await
    .unwrap();
    let router = Harness::shared_router(&again);
    let (_, _, b) = raw(
        &router,
        "GET",
        MGMT,
        "/api/v1/host/settings",
        Some(BOOTSTRAP),
        None,
    )
    .await;
    assert_eq!(
        (b["base_domain"].as_str(), b["max_active_workers"].as_i64()),
        (None, Some(3)),
        "the app base was unset before the restart"
    );
    let (s, _, b) = raw(&router, "GET", "alpha.new.test", "/", None, None).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::SERVICE_UNAVAILABLE, "app_undeployed")
    );
    let (_, _, b) = raw(&router, "GET", MGMT, "/api/v1/apps", Some(BOOTSTRAP), None).await;
    assert_eq!(b["apps"].as_array().unwrap().len(), 5);
}

#[tokio::test]
async fn request_handling_errors_use_the_error_shape() {
    let h = Harness::new().await;
    let url = "/api/v1/keys";
    let post = |ct: &'static str, body: Vec<u8>| {
        raw(
            &h.shared,
            "POST",
            MGMT,
            url,
            Some(BOOTSTRAP),
            Some((ct, body)),
        )
    };
    let (s, _, b) = post("text/plain", b"{}".to_vec()).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNSUPPORTED_MEDIA_TYPE, "unsupported_media_type")
    );
    let (s, _, b) = post(
        "application/json; charset=utf-8",
        b"{\"name\": \"x\", \"scope\": {\"type\": \"host\"}}".to_vec(),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let secret_ish = br#"{"name": "supersecretvalue", "scope": {"type": "host"} "#.to_vec();
    let (s, _, b) = post("application/json", secret_ish).await;
    assert_eq!((s, code(&b)), (StatusCode::BAD_REQUEST, "bad_request"));
    assert!(
        !b.to_string().contains("supersecretvalue"),
        "parse errors never echo input"
    );
    let (s, _, b) = post("application/json", vec![b' '; 2 * 1024 * 1024]).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large")
    );
    let (s, hd, b) = raw(&h.shared, "PUT", MGMT, url, Some(BOOTSTRAP), None).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::METHOD_NOT_ALLOWED, "method_not_allowed")
    );
    assert!(hd.contains_key("allow"));
    let (s, _, b) = raw(
        &h.shared,
        "GET",
        MGMT,
        "/api/v1/nope",
        Some(BOOTSTRAP),
        None,
    )
    .await;
    assert_eq!((s, code(&b)), (StatusCode::NOT_FOUND, "not_found"));
}

#[tokio::test]
async fn startup_failures_are_clean() {
    use platform_gateway::config::Config;
    let prov = || std::sync::Arc::new(FakeProvisioner::default());
    // Bad config.
    let dir = tempfile::tempdir().unwrap();
    assert!(Config::from_pairs(&env(dir.path(), &[("MANAGEMENT_KEY", "short".into())])).is_err());
    assert!(Config::from_pairs(&env(dir.path(), &[("NOT_A_SETTING", "1".into())])).is_err());
    // A leftover JSON fixture config is refused, not ignored.
    std::fs::write(dir.path().join("gateway.json"), "{}").unwrap();
    let err = start(dir.path(), &[], prov())
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(err.contains("gateway.json"), "{err}");
    std::fs::remove_file(dir.path().join("gateway.json")).unwrap();
    // Second instance on the same data dir.
    let first = start(dir.path(), &[("MANAGEMENT_KEY", BOOTSTRAP.into())], prov())
        .await
        .unwrap();
    let err = start(dir.path(), &[], prov())
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(err.contains("another gateway"), "{err}");
    drop(first);
    // Management hostname collision found in stored data.
    {
        let p = start(dir.path(), &[], prov()).await.unwrap();
        p.db.with(|c| {
            c.execute("INSERT INTO apps(id,hostname,port,lifecycle,created_at) VALUES('clash',?1,20500,'undeployed','t')", [MGMT]).unwrap()
        });
    }
    let err = start(dir.path(), &[], prov())
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(err.contains("management hostname"), "{err}");
}

#[tokio::test]
async fn wrong_or_missing_encryption_key_fails_before_anything_changes() {
    let dir = tempfile::tempdir().unwrap();
    let key_a = base64_key(1);
    let key_b = base64_key(2);
    let prov = || std::sync::Arc::new(FakeProvisioner::default());
    let p = start(
        dir.path(),
        &[
            ("MANAGEMENT_KEY", BOOTSTRAP.into()),
            ("ENCRYPTION_KEY", key_a.clone()),
        ],
        prov(),
    )
    .await
    .unwrap();
    let router = Harness::shared_router(&p);
    let (s, _, _) = raw(
        &router,
        "PATCH",
        MGMT,
        "/api/v1/host/settings",
        Some(BOOTSTRAP),
        Some((
            "application/json",
            br#"{"base_domain":"example.test"}"#.to_vec(),
        )),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let body = json!({"id": "alpha", "superuser": {"email": "a@example.test", "password": "correct-horse-battery"}}).to_string().into_bytes();
    assert_eq!(
        raw(
            &router,
            "POST",
            MGMT,
            "/api/v1/apps",
            Some(BOOTSTRAP),
            Some(("application/json", body))
        )
        .await
        .0,
        StatusCode::CREATED
    );
    let vars = json!({"variables": {"TOKEN": {"value": "tok-123456789", "secret": true}}})
        .to_string()
        .into_bytes();
    assert_eq!(
        raw(
            &router,
            "PATCH",
            MGMT,
            "/api/v1/apps/alpha/variables",
            Some(BOOTSTRAP),
            Some(("application/json", vars))
        )
        .await
        .0,
        StatusCode::OK
    );
    drop((p, router));
    // Simulate the preceding schema. Migration 22 would drop this table.
    let db_path = dir.path().join("platform.db");
    rusqlite::Connection::open(&db_path)
        .unwrap()
        .execute_batch("DROP TABLE storage_samples; DROP TRIGGER assign_app_uuid; DROP TRIGGER immutable_app_uuid; DROP INDEX apps_uuid; ALTER TABLE apps DROP COLUMN app_uuid; ALTER TABLE app_backups DROP COLUMN app_uuid; ALTER TABLE app_backups DROP COLUMN repository; ALTER TABLE apps DROP COLUMN custom_runtime; DROP INDEX keys_secondary; DROP INDEX keys_claim; ALTER TABLE keys DROP COLUMN secondary_hash; ALTER TABLE keys DROP COLUMN claim_hash; ALTER TABLE keys DROP COLUMN claim_expires_at; DROP TABLE app_mail; DROP TABLE host_mail; CREATE TABLE extension_declines(id TEXT); PRAGMA user_version = 21;")
        .unwrap();
    let before = std::fs::read(&db_path).unwrap();
    let err = start(dir.path(), &[("ENCRYPTION_KEY", key_b)], prov())
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(err.contains("does not match"), "{err}");
    assert!(!err.contains(&key_a), "never echoes key material");
    // No key at all (env unset, no key file) while encrypted values exist: refuse and generate nothing.
    let err = start(dir.path(), &[], prov())
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(err.contains("encryption key is missing"), "{err}");
    assert!(
        !dir.path().join(naming::ENCRYPTION_KEY_FILE).exists(),
        "no key generated over existing secrets"
    );
    // Neither failure modified the DB.
    assert!(std::fs::read(&db_path).unwrap() == before);
    {
        let c = rusqlite::Connection::open(&db_path).unwrap();
        assert_eq!(
            c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            21
        );
        assert!(c.table_exists(None, c"extension_declines").unwrap());
    }
    let ok = start(dir.path(), &[("ENCRYPTION_KEY", key_a)], prov())
        .await
        .unwrap();
    let sealed: Vec<u8> = ok.db.with(|c| {
        c.query_row(
            "SELECT sealed FROM app_variables WHERE name='TOKEN'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    });
    assert_eq!(
        ok.crypto
            .open(&sealed, &platform_gateway::crypto::aad("alpha", "TOKEN"))
            .unwrap(),
        b"tok-123456789"
    );
}

#[tokio::test]
async fn configured_management_key_is_applied_on_every_start() {
    const CONFIGURED: &str = "configured-management-key-0123456789-abc";
    const REPLACED: &str = "replacement-management-key-0123456789-ab";
    let dir = tempfile::tempdir().unwrap();
    let prov = || std::sync::Arc::new(FakeProvisioner::default());
    // Cold start: the configured key alone authenticates. No bootstrap seed, no 503.
    let p = start(dir.path(), &[("MANAGEMENT_KEY", CONFIGURED.into())], prov())
        .await
        .unwrap();
    let router = Harness::shared_router(&p);
    let (s, _, b) = raw(&router, "GET", MGMT, "/api/v1/apps", Some(CONFIGURED), None).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, _, b) = raw(&router, "GET", MGMT, "/api/v1/apps", None, None).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNAUTHORIZED, "unauthorized"),
        "a host key exists, so this is not not_bootstrapped: {b}"
    );
    let (s, _, b) = raw(
        &router,
        "PATCH",
        MGMT,
        "/api/v1/host/settings",
        Some(CONFIGURED),
        Some((
            "application/json",
            br#"{"base_domain":"example.test"}"#.to_vec(),
        )),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, _, b) = raw(
        &router,
        "POST",
        MGMT,
        "/api/v1/apps",
        Some(CONFIGURED),
        Some((
            "application/json",
            json!({"id": "alpha", "superuser": {"email": "a@example.test", "password": "correct-horse-battery"}})
                .to_string()
                .into_bytes(),
        )),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let mut tokens = Vec::new();
    for (name, scope) in [
        ("operator", json!({"type": "host"})),
        ("app agent", json!({"type": "app", "app": "alpha"})),
    ] {
        let (s, _, b) = raw(
            &router,
            "POST",
            MGMT,
            "/api/v1/keys",
            Some(CONFIGURED),
            Some((
                "application/json",
                json!({"name": name, "scope": scope})
                    .to_string()
                    .into_bytes(),
            )),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
        tokens.push(b["token"].as_str().unwrap().to_string());
    }
    let (operator, app_key) = (tokens[0].clone(), tokens[1].clone());
    let inventory = |router: &axum::Router, key: &str| {
        let router = router.clone();
        let key = key.to_string();
        async move {
            let (s, _, b) = raw(&router, "GET", MGMT, "/api/v1/keys", Some(&key), None).await;
            assert_eq!(s, StatusCode::OK, "{b}");
            let mut rows: Vec<(String, String)> = b["keys"]
                .as_array()
                .unwrap()
                .iter()
                .map(|k| {
                    (
                        k["id"].as_str().unwrap().to_string(),
                        k["name"].as_str().unwrap().to_string(),
                    )
                })
                .collect();
            rows.sort();
            rows
        }
    };
    let before = inventory(&router, CONFIGURED).await;
    assert_eq!(before.len(), 3, "{before:?}");
    let management = before
        .iter()
        .find(|(_, n)| n == "management")
        .expect("the configured key is a normal host key named management")
        .0
        .clone();
    drop((p, router));
    // Same value on the next start: the same rows, and the row is reused (not re-created).
    let p = start(dir.path(), &[("MANAGEMENT_KEY", CONFIGURED.into())], prov())
        .await
        .unwrap();
    let router = Harness::shared_router(&p);
    assert_eq!(inventory(&router, CONFIGURED).await, before);
    let (s, _, b) = raw(&router, "GET", MGMT, "/api/v1/apps", Some(&operator), None).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    drop((p, router));
    // A new value replaces only the configured key; every other key keeps working.
    let p = start(dir.path(), &[("MANAGEMENT_KEY", REPLACED.into())], prov())
        .await
        .unwrap();
    let router = Harness::shared_router(&p);
    let (s, _, b) = raw(&router, "GET", MGMT, "/api/v1/apps", Some(CONFIGURED), None).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNAUTHORIZED, "invalid_key"),
        "the previous value stops authenticating: {b}"
    );
    for key in [REPLACED, operator.as_str(), app_key.as_str()] {
        let (s, _, b) = raw(&router, "GET", MGMT, "/api/v1/apps", Some(key), None).await;
        assert_eq!(s, StatusCode::OK, "{b}");
    }
    // The app key keeps its scope: no new host privileges.
    let (s, _, b) = raw(
        &router,
        "GET",
        MGMT,
        "/api/v1/apps/alpha",
        Some(&app_key),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, _, b) = raw(&router, "GET", MGMT, "/api/v1/keys", Some(&app_key), None).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::FORBIDDEN, "forbidden_scope"),
        "{b}"
    );
    let after = inventory(&router, REPLACED).await;
    assert_eq!(after, before, "row ids are unchanged");
    assert_eq!(
        after.iter().find(|(_, n)| n == "management").unwrap().0,
        management,
        "the configured key row is reused"
    );
    drop((p, router));
    // Unset: the row is no longer managed, so it keeps working like any host key.
    let p = start(dir.path(), &[], prov()).await.unwrap();
    let router = Harness::shared_router(&p);
    for key in [REPLACED, operator.as_str(), app_key.as_str()] {
        let (s, _, b) = raw(&router, "GET", MGMT, "/api/v1/apps", Some(key), None).await;
        assert_eq!(s, StatusCode::OK, "{b}");
    }
    // Key rows still exist, so an anonymous caller is told unauthorized, not not_bootstrapped.
    let (s, _, b) = raw(&router, "GET", MGMT, "/api/v1/apps", None, None).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNAUTHORIZED, "unauthorized"),
        "{b}"
    );
    drop((p, router));
    // No secret ever lands in the data dir: only hashes are stored.
    for (path, bytes) in walk_bytes(dir.path()) {
        for key in [CONFIGURED, REPLACED, operator.as_str(), app_key.as_str()] {
            assert!(
                !bytes.windows(key.len()).any(|w| w == key.as_bytes()),
                "{}: the key value is stored in clear",
                path.display()
            );
        }
    }
}

#[tokio::test]
async fn the_configured_management_key_is_marked_supplied_and_cannot_be_revoked() {
    const CONFIGURED: &str = "configured-management-key-0123456789-abc";
    let dir = tempfile::tempdir().unwrap();
    let prov = || std::sync::Arc::new(FakeProvisioner::default());
    let p = start(dir.path(), &[("MANAGEMENT_KEY", CONFIGURED.into())], prov())
        .await
        .unwrap();
    let router = Harness::shared_router(&p);
    let (s, _, b) = raw(
        &router,
        "POST",
        MGMT,
        "/api/v1/keys",
        Some(CONFIGURED),
        Some((
            "application/json",
            br#"{"name":"operator","scope":{"type":"host"}}"#.to_vec(),
        )),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let (s, _, b) = raw(&router, "GET", MGMT, "/api/v1/keys", Some(CONFIGURED), None).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let rows = b["keys"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{b}");
    let supplied: Vec<&serde_json::Value> = rows.iter().filter(|k| k["supplied"] == true).collect();
    assert_eq!(
        supplied.len(),
        1,
        "exactly the management row is marked supplied: {b}"
    );
    assert_eq!(supplied[0]["name"], "management");
    for k in rows {
        assert!(
            k["supplied"].is_boolean(),
            "supplied is always present: {k}"
        );
    }
    let management = b["keys"]
        .as_array()
        .unwrap()
        .iter()
        .find(|k| k["supplied"] == true)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    // D45: revoking it is refused; the next start would re-apply the variable anyway.
    let (s, _, b) = raw(
        &router,
        "DELETE",
        MGMT,
        &format!("/api/v1/keys/{management}"),
        Some(CONFIGURED),
        None,
    )
    .await;
    assert_eq!((s, code(&b)), (StatusCode::CONFLICT, "supplied_key"), "{b}");
    // D63: the same holds when the row is dead and the caller asks to delete it; the
    // environment would recreate the row at the next start.
    let (s, _, b) = raw(
        &router,
        "DELETE",
        MGMT,
        &format!("/api/v1/keys/{management}?purge=true"),
        Some(CONFIGURED),
        None,
    )
    .await;
    assert_eq!((s, code(&b)), (StatusCode::CONFLICT, "supplied_key"), "{b}");
    // D77: it cannot be disabled either.
    let (s, _, b) = raw(
        &router,
        "PATCH",
        MGMT,
        &format!("/api/v1/keys/{management}"),
        Some(CONFIGURED),
        Some((
            "application/json",
            json!({"enabled": false}).to_string().into_bytes(),
        )),
    )
    .await;
    assert_eq!((s, code(&b)), (StatusCode::CONFLICT, "supplied_key"), "{b}");
    // Still authenticates after the refused revoke and delete.
    let (s, _, b) = raw(&router, "GET", MGMT, "/api/v1/apps", Some(CONFIGURED), None).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    drop((p, router));
    // Without the variable the row becomes an ordinary host key and can be revoked.
    let p = start(dir.path(), &[], prov()).await.unwrap();
    let router = Harness::shared_router(&p);
    let (s, _, b) = raw(&router, "GET", MGMT, "/api/v1/keys", Some(CONFIGURED), None).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert!(
        b["keys"]
            .as_array()
            .unwrap()
            .iter()
            .all(|k| k["supplied"] == false),
        "nothing is supplied once the variable is unset: {b}"
    );
    let (s, _, b) = raw(
        &router,
        "DELETE",
        MGMT,
        &format!("/api/v1/keys/{management}"),
        Some(CONFIGURED),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert!(b["revoked_at"].is_string(), "{b}");
}

#[tokio::test]
async fn unsafe_or_colliding_management_key_refuses_startup() {
    let dir = tempfile::tempdir().unwrap();
    let prov = || std::sync::Arc::new(FakeProvisioner::default());
    for (value, needle) in [
        (String::new(), "must not be empty"),
        ("short".to_string(), "32-256"),
        (format!("{} {}", "a".repeat(20), "b".repeat(20)), "32-256"),
    ] {
        let echoed = value.clone();
        let err = start(dir.path(), &[("MANAGEMENT_KEY", value)], prov())
            .await
            .err()
            .expect("refuses")
            .to_string();
        assert!(err.contains(needle), "{err}");
        if !echoed.is_empty() {
            assert!(!err.contains(&echoed), "never echoes the value: {err}");
        }
    }
    assert!(
        !dir.path().join(naming::PLATFORM_DB_FILE).exists(),
        "a rejected value never reaches the data dir"
    );
    // A value that already belongs to an API-issued key is refused, and nothing changes.
    let p = start(dir.path(), &[("MANAGEMENT_KEY", BOOTSTRAP.into())], prov())
        .await
        .unwrap();
    let router = Harness::shared_router(&p);
    let (s, _, b) = raw(
        &router,
        "POST",
        MGMT,
        "/api/v1/keys",
        Some(BOOTSTRAP),
        Some((
            "application/json",
            json!({"name": "existing", "scope": {"type": "host"}})
                .to_string()
                .into_bytes(),
        )),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let existing = b["token"].as_str().unwrap().to_string();
    drop((p, router));
    let err = start(dir.path(), &[("MANAGEMENT_KEY", existing.clone())], prov())
        .await
        .err()
        .expect("refuses")
        .to_string();
    assert!(err.contains("already the token of existing key"), "{err}");
    assert!(!err.contains(&existing), "never echoes key material: {err}");
    // The inventory is unchanged and both keys still work.
    let p = start(dir.path(), &[("MANAGEMENT_KEY", BOOTSTRAP.into())], prov())
        .await
        .unwrap();
    let router = Harness::shared_router(&p);
    let (s, _, b) = raw(&router, "GET", MGMT, "/api/v1/keys", Some(&existing), None).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["keys"].as_array().unwrap().len(), 2, "{b}");
    let (s, _, b) = raw(&router, "GET", MGMT, "/api/v1/apps", Some(BOOTSTRAP), None).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    drop((p, router));
}

/// Every regular file under `root`, with its bytes (small temp data dirs only).
fn walk_bytes(root: &std::path::Path) -> Vec<(std::path::PathBuf, Vec<u8>)> {
    walk(root)
        .into_iter()
        .filter_map(|p| std::fs::read(&p).ok().map(|b| (p, b)))
        .collect()
}

fn base64_key(seed: u8) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([seed; 32])
}

// ---------------------------------------------------------------- D64: app-operator keys

async fn issue_apps_key(h: &Harness, scope: Value) -> (StatusCode, Value) {
    h.send(
        "POST",
        "/api/v1/keys",
        "/api/v1/keys",
        BOOTSTRAP,
        json!({"name": "operator", "scope": scope, "expires_at": null}),
    )
    .await
}

async fn issue_ok(h: &Harness, scope: Value) -> (String, Value) {
    let (s, b) = issue_apps_key(h, scope).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    (b["token"].as_str().unwrap().to_string(), b)
}

/// Host-key authorisation, separately from the route matrix: a host credential is accepted only
/// as the exact bearer token (or a session it minted), never from a query string, a
/// look-alike cookie, a near miss of the token, or a request whose first Authorization header is
/// not the key. A revoked or expired key stops at once, and an app key never gains host routes.
#[tokio::test]
async fn host_key_authorisation_accepts_only_the_exact_bearer_token() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    h.create_app("alpha").await;
    let host_route = "/api/v1/keys";
    // The exact token works.
    assert_eq!(
        h.get(host_route, host_route, Some(BOOTSTRAP)).await.0,
        StatusCode::OK
    );
    let attempt = |target: String, headers: Vec<(&'static str, String)>| {
        let router = h.shared.clone();
        async move {
            let mut b = axum::http::Request::builder()
                .uri(target)
                .header("host", MGMT);
            for (k, v) in headers {
                b = b.header(k, v);
            }
            let resp =
                tower::ServiceExt::oneshot(router, b.body(axum::body::Body::empty()).unwrap())
                    .await
                    .unwrap();
            resp.status()
        }
    };
    let bearer = |t: &str| ("authorization", format!("Bearer {t}"));
    let short = &BOOTSTRAP[..BOOTSTRAP.len() - 1];
    type Case = (&'static str, String, Vec<(&'static str, String)>);
    let cases: Vec<Case> = vec![
        ("query key", format!("{host_route}?key={BOOTSTRAP}"), vec![]),
        (
            "query access_token",
            format!("{host_route}?access_token={BOOTSTRAP}"),
            vec![],
        ),
        (
            "cookie not a session",
            host_route.into(),
            vec![("cookie", format!("key={BOOTSTRAP}"))],
        ),
        (
            "x-api-key header",
            host_route.into(),
            vec![("x-api-key", BOOTSTRAP.into())],
        ),
        ("truncated", host_route.into(), vec![bearer(short)]),
        (
            "extended",
            host_route.into(),
            vec![bearer(&format!("{BOOTSTRAP}x"))],
        ),
        ("empty bearer", host_route.into(), vec![bearer("")]),
        (
            "basic scheme",
            host_route.into(),
            vec![("authorization", format!("Basic {BOOTSTRAP}"))],
        ),
        (
            "bad first header",
            host_route.into(),
            vec![bearer("invalid"), bearer(BOOTSTRAP)],
        ),
    ];
    for (what, target, headers) in cases {
        let s = attempt(target, headers).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{what}");
    }
    // An app key never reaches a host route, and a host key's session-less cookie grants nothing.
    let alpha = h.app_key("alpha").await;
    let (s, _, b) = raw(&h.shared, "GET", MGMT, host_route, Some(&alpha), None).await;
    assert_eq!((s, code(&b)), (StatusCode::FORBIDDEN, "forbidden_scope"));
    // A revoked host key stops immediately; an expired one never works. The last-host-key
    // rule keeps the platform from being locked out.
    let (s, b) = h
        .send(
            "POST",
            host_route,
            host_route,
            BOOTSTRAP,
            json!({"name": "short lived", "scope": {"type": "host"}}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let (token, id) = (
        b["token"].as_str().unwrap().to_string(),
        b["id"].as_str().unwrap().to_string(),
    );
    assert_eq!(
        h.get(host_route, host_route, Some(&token)).await.0,
        StatusCode::OK
    );
    let (s, b) = h
        .send(
            "POST",
            host_route,
            host_route,
            BOOTSTRAP,
            json!({"name": "already expired", "scope": {"type": "host"}, "expires_at": "2000-01-01T00:00:00Z"}),
        )
        .await;
    assert!(
        s == StatusCode::UNPROCESSABLE_ENTITY || s == StatusCode::CREATED,
        "{s} {b}"
    );
    if s == StatusCode::CREATED {
        let t = b["token"].as_str().unwrap().to_string();
        assert_eq!(
            h.get(host_route, host_route, Some(&t)).await.0,
            StatusCode::UNAUTHORIZED
        );
    }
    let (s, _, _) = h
        .api(
            "DELETE",
            "/api/v1/keys/{key_id}",
            &format!("/api/v1/keys/{id}"),
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        h.get(host_route, host_route, Some(&token)).await.0,
        StatusCode::UNAUTHORIZED
    );
}

/// Route-by-route authorisation matrix for a multi-app key (D60/D64): for every route in the
/// router table, a duty on one app opens that route on that app only, never on an app that
/// is in the set without the duty, never on an app outside the set (which looks absent),
/// and no other duty, however broad, stands in for it. Host-only routes and the
/// app-management duties stay shut to a key that was not given them.
#[tokio::test]
async fn multi_app_keys_authorise_each_route_per_app_and_per_duty() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    for id in ["alpha", "bravo", "charlie", "delta"] {
        h.create_app(id).await;
    }
    let names = [
        (AppPermission::UploadReleases, "upload_releases"),
        (AppPermission::Deploy, "deploy"),
        (AppPermission::DataAccess, "data_access"),
    ];
    let perms = |keep: &dyn Fn(AppPermission) -> bool| {
        let mut m = serde_json::Map::new();
        for (p, n) in names {
            m.insert(n.to_string(), json!(keep(p)));
        }
        Value::Object(m)
    };
    let (_, table) = api::router(h.p.clone());
    let call = |method: &'static str, path: String, key: String| {
        let router = h.shared.clone();
        async move {
            raw(
                &router,
                method,
                MGMT,
                &path,
                Some(&key),
                Some(("application/json", b"{}".to_vec())),
            )
            .await
        }
    };
    let mut app_routes = 0;
    for (needed, _) in names {
        // Alpha holds only the tested grant. Bravo holds the other two.
        let (token, _) = issue_ok(
            &h,
            json!({"type": "apps", "apps": [
                {"app": "alpha", "permissions": perms(&|p| p == needed)},
                {"app": "bravo", "permissions": perms(&|p| p != needed)},
                {"app": "charlie", "permissions": perms(&|_| false)},
            ]}),
        )
        .await;
        for r in table.iter().filter(|r| r.path.contains("{id}")) {
            let at = |app: &str| {
                r.path
                    .replace("{id}", app)
                    .replace("{key_id}", "k_aaaaaaaaaaaaaaaa")
                    .replace("{collection}", "pbc_123")
                    .replace("{record}", "abcdefghijklmno")
                    .replace("{hostname}", "bravo.external.example.org")
                    .replace("{version}", "1.0.0")
            };
            let route_duty = if r.scopes.contains(&api::Scope::App) && r.capability.is_none() {
                r.app_permission
            } else {
                None
            };
            let denied = (StatusCode::FORBIDDEN, "forbidden_scope");
            // `want_open` per app: alpha holds only `needed`, bravo everything but it, charlie
            // nothing. A route with no per-app duty (host-only, or a management duty this key
            // was not given) is shut to all three.
            // D85: a read route opens for its permission or its `also` permission.
            let duties = |p: AppPermission| [Some(p), r.also_permission];
            let want_open = |app: &str| match (app, route_duty) {
                (_, None) => false,
                ("alpha", Some(p)) => duties(p).contains(&Some(needed)),
                ("bravo", Some(p)) => duties(p).iter().flatten().any(|d| *d != needed),
                _ => false,
            };
            for app in ["alpha", "bravo", "charlie"] {
                let (s, _, b) = call(r.method, at(app), token.clone()).await;
                if want_open(app) {
                    if app == "alpha" {
                        app_routes += 1;
                    }
                    assert!(
                        s != StatusCode::FORBIDDEN
                            && !(s == StatusCode::NOT_FOUND && code(&b) == "app_not_found"),
                        "{} {} on {app}: the duty opens it: {s} {b}",
                        r.method,
                        r.path
                    );
                } else {
                    assert_eq!((s, code(&b)), denied, "{} {} on {app}", r.method, r.path);
                }
            }
            // Outside the set a per-app route looks absent; a host-only one is still refused.
            let (s, _, b) = call(r.method, at("delta"), token.clone()).await;
            if r.scopes.contains(&api::Scope::App) {
                // Including the management-duty route (DELETE /apps/{id}): absence is not leaked.
                assert_eq!(
                    (s, code(&b)),
                    (StatusCode::NOT_FOUND, "app_not_found"),
                    "{} {} delta",
                    r.method,
                    r.path
                );
            } else {
                assert_eq!((s, code(&b)), denied, "{} {} delta", r.method, r.path);
            }
        }
    }
    assert!(
        app_routes >= 15,
        "only {app_routes} (route, duty) pairs exercised"
    );
    // Routes without an app id: nothing host-only opens, and the management duties (create
    // and delete apps) stay shut to a key that was never given them.
    let (token, _) = issue_ok(
        &h,
        json!({"type": "apps", "apps": [{"app": "alpha", "permissions": perms(&|_| true)}]}),
    )
    .await;
    for r in table.iter().filter(|r| !r.path.contains("{id}")) {
        if r.scopes == vec![api::Scope::Anonymous] || r.scopes.contains(&api::Scope::Anonymous) {
            continue;
        }
        let path = r.path.replace("{key_id}", "k_aaaaaaaaaaaaaaaa");
        let (s, _, b) = call(r.method, path, token.clone()).await;
        let reachable =
            r.scopes.contains(&api::Scope::App) && r.capability.is_none() && r.method == "GET";
        if !reachable {
            assert_eq!(
                (s, code(&b)),
                (StatusCode::FORBIDDEN, "forbidden_scope"),
                "{} {}",
                r.method,
                r.path
            );
        }
    }
}

async fn app_ids(h: &Harness, token: &str) -> Vec<String> {
    let (s, b) = h.get("/api/v1/apps", "/api/v1/apps", Some(token)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    b["apps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["id"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn app_operator_keys_validate_their_duties_and_have_no_fixed_ceiling() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    h.create_app("alpha").await;
    h.create_app("bravo").await;
    let invalid = |body: Value| async {
        let (s, b) = issue_apps_key(&h, body).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    };
    // Create needs a positive maximum or an explicit Unlimited, exactly one of them.
    invalid(json!({"type": "apps", "apps": [], "app_management": {"create_apps": true}})).await;
    invalid(
        json!({"type": "apps", "apps": [], "app_management": {"create_apps": true, "max_apps": 0}}),
    )
    .await;
    invalid(json!({"type": "apps", "apps": [], "app_management": {"create_apps": true, "max_apps": 3, "unlimited": true}})).await;
    // The limits mean nothing while Create is off.
    invalid(json!({"type": "apps", "apps": [{"app": "alpha"}], "app_management": {"max_apps": 3}}))
        .await;
    invalid(
        json!({"type": "apps", "apps": [{"app": "alpha"}], "app_management": {"unlimited": true}}),
    )
    .await;
    // The cap counts the initial grants too.
    invalid(json!({"type": "apps", "apps": [{"app": "alpha"}, {"app": "bravo"}], "app_management": {"create_apps": true, "max_apps": 1}})).await;
    // Only an apps key carries duties; an empty set needs the create duty.
    invalid(json!({"type": "host", "app_management": {"delete_apps": true}})).await;
    invalid(json!({"type": "apps", "apps": []})).await;
    invalid(json!({"type": "apps", "apps": [], "app_management": {"delete_apps": true}})).await;

    // A create-enabled key may start with zero apps and reports its duties.
    let (token, created) = issue_ok(
        &h,
        json!({"type": "apps", "apps": [], "app_management": {"create_apps": true, "max_apps": 2}}),
    )
    .await;
    assert_eq!(
        created["scope"],
        json!({"type": "apps", "apps": [], "app_management": {
            "create_apps": true, "max_apps": 2, "unlimited": false, "delete_apps": false}})
    );
    let (_, info) = h.get("/api/v1/info", "/api/v1/info", Some(&token)).await;
    assert_eq!(info["caller"]["scope"], created["scope"]);
    assert!(app_ids(&h, &token).await.is_empty());
    // A pre-D64 apps key states no duties at all.
    let (_, plain) = issue_ok(&h, json!({"type": "apps", "apps": [{"app": "alpha"}]})).await;
    assert!(plain["scope"].get("app_management").is_none(), "{plain}");

    // More than 32 apps in one set, with Unlimited creation, is fine.
    let mut ids = Vec::new();
    for i in 0..33 {
        let id = format!("bulk{i:02}");
        let (s, b) = h
            .send(
                "POST",
                "/api/v1/apps",
                "/api/v1/apps",
                BOOTSTRAP,
                json!({"id": id}),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
        ids.push(json!({"app": id}));
    }
    let (token, created) = issue_ok(
        &h,
        json!({"type": "apps", "apps": ids, "app_management": {"create_apps": true, "unlimited": true}}),
    )
    .await;
    assert_eq!(created["scope"]["apps"].as_array().unwrap().len(), 33);
    assert_eq!(created["scope"]["app_management"]["unlimited"], json!(true));
    assert_eq!(created["scope"]["app_management"]["max_apps"], Value::Null);
    let (s, b) = h
        .send(
            "POST",
            "/api/v1/apps",
            "/api/v1/apps",
            &token,
            json!({"id": "bulk-extra"}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert_eq!(app_ids(&h, &token).await.len(), 34);
    let (_, keys) = h.get("/api/v1/keys", "/api/v1/keys", Some(BOOTSTRAP)).await;
    assert!(keys["keys"].as_array().unwrap().iter().any(|k| {
        k["scope"]["app_management"]["unlimited"] == json!(true)
            && k["scope"]["apps"].as_array().unwrap().len() == 34
    }));
}

#[tokio::test]
async fn app_operator_keys_create_atomically_within_one_cap_and_free_slots_on_delete() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    h.create_app("alpha").await;
    h.create_app("other").await;
    // One initial grant plus one free slot, with both duties.
    let (token, _) = issue_ok(
        &h,
        json!({"type": "apps", "apps": [{"app": "alpha"}],
               "app_management": {"create_apps": true, "max_apps": 2, "delete_apps": true}}),
    )
    .await;
    let create = |id: &'static str, token: String| {
        let h = &h;
        async move {
            h.send(
                "POST",
                "/api/v1/apps",
                "/api/v1/apps",
                &token,
                json!({"id": id}),
            )
            .await
        }
    };
    // Two creates race for the single remaining slot: exactly one wins.
    let (a, b) = tokio::join!(
        create("racer-a", token.clone()),
        create("racer-b", token.clone())
    );
    let mut statuses = [a.0, b.0];
    statuses.sort();
    assert_eq!(
        statuses,
        [StatusCode::CREATED, StatusCode::CONFLICT],
        "{a:?} {b:?}"
    );
    let loser = if a.0 == StatusCode::CONFLICT {
        &a.1
    } else {
        &b.1
    };
    assert_eq!(code(loser), "app_limit_reached");
    let winner = if a.0 == StatusCode::CREATED {
        "racer-a"
    } else {
        "racer-b"
    };
    let lost = if winner == "racer-a" {
        "racer-b"
    } else {
        "racer-a"
    };
    // The loser left no app behind, and the winner's grant is Deploy only.
    let (s, _) = h
        .get(
            "/api/v1/apps/{id}",
            &format!("/api/v1/apps/{lost}"),
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (_, info) = h.get("/api/v1/info", "/api/v1/info", Some(&token)).await;
    let entry = info["caller"]["scope"]["apps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["app"] == winner)
        .cloned()
        .expect("the created app is in the key's set");
    assert_eq!(
        entry["permissions"],
        json!({"upload_releases": true, "deploy": true, "data_access": false})
    );
    // No PocketBase delegation came with it.
    let (s, _, b) = h
        .api(
            "GET",
            "/api/v1/apps/{id}/pocketbase/records/{collection}",
            &format!("/api/v1/apps/{winner}/pocketbase/records/posts"),
            Some(&token),
            None,
        )
        .await;
    assert_eq!((s, code(&b)), (StatusCode::FORBIDDEN, "forbidden_scope"));
    // Hostnames and superusers are host-only even for a creating key; ID and mode only.
    for body in [
        json!({"id": "nope1", "hostnames": ["x.example.org"]}),
        json!({"id": "nope2", "superuser": {"email": "a@example.test", "password": "correct-horse-battery"}}),
    ] {
        let (s, b) = h
            .send("POST", "/api/v1/apps", "/api/v1/apps", &token, body)
            .await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::FORBIDDEN, "forbidden_scope"),
            "{b}"
        );
    }

    // Delete: the key's own apps only, with the existing confirmation.
    let (s, _, _) = h
        .api(
            "DELETE",
            "/api/v1/apps/{id}",
            &format!("/api/v1/apps/{winner}"),
            Some(&token),
            None,
        )
        .await;
    assert_eq!(
        s,
        StatusCode::UNPROCESSABLE_ENTITY,
        "no confirmation, nothing deleted"
    );
    let (s, _, b) = h
        .api(
            "DELETE",
            "/api/v1/apps/{id}",
            "/api/v1/apps/other?confirm=other",
            Some(&token),
            None,
        )
        .await;
    assert_eq!((s, code(&b)), (StatusCode::NOT_FOUND, "app_not_found"));
    let (s, _) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/other", Some(BOOTSTRAP))
        .await;
    assert_eq!(s, StatusCode::OK, "an app outside the scope survives");
    // The slot is full until a deletion frees it.
    let (s, b) = create("again", token.clone()).await;
    assert_eq!((s, code(&b)), (StatusCode::CONFLICT, "app_limit_reached"));
    let (s, _, b) = h
        .api(
            "DELETE",
            "/api/v1/apps/{id}",
            &format!("/api/v1/apps/{winner}?confirm={winner}"),
            Some(&token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = create("again", token.clone()).await;
    assert_eq!(s, StatusCode::CREATED, "deleting frees the slot: {b}");
    assert_eq!(app_ids(&h, &token).await, vec!["again", "alpha"]);

    // A revoked key creates nothing.
    let (_, keys) = h.get("/api/v1/keys", "/api/v1/keys", Some(BOOTSTRAP)).await;
    let id = keys["keys"]
        .as_array()
        .unwrap()
        .iter()
        .find(|k| k["scope"]["app_management"]["create_apps"] == json!(true))
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (s, _, _) = h
        .api(
            "DELETE",
            "/api/v1/keys/{key_id}",
            &format!("/api/v1/keys/{id}"),
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let (s, b) = create("late", token).await;
    assert_eq!((s, code(&b)), (StatusCode::UNAUTHORIZED, "key_revoked"));
}

#[tokio::test]
async fn delete_needs_the_duty_and_lifecycle_follows_the_addressed_apps_deploy_grant() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    for id in ["alpha", "bravo", "charlie"] {
        h.create_app(id).await;
    }
    // No delete duty: in-scope deletion is refused, outside scope is a plain 404.
    let (token, _) = issue_ok(
        &h,
        json!({"type": "apps", "apps": [
            {"app": "alpha", "permissions": {"deploy": true}},
            {"app": "charlie", "permissions": {"data_access": true}}]}),
    )
    .await;
    let call = |method: &'static str, path: String| {
        let router = h.shared.clone();
        let token = token.clone();
        async move {
            let (s, _, b) = raw(&router, method, MGMT, &path, Some(&token), None).await;
            (s, b)
        }
    };
    let (s, b) = call("DELETE", "/api/v1/apps/alpha?confirm=alpha".into()).await;
    assert_eq!((s, code(&b)), (StatusCode::FORBIDDEN, "forbidden_scope"));
    let (s, b) = call("POST", "/api/v1/apps".into()).await;
    assert_eq!((s, code(&b)), (StatusCode::FORBIDDEN, "forbidden_scope"));
    // start/stop/restart: Deploy on the addressed app only.
    for action in ["start", "stop", "restart"] {
        let (s, b) = call("POST", format!("/api/v1/apps/alpha/{action}")).await;
        assert_ne!(s, StatusCode::FORBIDDEN, "alpha {action}: {b}");
        assert_ne!(s, StatusCode::NOT_FOUND, "alpha {action}: {b}");
        let (s, b) = call("POST", format!("/api/v1/apps/charlie/{action}")).await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::FORBIDDEN, "forbidden_scope"),
            "charlie {action}"
        );
        let (s, b) = call("POST", format!("/api/v1/apps/bravo/{action}")).await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::NOT_FOUND, "app_not_found"),
            "bravo {action}"
        );
    }
    // Delete-only key: any app already in scope, never one outside it, never creation.
    let (del, _) = issue_ok(
        &h,
        json!({"type": "apps", "apps": [{"app": "charlie", "permissions": {}}],
               "app_management": {"delete_apps": true}}),
    )
    .await;
    let router = h.shared.clone();
    let (s, _, b) = raw(
        &router,
        "DELETE",
        MGMT,
        "/api/v1/apps/bravo?confirm=bravo",
        Some(&del),
        None,
    )
    .await;
    assert_eq!((s, code(&b)), (StatusCode::NOT_FOUND, "app_not_found"));
    let (s, _, b) = raw(
        &router,
        "POST",
        MGMT,
        "/api/v1/apps",
        Some(&del),
        Some(("application/json", br#"{"id":"zulu"}"#.to_vec())),
    )
    .await;
    assert_eq!((s, code(&b)), (StatusCode::FORBIDDEN, "forbidden_scope"));
    let (s, _, b) = raw(
        &router,
        "DELETE",
        MGMT,
        "/api/v1/apps/charlie?confirm=charlie",
        Some(&del),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b:?}");
    // D149: with its only app gone the key is deleted too.
    let (s, _, b) = raw(&router, "GET", MGMT, "/api/v1/apps", Some(&del), None).await;
    assert_eq!((s, code(&b)), (StatusCode::UNAUTHORIZED, "invalid_key"));
}

/// D67: a live key's settings change in place, the token never does, and the shapes the
/// dashboard can produce stay within what creation would allow.
#[tokio::test]
async fn key_settings_edit_in_place_without_changing_the_token() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    h.create_app("alpha").await;
    h.create_app("bravo").await;
    h.create_app("other").await;
    let (token, created) = issue_ok(&h, json!({"type": "apps", "apps": [{"app": "alpha"}]})).await;
    let id = created["id"].as_str().unwrap().to_string();
    async fn patch(h: &Harness, id: &str, body: Value) -> (StatusCode, Value) {
        h.send(
            "PATCH",
            "/api/v1/keys/{key_id}",
            &format!("/api/v1/keys/{id}"),
            BOOTSTRAP,
            body,
        )
        .await
    }

    // An empty body changes nothing, so it is a mistake, not a no-op.
    let (s, b) = patch(&h, &id, json!({})).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    // A bad name is the create rule, not a relaxed one.
    let (s, b) = patch(&h, &id, json!({"name": ""})).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");

    // The dashboard's edit: more apps, per-app grants and both duties, all at once.
    let (s, b) = patch(
        &h,
        &id,
        json!({
            "name": "renamed operator",
            "expires_at": null,
            "scope": {"type": "apps",
                "apps": [{"app": "alpha", "permissions": {"deploy": true, "data_access": true}},
                         {"app": "bravo", "permissions": {"deploy": true}}],
                "app_management": {"create_apps": true, "max_apps": 5, "delete_apps": true}},
        }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["name"], "renamed operator");
    assert_eq!(b["scope"]["apps"].as_array().unwrap().len(), 2);
    assert_eq!(
        b["scope"]["apps"][0]["permissions"]["data_access"],
        json!(true)
    );
    assert_eq!(b["scope"]["app_management"]["create_apps"], json!(true));
    assert_eq!(b["scope"]["app_management"]["delete_apps"], json!(true));
    assert!(
        b.get("token").is_none(),
        "an edit never returns a token: {b}"
    );

    // The caller's existing token still works and sees exactly the new reach.
    assert_eq!(app_ids(&h, &token).await, vec!["alpha", "bravo"]);
    let (s, _) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/other", Some(&token))
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (_, info) = h.get("/api/v1/info", "/api/v1/info", Some(&token)).await;
    assert_eq!(info["caller"]["scope"], b["scope"]);

    // Removing an app takes its reach away, and the removed duty really is gone: the old
    // cap no longer applies but a create now needs the duty it was just stripped of.
    let (s, b) = patch(
        &h,
        &id,
        json!({"scope": {"type": "apps", "apps": [{"app": "bravo"}]}}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(app_ids(&h, &token).await, vec!["bravo"]);
    assert!(b["scope"].get("app_management").is_none(), "{b}");
    let (s, _) = h
        .send(
            "POST",
            "/api/v1/apps",
            "/api/v1/apps",
            &token,
            json!({"id": "made-by-key"}),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "the create duty was removed");

    // The cap still counts what the key reaches: more apps than max_apps is refused.
    let (s, b) = patch(
        &h,
        &id,
        json!({"scope": {"type": "apps",
        "apps": [{"app": "alpha"}, {"app": "bravo"}, {"app": "other"}],
        "app_management": {"create_apps": true, "max_apps": 2}}}),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    // And an empty set still needs the create duty.
    let (s, b) = patch(&h, &id, json!({"scope": {"type": "apps", "apps": []}})).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");

    // A missing app is a 404, exactly as on create.
    let (s, _) = patch(
        &h,
        &id,
        json!({"scope": {"type": "apps", "apps": [{"app": "nope"}]}}),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // The dashboard's inline creation makes the app first, then adds it in the edit; the
    // key then holds exactly the grants the operator ticked, nothing implied.
    let (s, b) = h
        .send(
            "POST",
            "/api/v1/apps",
            "/api/v1/apps",
            BOOTSTRAP,
            json!({"id": "fresh", "mode": "on-demand"}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let (s, b) = patch(
        &h,
        &id,
        json!({"scope": {"type": "apps",
        "apps": [{"app": "bravo"}, {"app": "fresh", "permissions": {"deploy": true}}]}}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(app_ids(&h, &token).await, vec!["bravo", "fresh"]);
    // `create_app` is not part of an edit: an unknown field is refused, not ignored.
    let (s, b) = patch(&h, &id, json!({"create_app": "sneaky"})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");

    // A key can become a host key and back again; the expiry can be set and cleared.
    // A far-future expiry is refused by the same rule as on create (≤ 10 years).
    let (s, b) = patch(
        &h,
        &id,
        json!({"scope": {"type": "host"}, "expires_at": "2999-01-01T00:00:00Z"}),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    let soon = "2030-01-01T00:00:00Z";
    let (s, b) = patch(
        &h,
        &id,
        json!({"scope": {"type": "host"}, "expires_at": soon}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["scope"], json!({"type": "host"}));
    assert!(b["expires_at"].is_string(), "{b}");
    let (s, b) = patch(&h, &id, json!({"expires_at": null})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["expires_at"], Value::Null);
    // The token still authenticates after each change.
    let (_, apps) = h.get("/api/v1/apps", "/api/v1/apps", Some(&token)).await;
    assert_eq!(apps["apps"].as_array().unwrap().len(), 4);

    // A revoked key cannot be edited into reach: it is dead, and 409 says so.
    let (s, _) = h
        .send(
            "DELETE",
            "/api/v1/keys/{key_id}",
            &format!("/api/v1/keys/{id}"),
            BOOTSTRAP,
            json!({}),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let (s, b) = patch(&h, &id, json!({"scope": {"type": "host"}})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["error"]["code"], "key_not_revoked");
    // An unknown key is a 404, not a create.
    let (s, _) = h
        .send(
            "PATCH",
            "/api/v1/keys/{key_id}",
            "/api/v1/keys/k_aaaaaaaaaaaaaaaa",
            BOOTSTRAP,
            json!({"name": "x"}),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // An app key cannot edit anything: this is host authority.
    let (app_token, _) = issue_ok(&h, json!({"type": "app", "app": "alpha"})).await;
    let (s, b) = h
        .send(
            "PATCH",
            "/api/v1/keys/{key_id}",
            &format!("/api/v1/keys/{id}"),
            &app_token,
            json!({"name": "mine now"}),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
}

/// D3/D67: an edit is refused when it would do what revocation refuses — leave no live
/// non-expiring host key — with the same code, while a permitted edit of that key still
/// works and a refusal changes nothing.
#[tokio::test]
async fn editing_the_last_non_expiring_host_key_is_refused() {
    let h = Harness::new().await;
    h.create_app("alpha").await;
    let boot_id = h.ordinary_first_key();
    async fn patch(h: &Harness, key: &str, id: &str, body: Value) -> (StatusCode, Value) {
        h.send(
            "PATCH",
            "/api/v1/keys/{key_id}",
            &format!("/api/v1/keys/{id}"),
            key,
            body,
        )
        .await
    }

    // A permitted edit: rename, and re-assert host scope with no expiry.
    let (s, b) = patch(
        &h,
        BOOTSTRAP,
        &boot_id,
        json!({"name": "primary", "scope": {"type": "host"}}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["expires_at"], Value::Null);

    // Demoting it to an app key would be the lockout revocation refuses.
    let (s, b) = patch(
        &h,
        BOOTSTRAP,
        &boot_id,
        json!({"scope": {"type": "apps", "apps": [{"app": "alpha"}]}}),
    )
    .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::CONFLICT, "last_host_key"),
        "{b}"
    );
    // So would giving it an expiry.
    let (s, b) = patch(&h, BOOTSTRAP, &boot_id, json!({"expires_at": in_days(30)})).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::CONFLICT, "last_host_key"),
        "{b}"
    );

    // Both refusals changed nothing, and the token still holds host authority.
    let (_, listed) = h.get("/api/v1/keys", "/api/v1/keys", Some(BOOTSTRAP)).await;
    let row = listed["keys"]
        .as_array()
        .unwrap()
        .iter()
        .find(|k| k["id"] == json!(boot_id))
        .expect("the row is still listed");
    assert_eq!(
        (row["name"].as_str(), row["expires_at"].clone()),
        (Some("primary"), Value::Null)
    );
    assert_eq!(row["scope"]["type"], json!("host"));
    let (s, _) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/alpha", Some(BOOTSTRAP))
        .await;
    assert_eq!(s, StatusCode::OK);

    // A second non-expiring host key lifts the block in both directions.
    let (_, perm) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": "perm", "scope": {"type": "host"}}),
        )
        .await;
    let (s, b) = patch(
        &h,
        BOOTSTRAP,
        &boot_id,
        json!({"scope": {"type": "apps", "apps": [{"app": "alpha"}]}}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["scope"]["type"], json!("apps"));
    // The survivor is now the last one, so its demotion is refused.
    let perm_id = perm["id"].as_str().unwrap().to_string();
    let perm_token = perm["token"].as_str().unwrap().to_string();
    let (s, b) = patch(
        &h,
        &perm_token,
        &perm_id,
        json!({"scope": {"type": "apps", "apps": [{"app": "alpha"}]}}),
    )
    .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::CONFLICT, "last_host_key"),
        "{b}"
    );
}

/// D70: a lazy identity whose sealed row was stored and whose native step then failed is
/// repaired by a retry with the same credentials, and a pending rotation is left to the
/// rotation that owns it.
#[tokio::test]
async fn lazy_identity_retry_reuses_the_stored_credentials() {
    let h = Harness::new().await;
    h.create_app("alpha").await;
    let template = "/api/v1/apps/{id}/superusers";
    let route = "/api/v1/apps/alpha/superusers";
    let superuser = json!({"email": "recover@example.test", "password": "correct-horse-battery"});
    // The sealed identity as stored, decrypted the way the platform stores it.
    fn identity(h: &Harness) -> (Value, Vec<u8>) {
        let sealed = h.p.db.with(|c| {
            c.query_row(
                "SELECT identity FROM delegated_admin WHERE app_id = 'alpha'",
                [],
                |r| r.get::<_, Vec<u8>>(0),
            )
            .unwrap()
        });
        let plain =
            h.p.crypto
                .open(
                    &sealed,
                    &platform_gateway::crypto::aad("alpha", "delegated.identity"),
                )
                .unwrap();
        (serde_json::from_slice(&plain).unwrap(), sealed)
    }
    fn managed(h: &Harness) -> Vec<(String, String, String, String)> {
        h.prov.managed.lock().unwrap().clone()
    }

    // An app from before D70: no identity row at all.
    h.p.db
        .with(|c| c.execute("DELETE FROM delegated_admin WHERE app_id = 'alpha'", []))
        .unwrap();
    let before = managed(&h).len();
    // First attempt: the sealed row is written, then the native step fails.
    h.prov.fail_managed.store(1, Ordering::SeqCst);
    let (s, b) = h
        .send("POST", template, route, BOOTSTRAP, superuser.clone())
        .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::CONFLICT, "managed_identity_conflict"),
        "{b}"
    );
    let (stored, sealed) = identity(&h);
    assert_eq!(managed(&h).len(), before + 1);

    // The retry re-runs the idempotent native `ensure` with the stored credential. The
    // harness has no PocketBase launcher, so the human superuser step after it is the one
    // that fails (500): the identity itself is no longer the failure (that was the 409).
    let (s, b) = h
        .send("POST", template, route, BOOTSTRAP, superuser.clone())
        .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::INTERNAL_SERVER_ERROR, "provisioning_failed"),
        "{b}"
    );
    let calls = managed(&h);
    assert_eq!(calls.len(), before + 2, "{calls:?}");
    assert_eq!(calls[before].1, "ensure", "{calls:?}");
    assert_eq!(
        calls[before],
        calls[before + 1],
        "the same identity is retried: {calls:?}"
    );
    // ...and never rewrites the row, so the credential that works is the stored one.
    let (again, sealed_again) = identity(&h);
    assert_eq!(again, stored);
    assert_eq!(sealed_again, sealed);

    // A rotation interrupted after its candidate was stored leaves `next` pending. The lazy
    // ensure must not advance it: swapping the native password belongs to the rotation.
    let mut pending = again;
    pending["next"] = json!("candidate-password-for-retry");
    let sealed_pending = h.p.crypto.seal(
        &serde_json::to_vec(&pending).unwrap(),
        &platform_gateway::crypto::aad("alpha", "delegated.identity"),
    );
    h.p.db
        .with(|c| {
            c.execute(
                "UPDATE delegated_admin SET identity = ?1 WHERE app_id = 'alpha'",
                [&sealed_pending],
            )
        })
        .unwrap();
    let attempted = managed(&h).len();
    let (s, b) = h.send("POST", template, route, BOOTSTRAP, superuser).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::INTERNAL_SERVER_ERROR, "provisioning_failed"),
        "{b}"
    );
    assert_eq!(
        managed(&h).len(),
        attempted,
        "a pending rotation is not advanced by a lazy ensure"
    );
    assert_eq!(identity(&h).1, sealed_pending);
    assert!(identity(&h).0["next"].is_string());
}

// ---------------------------------------------------------------- D71: host human-account creation

/// D71: host human-account creation is authorized on its own. Verified drift of the app's
/// managed identity is reported for repair and does not block it: the stored identity is
/// left byte-identical (never reset or replaced), the human step still runs, and an
/// unrelated managed failure is still an error.
#[tokio::test]
async fn human_superuser_creation_survives_managed_identity_drift() {
    let h = Harness::new().await;
    h.create_app("alpha").await;
    let template = "/api/v1/apps/{id}/superusers";
    let route = "/api/v1/apps/alpha/superusers";
    let human = json!({"email": "human@example.test", "password": "correct-horse-battery"});
    let sealed = || {
        h.p.db.with(|c| {
            c.query_row(
                "SELECT identity FROM delegated_admin WHERE app_id = 'alpha'",
                [],
                |r| r.get::<_, Vec<u8>>(0),
            )
            .unwrap()
        })
    };
    let before = sealed();

    // Verified drift: the native managed record no longer matches the stored credential.
    // The drift is stepped over and the human step is attempted (the harness has no launcher, so
    // that step is the one that fails — 500, not the 409 the drift used to produce).
    h.prov.drift_managed.store(1, Ordering::SeqCst);
    let (s, b) = h.send("POST", template, route, BOOTSTRAP, human).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::INTERNAL_SERVER_ERROR, "provisioning_failed"),
        "drift must not fail authorization: {b}"
    );
    // The drift was actually met, and it was stepped over rather than repaired.
    assert_eq!(h.prov.drift_managed.load(Ordering::SeqCst), 0);
    assert_eq!(sealed(), before, "the managed identity must not change");

    // Any other managed failure still stops the operation, exactly as before.
    h.prov.fail_managed.store(1, Ordering::SeqCst);
    let (s, b) = h
        .send(
            "POST",
            template,
            route,
            BOOTSTRAP,
            json!({"email": "other@example.test", "password": "correct-horse-battery"}),
        )
        .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::CONFLICT, "managed_identity_conflict"),
        "{b}"
    );
    assert_eq!(sealed(), before);

    // Drift never becomes an account reset: a duplicate email is still refused, not overwritten.
    h.prov.drift_managed.store(1, Ordering::SeqCst);
    let (s, _) = h
        .send(
            "POST",
            template,
            route,
            BOOTSTRAP,
            json!({"email": "human@example.test", "password": "correct-horse-battery"}),
        )
        .await;
    assert_ne!(
        s,
        StatusCode::CREATED,
        "an existing account is never silently reset"
    );
    assert_eq!(sealed(), before);
}

// ---------------------------------------------------------------- D127: host operations

const SUPERUSERS_ROUTE: &str = "/api/v1/apps/{id}/pocketbase/superusers";
const SUPERUSER_ROUTE: &str = "/api/v1/apps/{id}/pocketbase/superusers/{record}";

#[tokio::test]
async fn all_app_permissions_still_exclude_host_operations() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    for id in ["alpha", "bravo"] {
        h.create_app(id).await;
    }
    for retired in [
        "administer_app",
        "manage_users",
        "read_records",
        "edit_records",
    ] {
        let (s, b) = h.send("POST","/api/v1/keys","/api/v1/keys",BOOTSTRAP,
          json!({"name":"retired","scope":{"type":"app","app":"alpha","permissions":{(retired):true}}})).await;
        assert!(s.is_client_error() && b.get("token").is_none(), "{b}");
    }
    let all = |on: bool| json!({"upload_releases":on,"deploy":on,"data_access":on});
    let (full, created) = issue_ok(
        &h,
        json!({"type": "apps", "apps": [
            {"app": "alpha", "permissions": all(true)},
            {"app": "bravo", "permissions": all(true)},
        ]}),
    )
    .await;
    let (_, info) = h.get("/api/v1/info", "/api/v1/info", Some(&full)).await;
    assert_eq!(info["caller"]["effective_apps"], created["scope"]["apps"]);
    let (s, b) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/alpha", Some(&full))
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let denied = (StatusCode::FORBIDDEN, "forbidden_scope");
    for (method, template, path) in [
        (
            "GET",
            SUPERUSERS_ROUTE,
            "/api/v1/apps/{app}/pocketbase/superusers",
        ),
        (
            "POST",
            SUPERUSERS_ROUTE,
            "/api/v1/apps/{app}/pocketbase/superusers",
        ),
        (
            "GET",
            SUPERUSER_ROUTE,
            "/api/v1/apps/{app}/pocketbase/superusers/abcdefghijklmno",
        ),
        (
            "PATCH",
            SUPERUSER_ROUTE,
            "/api/v1/apps/{app}/pocketbase/superusers/abcdefghijklmno",
        ),
        (
            "DELETE",
            SUPERUSER_ROUTE,
            "/api/v1/apps/{app}/pocketbase/superusers/abcdefghijklmno",
        ),
    ] {
        let at = |app: &str| path.replace("{app}", app);
        let (s, _, b) = h
            .api(method, template, &at("alpha"), Some(&full), Some(json!({})))
            .await;
        assert_eq!((s, code(&b)), denied);
        let (s, _, b) = h
            .api(method, template, &at("bravo"), Some(&full), Some(json!({})))
            .await;
        assert_eq!((s, code(&b)), denied, "{method} {path} bravo");
    }
    // A single-app key: even all three grants exclude administration.
    let key_for = |permissions: Value| {
        let h = &h;
        async move {
            let (s, b) = h
                .send(
                    "POST",
                    "/api/v1/keys",
                    "/api/v1/keys",
                    BOOTSTRAP,
                    json!({"name": "single", "scope": {"type": "app", "app": "alpha", "permissions": permissions}}),
                )
                .await;
            assert_eq!(s, StatusCode::CREATED, "{b}");
            (
                b["token"].as_str().unwrap().to_string(),
                b["id"].as_str().unwrap().to_string(),
            )
        }
    };
    let (ordinary, _) = key_for(all(true)).await;
    let (_, info) = h.get("/api/v1/info", "/api/v1/info", Some(&ordinary)).await;
    assert_eq!(info["caller"]["effective_permissions"], all(true));
    for template in [
        SUPERUSERS_ROUTE,
        "/api/v1/apps/{id}/pocketbase/settings",
        "/api/v1/apps/{id}/pocketbase/accounts/{collection}",
    ] {
        let path = template
            .replace("{id}", "alpha")
            .replace("{collection}", "pbc_123");
        let (s, b) = h.get(template, &path, Some(&ordinary)).await;
        assert_eq!((s, code(&b)), denied, "{template}");
    }
    // Revocation and expiry end the grant at once.
    let (revoked, id) = key_for(all(true)).await;
    let (s, _, b) = h
        .api(
            "DELETE",
            "/api/v1/keys/{key_id}",
            &format!("/api/v1/keys/{id}"),
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, _) = h
        .get(
            SUPERUSERS_ROUTE,
            "/api/v1/apps/alpha/pocketbase/superusers",
            Some(&revoked),
        )
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, b) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": "stale", "scope": {"type": "app", "app": "alpha", "permissions": all(true)},
                   "expires_at": "2000-01-01T00:00:00Z"}),
        )
        .await;
    let expired = b["token"].as_str().map(str::to_owned);
    if s == StatusCode::CREATED {
        let (s, b) = h
            .get(
                SUPERUSERS_ROUTE,
                "/api/v1/apps/alpha/pocketbase/superusers",
                expired.as_deref(),
            )
            .await;
        assert_eq!((s, code(&b)), (StatusCode::UNAUTHORIZED, "key_expired"));
    }
}

/// D74: PocketBase's own log is host-only, read-only, and readable without a worker.
#[tokio::test]
async fn pocketbase_logs_are_host_only_read_only_and_worker_independent() {
    let h = Harness::new().await;
    h.create_app("notes").await;
    let path = "/api/v1/apps/notes/pocketbase-logs";
    let template = "/api/v1/apps/{id}/pocketbase-logs";

    // In-process API tests never run a worker (no supervisor capabilities), so the app has no
    // isolation identity: the read is refused rather than run as the gateway (D74).
    let (s, b) = h.get(template, path, Some(BOOTSTRAP)).await;
    if s == StatusCode::SERVICE_UNAVAILABLE {
        assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{b}");
        assert_eq!(code(&b), "app_unavailable");
        // Everything else the endpoint refuses is decided before any read: scope and parsing.
        let key = h.app_key("notes").await;
        let (s, b) = h.get(template, path, Some(&key)).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
        assert_eq!(code(&b), "forbidden_scope");
        let (s, b) = h
            .get(
                template,
                &format!("{path}?cursor=nonsense"),
                Some(BOOTSTRAP),
            )
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
        let (s, b) = h
            .get(template, &format!("{path}?level=loud"), Some(BOOTSTRAP))
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
        return;
    }

    // With an identity, the same requests read PocketBase's own table through the app.
    // An app that never started has no auxiliary.db: an empty page, not an error.
    let (s, b) = h.get(template, path, Some(BOOTSTRAP)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["entries"], json!([]));
    assert_eq!(b["next_cursor"], Value::Null);

    // PocketBase's own table, written exactly as PocketBase creates it.
    let pb_data = h.p.app_dir("notes").join("pb_data");
    std::fs::create_dir_all(&pb_data).unwrap();
    let c = rusqlite::Connection::open(pb_data.join("auxiliary.db")).unwrap();
    c.execute_batch(
        "CREATE TABLE `_logs` (
            `id` TEXT PRIMARY KEY DEFAULT ('r'||lower(hex(randomblob(7)))) NOT NULL,
            `level` INTEGER DEFAULT 0 NOT NULL,
            `message` TEXT DEFAULT '' NOT NULL,
            `data` JSON DEFAULT '{}' NOT NULL,
            `created` TEXT DEFAULT (strftime('%Y-%m-%d %H:%M:%fZ')) NOT NULL);",
    )
    .unwrap();
    c.execute(
        "INSERT INTO _logs (id,level,message,data,created) VALUES (?1,?2,?3,?4,?5)",
        rusqlite::params![
            "r0001",
            0,
            "GET /api/health",
            r#"{"type":"request","method":"GET","url":"/api/health","status":200}"#,
            "2026-12-13 19:00:01.000Z",
        ],
    )
    .unwrap();
    drop(c);

    let (s, b) = h.get(template, path, Some(BOOTSTRAP)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let entry = &b["entries"][0];
    assert_eq!(entry["message"], "GET /api/health");
    assert_eq!(entry["level"], "info", "PocketBase's 0 is info");
    assert_eq!(entry["data"]["url"], "/api/health");
    assert!(
        entry["time"]
            .as_str()
            .unwrap()
            .starts_with("2026-12-13T19:00:01")
    );
    // The response is a hint of PocketBase's own retention, never a platform setting.
    assert!(b["retention"].get("oldest").is_some(), "{b}");

    // Host-only: an app key of this very app is refused, as is an app-set key.
    let key = h.app_key("notes").await;
    let (s, b) = h.get(template, path, Some(&key)).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(code(&b), "forbidden_scope");

    // Filtering and paging work, and a bad cursor is a 400 rather than a filter.
    let (s, _) = h
        .get(template, &format!("{path}?level=error"), Some(BOOTSTRAP))
        .await;
    assert_eq!(s, StatusCode::OK);
    let (s, b) = h
        .get(
            template,
            &format!("{path}?cursor=nonsense"),
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    let (s, b) = h
        .get(template, &format!("{path}?level=loud"), Some(BOOTSTRAP))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");

    // Clearing the platform log never touches PocketBase's table.
    let (s, _, _) = h
        .api(
            "DELETE",
            "/api/v1/apps/{id}/logs",
            "/api/v1/apps/notes/logs",
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, b) = h.get(template, path, Some(BOOTSTRAP)).await;
    assert_eq!(
        b["entries"].as_array().unwrap().len(),
        1,
        "PocketBase's log survives a platform clear"
    );
}
