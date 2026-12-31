//! D84 per-app PocketBase runtimes: the catalogue, pins at creation (host and scoped
//! creating keys), release acceptance against the pin, archives carrying their runtime, and
//! the runtime upgrade (host or Deploy) with its checkpoint and rollback. The launcher and the
//! runtime binaries do not exist in this harness, so an upgrade can checkpoint, swap and fail
//! readiness but never start; the container e2e `runtimes` group covers successful upgrades
//! and two apps on different runtimes with real PocketBase.
//!
//! Some tests ask for the newest supported runtime by name, others for a runtime the
//! catalogue does not carry (so the harness has no cached binary to run). Keep the names
//! below in step with `pocketbase.lock`.

mod common;
use axum::http::StatusCode;
use common::*;
use platform_gateway::runtime;
use serde_json::{Value, json};
use std::path::Path;

const UPGRADE: &str = "/api/v1/apps/{id}/runtime-upgrade";

fn oldest() -> &'static str {
    &runtime::supported()[0]
}

/// A PocketBase version no catalogue may ever carry: the harness has no binary for it.
const NOT_SUPPORTED: &str = "9.9.9";

fn zip_for(pocketbase: &str, version: &str) -> Vec<u8> {
    release_zip_for(
        zip::CompressionMethod::Deflated,
        pocketbase,
        version,
        "",
        &[("pb_public/index.html", b"hello")],
    )
}

async fn create(h: &Harness, key: &str, body: Value) -> (StatusCode, Value) {
    h.send("POST", "/api/v1/apps", "/api/v1/apps", key, body)
        .await
}

async fn pin(h: &Harness, app: &str) -> String {
    row(h, app).await.unwrap().pocketbase
}

async fn row(h: &Harness, app: &str) -> Option<platform_gateway::db::AppRow> {
    let id = app.to_string();
    h.p.db
        .run(move |c| platform_gateway::db::get_app(c, &id))
        .await
        .unwrap()
}

async fn upgrade(h: &Harness, app: &str, key: &str, body: Value) -> (StatusCode, Value) {
    h.send(
        "POST",
        UPGRADE,
        &format!("/api/v1/apps/{app}/runtime-upgrade"),
        key,
        body,
    )
    .await
}

fn write_marker(pb_data: &Path, marker: &str) {
    std::fs::create_dir_all(pb_data).unwrap();
    let c = rusqlite::Connection::open(pb_data.join("data.db")).unwrap();
    c.execute_batch(
        "PRAGMA journal_mode=DELETE;
         CREATE TABLE IF NOT EXISTS m(v TEXT NOT NULL); DELETE FROM m;",
    )
    .unwrap();
    c.execute("INSERT INTO m(v) VALUES(?1)", [marker]).unwrap();
}

fn read_marker(pb_data: &Path) -> String {
    rusqlite::Connection::open(pb_data.join("data.db"))
        .unwrap()
        .query_row("SELECT v FROM m", [], |r| r.get(0))
        .unwrap()
}

async fn stored_releases(h: &Harness, app: &str) -> Vec<Value> {
    let (s, b) = h
        .get(
            "/api/v1/apps/{id}/releases",
            &format!("/api/v1/apps/{app}/releases"),
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    b["releases"].as_array().unwrap().clone()
}

/// D123: with no release named, a failed upgrade leaves nothing of the one it derived.
#[tokio::test]
async fn a_failed_upgrade_that_kept_the_release_files_leaves_no_new_release() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    deployed(&h, "alpha", oldest(), "before").await;
    let (s, e) = upgrade(
        &h,
        "alpha",
        BOOTSTRAP,
        json!({"pocketbase": runtime::latest(), "confirm": true}),
    )
    .await;
    assert_eq!(
        (s, e["error"]["code"].as_str()),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("runtime_upgrade_failed")
        ),
        "{e}"
    );
    assert_eq!(
        e["error"]["details"]["release"],
        format!("1-pb{}", runtime::latest())
    );
    assert_eq!(stored_releases(&h, "alpha").await.len(), 1);
    let on_disk = std::fs::read_dir(h.p.app_dir("alpha").join("releases"))
        .unwrap()
        .count();
    assert_eq!(on_disk, 1);
    let app = row(&h, "alpha").await.unwrap();
    assert_eq!(
        (app.pocketbase.as_str(), app.active_version.as_deref()),
        (oldest(), Some("1"))
    );
    assert_eq!(read_marker(&h.p.app_dir("alpha").join("pb_data")), "before");
}

