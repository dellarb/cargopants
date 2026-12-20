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

// ---------------------------------------------------------------- D111 recovery

use platform_gateway::delegated::recover_managed_access;
use std::sync::atomic::Ordering;

fn marker(h: &Harness, app: &str) -> Option<Value> {
    h.p.db.with(|c| {
        c.query_row(
            "SELECT value FROM meta WHERE key=?1",
            [platform_gateway::db::access_pending_key(app)],
            |r| r.get::<_, Vec<u8>>(0),
        )
        .ok()
        .map(|v| serde_json::from_slice(&v).unwrap())
    })
}

fn put_marker(h: &Harness, app: &str, v: Value) {
    h.p.db.with(|c| {
        platform_gateway::db::meta_set(
            c,
            &platform_gateway::db::access_pending_key(app),
            &serde_json::to_vec(&v).unwrap(),
        )
        .unwrap()
    });
}

/// Make the marker due now (the backoff is wall-clock).
fn due(h: &Harness, app: &str) {
    let mut m = marker(h, app).expect("a pending marker");
    m["retry_at"] = json!(0);
    put_marker(h, app, m);
}

fn record_choice(h: &Harness, app: &str, on: bool) {
    h.p.db.with(|c| {
        let tx = c.transaction().unwrap();
        platform_gateway::db::set_managed_access(&tx, app, on).unwrap();
        tx.commit().unwrap();
    });
}

