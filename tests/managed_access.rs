//! Managed PocketBase access per app (D110): the host default and its snapshot, creation with
//! and without the managed account, explicit create/remove, API enforcement while off, and
//! what removal leaves alone. In-process against a real `Platform` with the fake provisioner;
//! the real-PocketBase run is the container e2e suite.

mod common;

use axum::http::StatusCode;
use common::*;
use serde_json::{Value, json};

fn code_of(v: &Value) -> &str {
    v["error"]["code"].as_str().unwrap_or("<no error>")
}

async fn create(h: &Harness, body: Value) -> (StatusCode, Value) {
    h.send("POST", "/api/v1/apps", "/api/v1/apps", BOOTSTRAP, body)
        .await
}

async fn set_default(h: &Harness, on: bool) {
    let (s, b) = h
        .send(
            "PATCH",
            "/api/v1/host/settings",
            "/api/v1/host/settings",
            BOOTSTRAP,
            json!({"application_defaults": {"managed_access": on}}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["application_defaults"]["managed_access"], json!(on));
}

async fn set_access(h: &Harness, app: &str, enabled: bool) -> (StatusCode, Value) {
    h.send(
        "PUT",
        "/api/v1/apps/{id}/managed-access",
        &format!("/api/v1/apps/{app}/managed-access"),
        BOOTSTRAP,
        json!({"enabled": enabled}),
    )
    .await
}

async fn app_json(h: &Harness, app: &str) -> Value {
    h.get(
        "/api/v1/apps/{id}",
        &format!("/api/v1/apps/{app}"),
        Some(BOOTSTRAP),
    )
    .await
    .1
}

fn identity_rows(h: &Harness, app: &str) -> i64 {
    h.p.db.with(|c| {
        c.query_row(
            "SELECT count(*) FROM delegated_admin WHERE app_id=?1",
            [app],
            |r| r.get(0),
        )
        .unwrap()
    })
}

fn managed_calls(h: &Harness, app: &str) -> Vec<String> {
    h.prov
        .managed
        .lock()
        .unwrap()
        .iter()
        .filter(|(a, ..)| a == app)
        .map(|(_, op, ..)| op.clone())
        .collect()
}

#[tokio::test]
async fn the_host_default_is_on_and_is_snapshotted_only_into_new_apps() {
    let h = Harness::new().await;
    let (s, settings) = h
        .get(
            "/api/v1/host/settings",
            "/api/v1/host/settings",
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        settings["application_defaults"]["managed_access"],
        json!(true)
    );

    let (s, b) = create(&h, json!({"id": "first"})).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert_eq!(b["managed_access"], json!(true));
    assert_eq!(identity_rows(&h, "first"), 1);
    assert_eq!(managed_calls(&h, "first"), ["ensure"]);

    set_default(&h, false).await;
    assert_eq!(
        app_json(&h, "first").await["managed_access"],
        json!(true),
        "a changed host default never reaches an existing app"
    );
    let (s, b) = create(&h, json!({"id": "second"})).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert_eq!(b["managed_access"], json!(false));
}

#[tokio::test]
async fn an_app_created_with_access_off_starts_stock_with_no_managed_account() {
    let h = Harness::new().await;
    set_default(&h, false).await;
    let (s, b) = create(&h, json!({"id": "plain"})).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert_eq!(b["managed_access"], json!(false));
    assert_eq!(
        identity_rows(&h, "plain"),
        0,
        "no identity and no settings key"
    );
    assert!(
        managed_calls(&h, "plain").is_empty(),
        "no managed superuser was provisioned"
    );
    // A human superuser is unaffected by the choice.
    let (s, b) = create(
        &h,
        json!({"id": "human", "superuser": {"email": "me@example.test", "password": "correct-horse-battery"}}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert_eq!(b["superuser"]["created"], json!(true));
    assert!(managed_calls(&h, "human").is_empty());
}

#[tokio::test]
async fn the_explicit_per_app_choice_beats_the_host_default_and_is_host_only() {
    let h = Harness::new().await;
    let (s, b) = create(&h, json!({"id": "app-off", "managed_access": false})).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert_eq!(b["managed_access"], json!(false));
    assert_eq!(identity_rows(&h, "app-off"), 0);

    set_default(&h, false).await;
    let (s, b) = create(&h, json!({"id": "app-on", "managed_access": true})).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert_eq!(b["managed_access"], json!(true));
    assert_eq!(managed_calls(&h, "app-on"), ["ensure"]);

    // An app-creating key cannot choose; it gets the host default like any other field it
    // does not control.
    let (s, b) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": "creator", "scope": {"type": "apps", "apps": [
                {"app": "app-on", "permissions": {"deploy": true}}],
                "app_management": {"create_apps": true, "max_apps": 2}}}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let token = b["token"].as_str().unwrap().to_string();
    let (s, b) = h
        .send(
            "POST",
            "/api/v1/apps",
            "/api/v1/apps",
            &token,
            json!({"id": "agent", "managed_access": true}),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(code_of(&b), "forbidden_scope");
    let (s, b) = h
        .send(
            "POST",
            "/api/v1/apps",
            "/api/v1/apps",
            &token,
            json!({"id": "agent"}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert_eq!(
        b["managed_access"],
        json!(false),
        "the host default applies"
    );
}

#[tokio::test]
async fn the_variables_api_cannot_change_the_choice() {
    let h = Harness::new().await;
    h.create_app("notes").await;
    let (s, b) = h
        .send(
            "PATCH",
            "/api/v1/apps/{id}/variables",
            "/api/v1/apps/notes/variables",
            BOOTSTRAP,
            json!({"set": {"PLATFORM_MANAGED_ACCESS": {"value": "off"}}}),
        )
        .await;
    assert!(s.is_client_error(), "{s} {b}");
    assert_eq!(app_json(&h, "notes").await["managed_access"], json!(true));
    let (_, vars) = h
        .get(
            "/api/v1/apps/{id}/variables",
            "/api/v1/apps/notes/variables",
            Some(BOOTSTRAP),
        )
        .await;
    assert!(
        !vars.to_string().contains("PLATFORM_MANAGED_ACCESS"),
        "the choice is not an editable setting"
    );
}

#[tokio::test]
async fn while_off_every_managed_account_feature_is_refused_by_the_api() {
    let h = Harness::new().await;
    h.create_app("notes").await;
    let (s, b) = set_access(&h, "notes", false).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["managed_access"], json!(false));

    for (method, template, path, body) in [
        (
            "GET",
            "/api/v1/apps/{id}/pocketbase/users",
            "/api/v1/apps/notes/pocketbase/users",
            None,
        ),
        (
            "GET",
            "/api/v1/apps/{id}/pocketbase/accounts",
            "/api/v1/apps/notes/pocketbase/accounts",
            None,
        ),
        (
            "GET",
            "/api/v1/apps/{id}/pocketbase/superusers",
            "/api/v1/apps/notes/pocketbase/superusers",
            None,
        ),
        (
            "GET",
            "/api/v1/apps/{id}/pocketbase/settings",
            "/api/v1/apps/notes/pocketbase/settings",
            None,
        ),
        (
            "PUT",
            "/api/v1/apps/{id}/pocketbase/policy",
            "/api/v1/apps/notes/pocketbase/policy",
            Some(json!({"collections": {"posts": ["title"]}})),
        ),
        (
            "POST",
            "/api/v1/apps/{id}/pocketbase/identity/rotate",
            "/api/v1/apps/notes/pocketbase/identity/rotate",
            None,
        ),
        (
            "PUT",
            "/api/v1/apps/{id}/mail",
            "/api/v1/apps/notes/mail",
            Some(json!({"use_host_mail": true})),
        ),
    ] {
        let (s, _, b) = h.api(method, template, path, Some(BOOTSTRAP), body).await;
        assert_eq!(s, StatusCode::CONFLICT, "{method} {path}: {b}");
        assert_eq!(code_of(&b), "managed_access_disabled", "{method} {path}");
    }
    assert_eq!(
        managed_calls(&h, "notes"),
        ["ensure", "remove"],
        "nothing recreated the account"
    );
}

#[tokio::test]
async fn explicit_creation_provisions_and_removal_keeps_the_key_and_ends_mail() {
    let h = Harness::new().await;
    set_default(&h, false).await;
    let (s, _) = create(&h, json!({"id": "notes"})).await;
    assert_eq!(s, StatusCode::CREATED);
    assert_eq!(identity_rows(&h, "notes"), 0);

    let (s, b) = set_access(&h, "notes", true).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["managed_access"], json!(true));
    assert_eq!(identity_rows(&h, "notes"), 1);
    assert_eq!(managed_calls(&h, "notes"), ["ensure"]);
    let key_before: Vec<u8> = h.p.db.with(|c| {
        c.query_row(
            "SELECT identity FROM delegated_admin WHERE app_id='notes'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    });
    assert!(!key_before.is_empty());

    // Outstanding access: host mail and a stored sign-in handoff.
    h.p.db.with(|c| {
        c.execute(
            "INSERT INTO app_mail(app_id,credential_hash,sender_name) VALUES('notes',x'00','n')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO meta(key,value) VALUES(?1,x'00')",
            [platform_gateway::db::handoff_key("notes")],
        )
        .ok();
    });
    // Repeating the create is a no-op.
    let (s, _) = set_access(&h, "notes", true).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(managed_calls(&h, "notes"), ["ensure"]);

    let (s, b) = set_access(&h, "notes", false).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["managed_access"], json!(false));
    assert_eq!(managed_calls(&h, "notes"), ["ensure", "remove"]);
    assert_eq!(identity_rows(&h, "notes"), 1, "the settings key is kept");
    let mail: i64 = h.p.db.with(|c| {
        c.query_row(
            "SELECT count(*) FROM app_mail WHERE app_id='notes'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    });
    assert_eq!(mail, 0, "the relay credential ended with the access");
    let handoff: i64 = h.p.db.with(|c| {
        c.query_row(
            "SELECT count(*) FROM meta WHERE key=?1",
            [platform_gateway::db::handoff_key("notes")],
            |r| r.get(0),
        )
        .unwrap()
    });
    assert_eq!(handoff, 0, "the stored handoff credential ended too");
    let policy: Option<String> = h.p.db.with(|c| {
        c.query_row(
            "SELECT policy FROM delegated_admin WHERE app_id='notes'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    });
    assert_eq!(policy, None);

    // Creating again re-provisions with fresh credentials but the same settings key.
    let (s, b) = set_access(&h, "notes", true).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(managed_calls(&h, "notes"), ["ensure", "remove", "ensure"]);
    assert_eq!(app_json(&h, "notes").await["managed_access"], json!(true));
}

#[tokio::test]
async fn removing_access_that_never_existed_changes_only_the_choice() {
    let h = Harness::new().await;
    let (s, _) = create(&h, json!({"id": "plain", "managed_access": false})).await;
    assert_eq!(s, StatusCode::CREATED);
    let (s, b) = set_access(&h, "plain", false).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert!(managed_calls(&h, "plain").is_empty());
    assert_eq!(identity_rows(&h, "plain"), 0);
}

#[tokio::test]
async fn a_failed_removal_leaves_access_off_and_a_retry_finishes_it() {
    let h = Harness::new().await;
    h.create_app("notes").await;
    h.prov
        .fail_managed
        .store(1, std::sync::atomic::Ordering::SeqCst);
    let (s, b) = set_access(&h, "notes", false).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(code_of(&b), "managed_identity_conflict");
    assert_eq!(
        app_json(&h, "notes").await["managed_access"],
        json!(false),
        "access is recorded off before the account is deleted"
    );
    let (s, b) = set_access(&h, "notes", false).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(managed_calls(&h, "notes"), ["ensure", "remove", "remove"]);
}

#[tokio::test]
async fn only_a_host_may_change_the_choice() {
    let h = Harness::new().await;
    h.create_app("notes").await;
    let key = h.app_key("notes").await;
    let (s, _, b) = h
        .api(
            "PUT",
            "/api/v1/apps/{id}/managed-access",
            "/api/v1/apps/notes/managed-access",
            Some(&key),
            Some(json!({"enabled": false})),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(app_json(&h, "notes").await["managed_access"], json!(true));
}