/// A deployed app pinned to `pocketbase`, release `1` built for it, disabled (no launcher
/// here) and with a consistent database holding `marker`.
async fn deployed(h: &Harness, id: &str, pocketbase: &str, marker: &str) {
    let (s, b) = create(h, BOOTSTRAP, json!({"id": id, "pocketbase": pocketbase})).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let (s, b) = h.upload(id, BOOTSTRAP, zip_for(pocketbase, "1")).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let idc = id.to_string();
    h.p.db
        .run(move |c| {
            c.execute(
                "UPDATE apps SET lifecycle='deployed', active_version='1', health='ok' WHERE id=?1",
                [idc],
            )
        })
        .await
        .unwrap();
    let (s, b) = h
        .send(
            "PATCH",
            "/api/v1/apps/{id}/variables",
            &format!("/api/v1/apps/{id}/variables"),
            BOOTSTRAP,
            json!({"variables": {"PLATFORM_MODE": {"value": "disabled"}, "ORD": {"value": "kept"}}}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    write_marker(&h.p.app_dir(id).join("pb_data"), marker);
}

async fn backups(h: &Harness, app: &str) -> Vec<Value> {
    let (s, b) = h
        .get(
            "/api/v1/apps/{id}/backups",
            &format!("/api/v1/apps/{app}/backups"),
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    b["backups"].as_array().unwrap().clone()
}

#[tokio::test]
async fn the_catalogue_is_published_and_a_new_app_defaults_to_the_newest() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    let (s, info) = h.get("/api/v1/info", "/api/v1/info", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(info["pocketbase_version"], runtime::latest());
    assert_eq!(info["pocketbase_versions"], json!(runtime::supported()));
    assert!(
        runtime::supported().len() >= 2,
        "two runtimes to choose from"
    );

    let (s, b) = create(&h, BOOTSTRAP, json!({"id": "fresh"})).await;
    assert_eq!(
        (s, b["pocketbase"].as_str()),
        (StatusCode::CREATED, Some(runtime::latest()))
    );
    let (s, b) = create(
        &h,
        BOOTSTRAP,
        json!({"id": "older", "pocketbase": oldest(),
               "superuser": {"email": "admin@example.test", "password": "correct-horse-battery"}}),
    )
    .await;
    assert_eq!(
        (s, b["pocketbase"].as_str()),
        (StatusCode::CREATED, Some(oldest()))
    );
    // Provisioning and the managed identity ran the app's own runtime.
    let seen = h.prov.runtimes.lock().unwrap().clone();
    assert!(
        seen.iter().filter(|(a, _)| a == "older").count() >= 2,
        "{seen:?}"
    );
    assert!(
        seen.iter().all(|(a, v)| v
            == if a == "older" {
                oldest()
            } else {
                runtime::latest()
            }),
        "{seen:?}"
    );
    let (s, one) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/older", Some(BOOTSTRAP))
        .await;
    assert_eq!(
        (s, one["pocketbase"].as_str()),
        (StatusCode::OK, Some(oldest()))
    );

    // Fail closed: only exact catalogue versions, nothing is created otherwise.
    for bad in [NOT_SUPPORTED, "v0.43.1", "latest", "", "0.43", "../0.43.1"] {
        let (s, e) = create(&h, BOOTSTRAP, json!({"id": "nope", "pocketbase": bad})).await;
        assert_eq!(
            (s, e["error"]["code"].as_str()),
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                Some("unsupported_runtime")
            ),
            "{bad:?}: {e}"
        );
        assert_eq!(
            e["error"]["details"]["supported"],
            json!(runtime::supported())
        );
    }
    assert!(row(&h, "nope").await.is_none());
}

#[tokio::test]
async fn scoped_creating_keys_choose_a_runtime() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    let (s, k) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": "creator", "scope": {"type": "apps", "apps": [],
                   "app_management": {"create_apps": true, "max_apps": 3}}}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{k}");
    let key = k["token"].as_str().unwrap();
    let (s, b) = create(&h, key, json!({"id": "agent", "pocketbase": oldest()})).await;
    assert_eq!(
        (s, b["pocketbase"].as_str()),
        (StatusCode::CREATED, Some(oldest())),
        "{b}"
    );
    let (s, e) = create(&h, key, json!({"id": "agent2", "pocketbase": "0.1.0"})).await;
    assert_eq!(e["error"]["code"], "unsupported_runtime", "{s} {e}");
}