/// One maintenance pass, then wait for the task it started.
async fn pass(h: &Harness, app: &str) {
    recover_managed_access(&h.p).await;
    for _ in 0..200 {
        let busy =
            h.p.existing_runtime(app)
                .is_some_and(|rt| rt.access_recovery.load(Ordering::Acquire));
        if !busy {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("the recovery task did not finish");
}

fn managed_ids(h: &Harness, app: &str) -> Vec<String> {
    h.prov
        .managed
        .lock()
        .unwrap()
        .iter()
        .filter(|(a, ..)| a == app)
        .map(|(_, _, id, _)| id.clone())
        .collect()
}

#[tokio::test]
async fn a_failed_enable_is_resumed_by_the_maintenance_pass_with_the_same_credentials() {
    let h = Harness::new().await;
    set_default(&h, false).await;
    create(&h, json!({"id": "notes"})).await;
    h.prov.fail_managed.store(1, Ordering::SeqCst);
    let (s, b) = set_access(&h, "notes", true).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    // Desired state and marker survive the failure.
    let a = app_json(&h, "notes").await;
    assert_eq!(a["managed_access"], json!(true));
    assert_eq!(a["managed_access_pending"]["state"], json!("retrying"));
    assert_eq!(marker(&h, "notes").unwrap()["stage"], json!(1));
    // Not due yet: backoff holds the pass back.
    pass(&h, "notes").await;
    assert_eq!(managed_calls(&h, "notes"), ["ensure"]);
    due(&h, "notes");
    pass(&h, "notes").await;
    assert_eq!(managed_calls(&h, "notes"), ["ensure", "ensure"]);
    let ids = managed_ids(&h, "notes");
    assert_eq!(
        ids[0], ids[1],
        "the stored credentials are reused, not regenerated"
    );
    assert!(marker(&h, "notes").is_none());
    assert_eq!(
        app_json(&h, "notes").await["managed_access_pending"],
        Value::Null
    );
    // Repeated passes and repeated calls change nothing.
    pass(&h, "notes").await;
    let (s, _) = set_access(&h, "notes", true).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(managed_calls(&h, "notes").len(), 2);
}

#[tokio::test]
async fn an_enable_interrupted_before_credentials_or_before_the_account_resumes_after_a_restart() {
    for stage in [0, 1] {
        let h = Harness::new().await;
        set_default(&h, false).await;
        create(&h, json!({"id": "notes"})).await;
        // The state a crash leaves: the choice and marker are recorded, nothing else.
        record_choice(&h, "notes", true);
        put_marker(
            &h,
            "notes",
            json!({"target": true, "stage": stage, "clear_smtp": false, "attempts": 0,
                   "retry_at": 0, "error": null, "attention": false}),
        );
        if stage == 1 {
            // Credentials stored but the account never provisioned: an existing identity.
            let (s, _) = set_access(&h, "notes", true).await;
            assert_eq!(s, StatusCode::OK);
            assert_eq!(managed_calls(&h, "notes"), ["ensure"]);
            continue;
        }
        // "Restart": no in-memory runtime survives.
        h.p.runtimes.lock().unwrap().clear();
        assert_eq!(identity_rows(&h, "notes"), 0);
        pass(&h, "notes").await;
        assert_eq!(identity_rows(&h, "notes"), 1);
        assert_eq!(managed_calls(&h, "notes"), ["ensure"]);
        assert!(marker(&h, "notes").is_none());
    }
}

#[tokio::test]
async fn a_failed_removal_fails_closed_and_the_maintenance_pass_finishes_it() {
    let h = Harness::new().await;
    h.create_app("notes").await;
    h.p.db.with(|c| {
        c.execute(
            "INSERT INTO app_mail(app_id,credential_hash,sender_name) VALUES('notes',x'00','n')",
            [],
        )
        .unwrap();
    });
    h.prov.fail_managed.store(1, Ordering::SeqCst);
    let (s, _) = set_access(&h, "notes", false).await;
    assert_eq!(s, StatusCode::CONFLICT);
    // Access is already off for every platform feature, whatever cleanup remains.
    let a = app_json(&h, "notes").await;
    assert_eq!(a["managed_access"], json!(false));
    assert_eq!(a["managed_access_pending"]["enabled"], json!(false));
    let mail: i64 = h.p.db.with(|c| {
        c.query_row(
            "SELECT count(*) FROM app_mail WHERE app_id='notes'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    });
    assert_eq!(mail, 0);
    let (s, _, b) = h
        .api(
            "GET",
            "/api/v1/apps/{id}/pocketbase/users",
            "/api/v1/apps/notes/pocketbase/users",
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert_eq!(
        (s, code_of(&b)),
        (StatusCode::CONFLICT, "managed_access_disabled")
    );
    due(&h, "notes");
    pass(&h, "notes").await;
    assert_eq!(managed_calls(&h, "notes"), ["ensure", "remove", "remove"]);
    assert!(marker(&h, "notes").is_none());
    assert_eq!(identity_rows(&h, "notes"), 1, "the settings key is kept");
}

#[tokio::test]
async fn a_removal_interrupted_after_the_account_went_is_finished_idempotently() {
    let h = Harness::new().await;
    h.create_app("notes").await;
    record_choice(&h, "notes", false);
    // Crash after the account was deleted, before the marker was cleared.
    put_marker(
        &h,
        "notes",
        json!({"target": false, "stage": 0, "clear_smtp": false, "attempts": 0,
               "retry_at": 0, "error": null, "attention": false}),
    );
    h.p.runtimes.lock().unwrap().clear();
    pass(&h, "notes").await;
    pass(&h, "notes").await;
    assert_eq!(managed_calls(&h, "notes"), ["ensure", "remove"]);
    assert!(marker(&h, "notes").is_none());
}

#[tokio::test]
async fn transient_failures_back_off_then_need_attention_and_an_operator_retry_clears_them() {
    let h = Harness::new().await;
    h.create_app("notes").await;
    h.prov.fail_managed.store(100, Ordering::SeqCst);
    let (s, _) = set_access(&h, "notes", false).await;
    assert_eq!(s, StatusCode::CONFLICT);
    let mut last = marker(&h, "notes").unwrap()["retry_at"].as_i64().unwrap();
    for _ in 1..6 {
        assert_ne!(marker(&h, "notes").unwrap()["attention"], json!(true));
        due(&h, "notes");
        pass(&h, "notes").await;
        let m = marker(&h, "notes").unwrap();
        assert!(
            m["retry_at"].as_i64().unwrap() >= last,
            "the backoff never shrinks"
        );
        last = m["retry_at"].as_i64().unwrap();
    }
    let m = marker(&h, "notes").unwrap();
    assert_eq!(
        (m["attempts"].as_u64(), &m["attention"]),
        (Some(6), &json!(true))
    );
    let a = app_json(&h, "notes").await;
    assert_eq!(
        a["managed_access_pending"]["state"],
        json!("needs_attention")
    );
    // Surfaced, no longer retried automatically.
    let calls = managed_calls(&h, "notes").len();
    due(&h, "notes");
    pass(&h, "notes").await;
    assert_eq!(managed_calls(&h, "notes").len(), calls);
    // The operator repeats the call once the fault is gone.
    h.prov.fail_managed.store(0, Ordering::SeqCst);
    let (s, b) = set_access(&h, "notes", false).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert!(marker(&h, "notes").is_none());
}

#[tokio::test]
async fn an_identity_conflict_needs_attention_at_once_and_keeps_access_off() {
    let h = Harness::new().await;
    h.create_app("notes").await;
    h.prov.drift_managed.store(1, Ordering::SeqCst);
    let (s, b) = set_access(&h, "notes", false).await;
    assert_eq!(
        (s, code_of(&b)),
        (StatusCode::CONFLICT, "managed_identity_conflict")
    );
    let a = app_json(&h, "notes").await;
    assert_eq!(a["managed_access"], json!(false));
    assert_eq!(
        a["managed_access_pending"]["state"],
        json!("needs_attention")
    );
    due(&h, "notes");
    pass(&h, "notes").await;
    assert_eq!(
        managed_calls(&h, "notes").len(),
        2,
        "not retried automatically"
    );
}

#[tokio::test]
async fn a_busy_app_is_skipped_without_counting_a_failure() {
    let h = Harness::new().await;
    h.create_app("notes").await;
    h.prov.fail_managed.store(1, Ordering::SeqCst);
    set_access(&h, "notes", false).await;
    due(&h, "notes");
    let rt = h.p.existing_runtime("notes").expect("runtime");
    let held = rt.op_lock.clone().try_lock_owned().expect("free lock");
    pass(&h, "notes").await;
    let m = marker(&h, "notes").unwrap();
    assert_eq!(m["attempts"], json!(1), "busy is not a failure");
    assert_eq!(managed_calls(&h, "notes").len(), 2);
    drop(held);
    pass(&h, "notes").await;
    assert!(marker(&h, "notes").is_none());
}

#[tokio::test]
async fn concurrent_changes_leave_one_consistent_state_and_healthy_apps_are_never_touched() {
    let h = Harness::new().await;
    h.create_app("notes").await;
    h.create_app("healthy").await;
    let (a, b) = tokio::join!(
        set_access(&h, "notes", false),
        set_access(&h, "notes", true)
    );
    for (s, body) in [&a, &b] {
        assert!(
            *s == StatusCode::OK || code_of(body) == "operation_in_progress",
            "{s} {body}"
        );
    }
    // Whatever interleaving happened, one repeat converges to the requested state.
    let (s, body) = set_access(&h, "notes", false).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    pass(&h, "notes").await;
    assert!(marker(&h, "notes").is_none());
    assert_eq!(app_json(&h, "notes").await["managed_access"], json!(false));
    // Passes with nothing pending start nothing and provision nothing.
    pass(&h, "healthy").await;
    pass(&h, "healthy").await;
    assert_eq!(managed_calls(&h, "healthy"), ["ensure"]);
    assert!(
        h.p.existing_runtime("healthy")
            .is_none_or(|rt| rt.runtime_name() == "stopped")
    );
}

#[tokio::test]
async fn deleting_an_app_drops_its_pending_marker() {
    let h = Harness::new().await;
    h.create_app("notes").await;
    h.prov.fail_managed.store(1, Ordering::SeqCst);
    set_access(&h, "notes", false).await;
    assert!(marker(&h, "notes").is_some());
    h.p.db
        .with(|c| platform_gateway::db::delete_app_rows(c, "notes").unwrap());
    assert!(marker(&h, "notes").is_none());
}