/// An app key holding exactly `permissions` on `app`; returns its token.
async fn app_key(h: &Harness, name: &str, app: &str, permissions: Value) -> String {
    let (s, k) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": name, "scope": {"type": "apps",
                   "apps": [{"app": app, "permissions": permissions}]}}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{k}");
    k["token"].as_str().unwrap().to_string()
}

/// D136: Deploy on the addressed app upgrades it; nothing else an app key holds does.
#[tokio::test]
async fn only_deploy_on_the_app_itself_upgrades_its_runtime() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    deployed(&h, "alpha", oldest(), "before").await;
    deployed(&h, "beta", oldest(), "other").await;
    let body = json!({"pocketbase": runtime::latest(), "release": "2", "confirm": true});
    let release = release_zip_for(
        zip::CompressionMethod::Deflated,
        runtime::latest(),
        "2",
        r#","required_variables":["NEW_SETTING"]"#,
        &[("pb_public/index.html", b"hello")],
    );
    let (s, b) = h.upload("alpha", BOOTSTRAP, release).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");

    let code_only = app_key(&h, "code", "alpha", json!({"upload_releases": true})).await;
    let data_only = app_key(&h, "data", "alpha", json!({"data_access": true})).await;
    let both = app_key(
        &h,
        "both",
        "alpha",
        json!({"upload_releases": true, "data_access": true}),
    )
    .await;
    for key in [&code_only, &data_only, &both] {
        let (s, e) = upgrade(&h, "alpha", key, body.clone()).await;
        assert_eq!(
            (s, e["error"]["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("forbidden_scope")),
            "{e}"
        );
    }

    let deploy = app_key(&h, "deploy", "alpha", json!({"deploy": true})).await;
    let (s, e) = upgrade(&h, "beta", &deploy, body.clone()).await;
    assert_eq!(
        (s, e["error"]["code"].as_str()),
        (StatusCode::NOT_FOUND, Some("app_not_found")),
        "{e}"
    );
    // Its own app: the request is validated like a host's, required variables included.
    let (s, e) = upgrade(&h, "alpha", &deploy, body.clone()).await;
    assert_eq!(
        (s, e["error"]["code"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("missing_variables")),
        "{e}"
    );
    assert!(backups(&h, "alpha").await.is_empty());
    // With them set it reaches the pipeline; no runtime exists here, so it rolls back.
    let (s, b) = h
        .send(
            "PATCH",
            "/api/v1/apps/{id}/variables",
            "/api/v1/apps/alpha/variables",
            &deploy,
            json!({"variables": {"NEW_SETTING": {"value": "set"}}}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, e) = upgrade(&h, "alpha", &deploy, body).await;
    assert_eq!(
        (s, e["error"]["code"].as_str()),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("runtime_upgrade_failed")
        ),
        "{e}"
    );
    for app in ["alpha", "beta"] {
        assert_eq!(pin(&h, app).await, oldest());
    }
    assert_eq!(read_marker(&h.p.app_dir("alpha").join("pb_data")), "before");
    // The checkpoint it left stays under host control.
    let (s, e) = h
        .get(
            "/api/v1/apps/{id}/backups",
            "/api/v1/apps/alpha/backups",
            Some(&deploy),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{e}");
}

#[tokio::test]
async fn uploads_take_the_pin_or_a_newer_runtime_and_only_the_pin_runs() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    create(&h, BOOTSTRAP, json!({"id": "old", "pocketbase": oldest()})).await;
    create(&h, BOOTSTRAP, json!({"id": "new"})).await;

    let (s, b) = h.upload("old", BOOTSTRAP, zip_for(oldest(), "1")).await;
    assert_eq!(
        (s, &b["release"]["runnable"]),
        (StatusCode::CREATED, &json!(true)),
        "{b}"
    );
    // A release for the newer runtime is stored for an upgrade, but cannot be activated.
    let (s, b) = h
        .upload("old", BOOTSTRAP, zip_for(runtime::latest(), "2"))
        .await;
    assert_eq!(
        (s, &b["release"]["runnable"]),
        (StatusCode::CREATED, &json!(false)),
        "{b}"
    );
    let (s, e) = h.activate("old", BOOTSTRAP, "2").await;
    assert_eq!(
        (s, e["error"]["code"].as_str()),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("incompatible_runtime")
        ),
        "{e}"
    );
    assert_eq!(e["error"]["details"]["available"], oldest());
    let (s, list) = h
        .get(
            "/api/v1/apps/{id}/releases",
            "/api/v1/apps/old/releases",
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let runnable: Vec<(Value, Value)> = list["releases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["version"].clone(), r["runnable"].clone()))
        .collect();
    assert!(
        runnable.contains(&(json!("1"), json!(true)))
            && runnable.contains(&(json!("2"), json!(false))),
        "{runnable:?}"
    );

    // Older than the pin, or outside the catalogue: refused at upload, nothing stored.
    let (s, e) = h.upload("new", BOOTSTRAP, zip_for(oldest(), "1")).await;
    assert_eq!(
        (s, e["error"]["code"].as_str()),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("incompatible_runtime")
        ),
        "{e}"
    );
    assert_eq!(e["error"]["details"]["available"], runtime::latest());
    let (s, e) = h.upload("old", BOOTSTRAP, zip_for("9.9.9", "3")).await;
    assert_eq!(e["error"]["code"], "incompatible_runtime", "{s} {e}");
}

#[tokio::test]
async fn an_upgrade_is_validated_before_anything_moves() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    deployed(&h, "alpha", oldest(), "before").await;
    h.upload("alpha", BOOTSTRAP, zip_for(oldest(), "1b")).await;
    let latest = runtime::latest();
    for (body, status, code) in [
        (
            json!({"pocketbase": latest, "release": "1", "confirm": false}),
            StatusCode::BAD_REQUEST,
            "bad_request",
        ),
        (
            json!({"pocketbase": oldest(), "release": "1", "confirm": true}),
            StatusCode::CONFLICT,
            "runtime_not_newer",
        ),
        (
            json!({"pocketbase": "9.9.9", "release": "1", "confirm": true}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "unsupported_runtime",
        ),
        (
            json!({"pocketbase": latest, "release": "missing", "confirm": true}),
            StatusCode::NOT_FOUND,
            "release_not_found",
        ),
        // A release built for the old runtime is no upgrade release.
        (
            json!({"pocketbase": latest, "release": "1b", "confirm": true}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "incompatible_runtime",
        ),
    ] {
        let (s, e) = upgrade(&h, "alpha", BOOTSTRAP, body.clone()).await;
        assert_eq!(
            (s, e["error"]["code"].as_str()),
            (status, Some(code)),
            "{body}: {e}"
        );
    }
    // Nothing moved: no checkpoint, the pin, the release and the data are as they were.
    assert!(backups(&h, "alpha").await.is_empty());
    let app = row(&h, "alpha").await.unwrap();
    assert_eq!(
        (
            app.pocketbase.as_str(),
            app.active_version.as_deref(),
            app.lifecycle.as_str()
        ),
        (oldest(), Some("1"), "deployed")
    );
    assert_eq!(read_marker(&h.p.app_dir("alpha").join("pb_data")), "before");
    // An undeployed app has nothing to upgrade.
    create(
        &h,
        BOOTSTRAP,
        json!({"id": "empty", "pocketbase": oldest()}),
    )
    .await;
    let (s, e) = upgrade(
        &h,
        "empty",
        BOOTSTRAP,
        json!({"pocketbase": latest, "release": "1", "confirm": true}),
    )
    .await;
    assert_eq!(
        (s, e["error"]["code"].as_str()),
        (StatusCode::CONFLICT, Some("app_undeployed")),
        "{e}"
    );
}

#[tokio::test]
async fn a_failed_upgrade_puts_the_runtime_release_data_and_variables_back() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    deployed(&h, "alpha", oldest(), "before").await;
    let (s, b) = h
        .upload("alpha", BOOTSTRAP, zip_for(runtime::latest(), "2"))
        .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    // No runtime binary exists in this harness, so the upgraded pair never passes readiness.
    let (s, e) = upgrade(
        &h,
        "alpha",
        BOOTSTRAP,
        json!({"pocketbase": runtime::latest(), "release": "2", "confirm": true}),
    )
    .await;
    assert_eq!(
        (s, e["error"]["code"].as_str()),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("runtime_upgrade_failed")
        ),
        "{e}"
    );
    let message = e["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("not undone"),
        "never claims to undo side effects: {message}"
    );
    let app = row(&h, "alpha").await.unwrap();
    assert_eq!(
        (
            app.pocketbase.as_str(),
            app.active_version.as_deref(),
            app.lifecycle.as_str(),
            app.activation_intent
        ),
        (oldest(), Some("1"), "deployed", None)
    );
    let pb_data = h.p.app_dir("alpha").join("pb_data");
    assert_eq!(read_marker(&pb_data), "before");
    assert!(!h.p.app_dir("alpha").join(".restore-old").exists());
    let (s, vars) = h
        .get(
            "/api/v1/apps/{id}/variables",
            "/api/v1/apps/alpha/variables",
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    assert!(vars.to_string().contains("kept"), "{vars}");
    // The verified checkpoint stays: a manual archive of the old runtime and release.
    let all = backups(&h, "alpha").await;
    assert_eq!(all.len(), 1, "{all:?}");
    let checkpoint = &all[0];
    assert_eq!(
        (
            checkpoint["type"].as_str(),
            checkpoint["pocketbase"].as_str(),
            checkpoint["release"].as_str(),
            checkpoint["data"].as_bool(),
            checkpoint["variables"].as_bool()
        ),
        (
            Some("manual"),
            Some(oldest()),
            Some("1"),
            Some(true),
            Some(true)
        )
    );
    assert!(
        checkpoint["notes"].as_str().unwrap().contains("checkpoint"),
        "{checkpoint}"
    );
}

#[tokio::test]
async fn an_archive_restores_onto_another_runtime_only_with_its_data() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    deployed(&h, "alpha", oldest(), "captured").await;
    let (s, made) = h
        .send(
            "POST",
            "/api/v1/apps/{id}/backups",
            "/api/v1/apps/alpha/backups",
            BOOTSTRAP,
            json!({}),
        )
        .await;
    assert_eq!(
        (s, made["pocketbase"].as_str()),
        (StatusCode::CREATED, Some(oldest())),
        "{made}"
    );
    let id = made["id"].as_str().unwrap();
    // As if the app had since been upgraded.
    h.p.db
        .run(|c| {
            c.execute(
                "UPDATE apps SET pocketbase=?1 WHERE id='alpha'",
                [runtime::latest()],
            )
        })
        .await
        .unwrap();
    let (s, e) = h
        .send(
            "POST",
            "/api/v1/apps/{id}/restores",
            "/api/v1/apps/alpha/restores",
            BOOTSTRAP,
            json!({"id": id, "confirm": true, "data": false}),
        )
        .await;
    assert_eq!(
        (s, e["error"]["code"].as_str()),
        (StatusCode::CONFLICT, Some("incompatible_runtime")),
        "{e}"
    );
    assert!(
        e["error"]["message"]
            .as_str()
            .unwrap()
            .contains("restore its data"),
        "{e}"
    );
    assert_eq!(pin(&h, "alpha").await, runtime::latest());
    // With its data the archive's runtime comes back too; here it cannot pass readiness (no
    // runtime binaries in this harness), so the pin is put back with everything else.
    let (s, e) = h
        .send(
            "POST",
            "/api/v1/apps/{id}/restores",
            "/api/v1/apps/alpha/restores",
            BOOTSTRAP,
            json!({"id": id, "confirm": true}),
        )
        .await;
    assert_eq!(
        (s, e["error"]["code"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("restore_failed")),
        "{e}"
    );
    assert_eq!(pin(&h, "alpha").await, runtime::latest());
    assert_eq!(
        read_marker(&h.p.app_dir("alpha").join("pb_data")),
        "captured"
    );
}

#[tokio::test]
async fn an_image_without_a_pinned_runtime_refuses_to_start_and_changes_nothing() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    create(&h, BOOTSTRAP, json!({"id": "alpha"})).await;
    h.p.db
        .run(|c| {
            c.execute(
                &format!("UPDATE apps SET pocketbase='{NOT_SUPPORTED}' WHERE id='alpha'"),
                [],
            )
        })
        .await
        .unwrap();
    let dir = h.close();
    let file = dir.path().join(platform_gateway::naming::PLATFORM_DB_FILE);
    rusqlite::Connection::open(&file)
        .unwrap()
        .execute_batch("PRAGMA user_version=21; DROP INDEX keys_secondary; DROP INDEX keys_claim; ALTER TABLE keys DROP COLUMN secondary_hash; ALTER TABLE keys DROP COLUMN claim_hash; ALTER TABLE keys DROP COLUMN claim_expires_at; DROP TABLE storage_samples; DROP TRIGGER assign_app_uuid; DROP TRIGGER immutable_app_uuid; DROP INDEX apps_uuid; ALTER TABLE apps DROP COLUMN app_uuid; ALTER TABLE app_backups DROP COLUMN app_uuid; ALTER TABLE app_backups DROP COLUMN repository; DROP TABLE app_mail; DROP TABLE host_mail; CREATE TABLE extension_declines(id TEXT);")
        .unwrap();
    let before = std::fs::read(&file).unwrap();
    let err = start(
        dir.path(),
        &[],
        std::sync::Arc::new(FakeProvisioner::default()),
    )
    .await
    .err()
    .expect("refuses to start")
    .to_string();
    assert!(err.contains("alpha (PocketBase 9.9.9)"), "{err}");
    assert!(std::fs::read(&file).unwrap() == before);
    assert!(err.contains("No migrations ran"));
    let c = rusqlite::Connection::open(dir.path().join(platform_gateway::naming::PLATFORM_DB_FILE))
        .unwrap();
    let pinned: String = c
        .query_row("SELECT pocketbase FROM apps WHERE id='alpha'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(pinned, NOT_SUPPORTED, "never moved to another runtime");
}

/// D137: a runtime that is neither cached nor downloadable stops the operation before
/// anything changes; work that needs no runtime, or a cached one, carries on.
#[tokio::test]
async fn a_failed_runtime_download_changes_nothing() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    deployed(&h, "alpha", oldest(), "before").await;
    std::fs::remove_dir_all(h.p.paths.runtimes.join(runtime::latest())).unwrap();

    let (s, e) = create(
        &h,
        BOOTSTRAP,
        json!({"id": "beta", "superuser": {"email": "admin@example.test", "password": "correct-horse-battery"}}),
    )
    .await;
    assert_eq!(
        (s, e["error"]["code"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("runtime_unavailable")),
        "{e}"
    );
    assert!(row(&h, "beta").await.is_none());
    assert!(!h.p.app_dir("beta").exists());

    let (s, e) = h
        .send(
            "POST",
            "/api/v1/apps/{id}/runtime-upgrade",
            "/api/v1/apps/alpha/runtime-upgrade",
            BOOTSTRAP,
            json!({"pocketbase": runtime::latest(), "confirm": true}),
        )
        .await;
    assert_eq!(
        (s, e["error"]["code"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("runtime_unavailable")),
        "{e}"
    );
    let app = row(&h, "alpha").await.unwrap();
    assert_eq!(
        (app.pocketbase.as_str(), app.active_version.as_deref()),
        (oldest(), Some("1"))
    );
    assert_eq!(app.lifecycle, "deployed");
    assert!(backups(&h, "alpha").await.is_empty());
    assert_eq!(stored_releases(&h, "alpha").await.len(), 1);
    assert_eq!(read_marker(&h.p.app_dir("alpha").join("pb_data")), "before");

    // No superuser and managed access off: nothing to run yet, so nothing is downloaded.
    let (s, b) = create(
        &h,
        BOOTSTRAP,
        json!({"id": "gamma", "managed_access": false}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
}
