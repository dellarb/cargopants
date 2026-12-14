//! D59/D80 local backups: opt-in settings, an atomically published archive, count
//! rotation per app and trigger, safe skips, lossless capture of data, variables, configuration
//! and managed identity, and the staged restore with rollback of every component and
//! interruption recovery. The launcher does not exist in this harness, so a restore can validate and
//! swap but cannot pass readiness; the container e2e suite covers the successful path with
//! real PocketBase.

mod common;
use axum::{
    body::{Body, to_bytes},
    http::{HeaderMap, Request, StatusCode},
};
use common::*;
use serde_json::{Value, json};
use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};
use tower::ServiceExt;

const R: &str = "/api/v1/apps/{id}/restores";

fn write_data(pb_data: &Path, marker: &str) {
    std::fs::create_dir_all(pb_data.join("storage")).unwrap();
    std::fs::write(pb_data.join("storage/upload.bin"), marker.as_bytes()).unwrap();
    let c = rusqlite::Connection::open(pb_data.join("data.db")).unwrap();
    c.execute_batch(
        "PRAGMA journal_mode=DELETE;
         CREATE TABLE IF NOT EXISTS e2e_marker(name TEXT PRIMARY KEY, value TEXT NOT NULL);",
    )
    .unwrap();
    c.execute(
        "INSERT OR REPLACE INTO e2e_marker(name, value) VALUES('m', ?1)",
        [marker],
    )
    .unwrap();
    c.close().unwrap();
}

fn read_data(pb_data: &Path) -> (String, Option<String>) {
    let upload = std::fs::read_to_string(pb_data.join("storage/upload.bin")).ok();
    let c = rusqlite::Connection::open(pb_data.join("data.db")).unwrap();
    let marker: Option<String> = c
        .query_row("SELECT value FROM e2e_marker WHERE name='m'", [], |r| {
            r.get(0)
        })
        .ok();
    (marker.unwrap_or_default(), upload)
}

/// A deployed app with one uploaded release, a disabled mode (no launcher in this
/// harness) and a consistent PocketBase database plus one local upload.
async fn deployed(h: &Harness, id: &str, version: &str, marker: &str) -> PathBuf {
    h.set_base_domain("example.test").await;
    h.create_app(id).await;
    let zip = release_zip(version, "", &[("pb_public/index.html", b"hello")]);
    let (s, b) = h.upload(id, BOOTSTRAP, zip).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let (idc, v) = (id.to_string(), version.to_string());
    h.p.db
        .run(move |c| {
            c.execute(
                "UPDATE apps SET lifecycle='deployed', active_version=?2, health='ok' WHERE id=?1",
                rusqlite::params![idc, v],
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
            json!({"variables": {"PLATFORM_MODE": {"value": "disabled"}}}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let dir = h.p.app_dir(id).join("pb_data");
    write_data(&dir, marker);
    dir
}

async fn settings(h: &Harness, app: &str) -> Value {
    let (s, b) = h
        .get(
            "/api/v1/apps/{id}/backups",
            &format!("/api/v1/apps/{app}/backups"),
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    b
}

async fn patch_settings(h: &Harness, app: &str, body: Value) -> (StatusCode, Value) {
    h.send(
        "PATCH",
        "/api/v1/apps/{id}/backups",
        &format!("/api/v1/apps/{app}/backups"),
        BOOTSTRAP,
        body,
    )
    .await
}

async fn backup_now(h: &Harness) {
    h.p.backup_tick(time::OffsetDateTime::now_utc()).await;
}

fn archives(h: &Harness, app: &str, trigger: &str) -> Vec<String> {
    let dir = h.p.backups.root.join(app).join(trigger);
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

fn open_zip(path: &Path) -> zip::ZipArchive<std::fs::File> {
    zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap()
}
fn zip_names(path: &Path) -> Vec<String> {
    let mut z = open_zip(path);
    (0..z.len())
        .map(|i| z.by_index(i).unwrap().name().unwrap().to_string())
        .collect()
}

/// A raw request that keeps the body as bytes (an archive is not JSON).
async fn bytes(
    h: &Harness,
    method: &str,
    path: &str,
    key: &str,
    body: Option<Value>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let b = Request::builder()
        .method(method)
        .uri(path)
        .header("host", MGMT)
        .header("authorization", format!("Bearer {key}"));
    let req = match body {
        Some(v) => b
            .header("content-type", "application/json")
            .body(Body::from(v.to_string()))
            .unwrap(),
        None => b.body(Body::empty()).unwrap(),
    };
    let resp = h.shared.clone().oneshot(req).await.unwrap();
    let (parts, body) = resp.into_parts();
    let data = to_bytes(body, 64 * 1024 * 1024).await.unwrap().to_vec();
    (parts.status, parts.headers, data)
}

async fn create_backup(h: &Harness, app: &str, body: Value) -> (StatusCode, Value) {
    h.send(
        "POST",
        "/api/v1/apps/{id}/backups",
        &format!("/api/v1/apps/{app}/backups"),
        BOOTSTRAP,
        body,
    )
    .await
}

fn zip_bytes(path: &Path, name: &str) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut z = open_zip(path);
    let mut entry = z.by_name(name).ok()?;
    let mut out = Vec::new();
    entry.read_to_end(&mut out).unwrap();
    Some(out)
}

fn zip_text(path: &Path, name: &str) -> Option<String> {
    zip_bytes(path, name).map(|b| String::from_utf8(b).unwrap())
}

fn sha256(bytes: &[u8]) -> String {
    use sha2::Digest;
    format!("{:x}", sha2::Sha256::digest(bytes))
}

/// A managed identity row as the platform stores it, sealed with this host's key. `next`
/// is a pending rotation password.
async fn seed_identity(h: &Harness, app: &str, next: Option<&str>, policy: Option<&str>) {
    let identity = json!({
        "id": "abcdef012345678", "email": "managed-1@example.invalid",
        "password": "native-password-1", "next": next,
        "settings_key": "0123456789abcdef0123456789abcdef",
    });
    let sealed = h.p.crypto.seal(
        identity.to_string().as_bytes(),
        &platform_gateway::crypto::aad(app, "delegated.identity"),
    );
    let (idc, policy) = (app.to_string(), policy.map(str::to_string));
    h.p.db
        .run(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO delegated_admin(app_id,identity,policy) VALUES(?1,?2,?3)",
                rusqlite::params![idc, sealed, policy],
            )
        })
        .await
        .unwrap();
}

/// Every file under `dir`, relative path to SHA-256, for byte-for-byte comparisons.
fn tree_hashes(dir: &Path) -> std::collections::BTreeMap<String, String> {
    fn walk(root: &Path, dir: &Path, out: &mut std::collections::BTreeMap<String, String>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let path = e.path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                out.insert(
                    path.strip_prefix(root).unwrap().display().to_string(),
                    sha256(&std::fs::read(&path).unwrap()),
                );
            }
        }
    }
    let mut out = Default::default();
    walk(dir, dir, &mut out);
    out
}

async fn set_variables(h: &Harness, app: &str, vars: Value) {
    let (s, b) = h
        .send(
            "PATCH",
            "/api/v1/apps/{id}/variables",
            &format!("/api/v1/apps/{app}/variables"),
            BOOTSTRAP,
            json!({ "variables": vars }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

async fn variable_value(h: &Harness, app: &str, name: &str) -> Option<String> {
    let (idc, n) = (app.to_string(), name.to_string());
    h.p.db
        .run(move |c| Ok::<_, rusqlite::Error>(trusted_variable(c, &idc, &n)))
        .await
        .unwrap()
}

/// The plaintext of one ordinary variable, whichever way it is stored.
fn trusted_variable(c: &rusqlite::Connection, app: &str, name: &str) -> Option<String> {
    c.query_row(
        "SELECT value FROM app_variables WHERE app_id=?1 AND name=?2",
        rusqlite::params![app, name],
        |r| r.get::<_, Option<String>>(0),
    )
    .ok()
    .flatten()
}

#[tokio::test]
async fn settings_are_opt_in_bounded_and_host_only() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    h.create_app("alpha").await;
    let b = settings(&h, "alpha").await;
    assert_eq!(
        b["settings"],
        json!({"scheduled": false, "interval_minutes": 1440, "pre_activation": false,
               "keep_scheduled": 3, "keep_pre_activation": 1, "keep_manual": 3,
               "scheduled_variables": true, "scheduled_data": true,
               "pre_activation_variables": true, "pre_activation_data": true})
    );
    assert_eq!(b["store"]["initialized"], false);
    assert_eq!(b["store"]["path"], "backups");
    assert_eq!(b["backups"], json!([]));
    assert!(b["status"]["last_outcome"].is_null());

    // Bounds and unknown/empty bodies are refused without storing anything.
    for (body, code) in [
        (json!({}), "bad_request"),
        (json!({"nope": true}), "bad_request"),
        (json!({"interval_minutes": 0}), "validation_failed"),
        (json!({"interval_minutes": 10081}), "validation_failed"),
        (json!({"keep_scheduled": 0}), "validation_failed"),
        (json!({"keep_pre_activation": 101}), "validation_failed"),
        (json!({"keep_manual": 0}), "validation_failed"),
        (json!({"keep_manual": 101}), "validation_failed"),
        (json!({"scheduled_data": "yes"}), "bad_request"),
    ] {
        let (s, e) = patch_settings(&h, "alpha", body).await;
        assert!(
            s == StatusCode::BAD_REQUEST || s == StatusCode::UNPROCESSABLE_ENTITY,
            "{s} {e}"
        );
        assert_eq!(e["error"]["code"], code, "{e}");
    }
    let after = settings(&h, "alpha").await;
    assert_eq!(
        after["settings"], b["settings"],
        "a refused patch stored nothing"
    );

    let (s, b) = patch_settings(
        &h,
        "alpha",
        json!({"scheduled": true, "interval_minutes": 60, "pre_activation": true,
               "keep_scheduled": 2, "keep_pre_activation": 4, "keep_manual": 5,
               "scheduled_variables": false, "pre_activation_data": false}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(
        b["settings"],
        json!({"scheduled": true, "interval_minutes": 60, "pre_activation": true,
               "keep_scheduled": 2, "keep_pre_activation": 4, "keep_manual": 5,
               "scheduled_variables": false, "scheduled_data": true,
               "pre_activation_variables": true, "pre_activation_data": false})
    );
    // Nothing has been attempted yet, so there is no next time to show.
    assert!(b["status"]["next_scheduled_at"].is_null(), "{b}");

    // App keys cannot read, change or restore backups.
    let app_key = h.app_key("alpha").await;
    let (s, _) = h
        .get(
            "/api/v1/apps/{id}/backups",
            "/api/v1/apps/alpha/backups",
            Some(&app_key),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = h
        .send(
            "PATCH",
            "/api/v1/apps/{id}/backups",
            "/api/v1/apps/alpha/backups",
            &app_key,
            json!({"scheduled": true}),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = h
        .send(
            "POST",
            R,
            "/api/v1/apps/alpha/restores",
            &app_key,
            json!({"id": "a".repeat(64), "confirm": true}),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    for (method, path) in [
        ("POST", "/api/v1/apps/alpha/backups".to_string()),
        (
            "GET",
            format!("/api/v1/apps/alpha/backups/{}/download", "a".repeat(64)),
        ),
        (
            "DELETE",
            format!("/api/v1/apps/alpha/backups/{}", "a".repeat(64)),
        ),
    ] {
        let (s, _, _) = bytes(&h, method, &path, &app_key, Some(json!({}))).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{method} {path}");
    }
}

#[tokio::test]
async fn scheduled_backup_publishes_atomically_rotates_and_survives_failure() {
    let h = Harness::new().await;
    let alpha = deployed(&h, "alpha", "1", "alpha-v1").await;
    let beta = deployed(&h, "beta", "1", "beta-v1").await;
    for app in ["alpha", "beta"] {
        let (s, b) = patch_settings(
            &h,
            app,
            json!({"scheduled": true, "interval_minutes": 1, "keep_scheduled": 1}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
    }
    backup_now(&h).await;

    // One archive per app, published under its immutable identity and trigger.
    let alpha_files = archives(&h, "alpha", "scheduled");
    assert_eq!(alpha_files.len(), 1, "{alpha_files:?}");
    assert_eq!(archives(&h, "beta", "scheduled").len(), 1);
    let alpha_zip =
        h.p.backups
            .root
            .join("alpha/scheduled")
            .join(&alpha_files[0]);
    let mode = std::fs::metadata(&alpha_zip).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600, "archives are private");
    let dir_mode = std::fs::metadata(alpha_zip.parent().unwrap())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(dir_mode & 0o777, 0o700, "the archive directory is private");

    // The archive is the app's pair, and never host state or another app.
    let names = zip_names(&alpha_zip);
    for expected in [
        "pb_data/data.db",
        "pb_data/storage/upload.bin",
        "release/manifest.json",
        "backup.json",
    ] {
        assert!(
            names.iter().any(|n| n == expected),
            "{expected} in {names:?}"
        );
    }
    for forbidden in ["platform.db", "beta", "apps/"] {
        assert!(
            !names.iter().any(|n| n.contains(forbidden)),
            "{forbidden} in {names:?}"
        );
    }

    // No incoming files are left behind by a successful publication.
    let strays: Vec<String> = std::fs::read_dir(&h.p.backups.root)
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with(".incoming-"))
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    assert!(strays.is_empty(), "{strays:?}");

    // A second scheduled run rotates the older archive of *that* app only. Beta is
    // switched off first so the second tick cannot add an archive of its own.
    let first = alpha_files[0].clone();
    let (s, b) = patch_settings(&h, "beta", json!({"scheduled": false})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = patch_settings(&h, "alpha", json!({"keep_scheduled": 1})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    h.p.backup_tick(time::OffsetDateTime::now_utc() + time::Duration::minutes(2))
        .await;
    let mut rotated = false;
    for _ in 0..100 {
        let now_files = archives(&h, "alpha", "scheduled");
        if now_files.len() == 1 && now_files[0] != first {
            rotated = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(rotated, "rotation kept exactly the newest archive");
    assert_eq!(
        archives(&h, "beta", "scheduled").len(),
        1,
        "another app's archive was untouched"
    );

    // A failed backup keeps the last good archive and its history row.
    let kept = archives(&h, "alpha", "scheduled")[0].clone();
    let (s, b) = h
        .send(
            "PATCH",
            "/api/v1/host/settings",
            "/api/v1/host/settings",
            BOOTSTRAP,
            json!({"storage_floor_bytes": 1_000_000_000_000u64}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    h.p.backup_tick(time::OffsetDateTime::now_utc() + time::Duration::minutes(10))
        .await;
    let after = settings(&h, "alpha").await;
    assert_eq!(after["status"]["last_outcome"], "failed");
    assert!(
        after["status"]["last_error"]
            .as_str()
            .is_some_and(|e| e.contains("floor")),
        "{after}"
    );
    assert_eq!(
        archives(&h, "alpha", "scheduled"),
        vec![kept],
        "the last good archive was retained"
    );
    assert_eq!(
        after["backups"].as_array().unwrap().len(),
        1,
        "history only lists verified archives"
    );
    // The refusal is recorded for operators.
    let (s, logs) = h
        .get(
            "/api/v1/apps/{id}/logs",
            "/api/v1/apps/alpha/logs?level=warn",
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    assert!(
        logs["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["message"]
                .as_str()
                .is_some_and(|m| m.contains("scheduled backup failed"))),
        "{logs}"
    );

    // The data directory is untouched by the failure.
    let (marker, upload) = read_data(&alpha);
    assert_eq!(marker, "alpha-v1");
    assert_eq!(upload.as_deref(), Some("alpha-v1"));
    let _ = beta;
}

#[tokio::test]
async fn a_busy_app_is_a_logged_skip_with_no_archive() {
    let h = Harness::new().await;
    let _ = deployed(&h, "alpha", "1", "busy").await;
    let (s, b) = patch_settings(&h, "alpha", json!({"scheduled": true})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let route = h.p.route_for_app("alpha").await.expect("the app is routed");
    let guard = route.runtime.op_lock.clone().try_lock_owned().unwrap();
    backup_now(&h).await;
    drop(guard);

    assert!(archives(&h, "alpha", "scheduled").is_empty());
    let after = settings(&h, "alpha").await;
    assert_eq!(after["backups"], json!([]));
    assert!(
        after["status"]["last_outcome"].is_null(),
        "a skip is not a failed attempt and does not move the interval: {after}"
    );
    let (s, logs) = h
        .get(
            "/api/v1/apps/{id}/logs",
            "/api/v1/apps/alpha/logs?level=warn",
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    assert!(
        logs["entries"].as_array().unwrap().iter().any(|e| {
            e["message"]
                .as_str()
                .is_some_and(|m| m.contains("scheduled backup skipped"))
                && e["fields"]["outcome"] == "skipped"
        }),
        "{logs}"
    );
}

#[tokio::test]
async fn a_restore_that_cannot_start_puts_the_whole_pair_back() {
    let h = Harness::new().await;
    let pb_data = deployed(&h, "alpha", "1", "before").await;
    let (s, b) = patch_settings(&h, "alpha", json!({"scheduled": true})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    backup_now(&h).await;
    let backed_up = settings(&h, "alpha").await;
    let id = backed_up["backups"][0]["id"].as_str().unwrap().to_string();
    assert_eq!(backed_up["backups"][0]["release"], "1");

    // Newer writes, then a restore of the backup.
    write_data(&pb_data, "after");
    let (s, b) = h
        .send(
            "POST",
            R,
            "/api/v1/apps/alpha/restores",
            BOOTSTRAP,
            json!({"id": id, "confirm": true}),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    assert_eq!(b["error"]["code"], "restore_failed", "{b}");

    // The previous pair is back: data, release, no staging or saved original.
    let (marker, upload) = read_data(&pb_data);
    assert_eq!(marker, "after", "the original data is restored");
    assert_eq!(upload.as_deref(), Some("after"));
    assert!(!h.p.app_dir("alpha").join(".restore-old").exists());
    let leftover: Vec<String> = std::fs::read_dir(h.p.app_dir("alpha"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".restore-"))
        .collect();
    assert!(leftover.is_empty(), "{leftover:?}");
    let (s, app) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/alpha", Some(BOOTSTRAP))
        .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(app["state"]["active_version"], "1");
    assert_eq!(app["state"]["lifecycle"], "deployed");
    // The app is not left in maintenance and no restore intent survives.
    let (s, active) = h
        .get(
            "/api/v1/apps/{id}/active",
            "/api/v1/apps/alpha/active",
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(active["in_progress"], false, "{active}");
    // The archive and its history row are still there for a later attempt.
    assert_eq!(
        settings(&h, "alpha").await["backups"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn an_interrupted_restore_recovers_the_previous_pair_at_startup() {
    let h = Harness::new().await;
    let pb_data = deployed(&h, "alpha", "1", "original").await;
    let app_dir = h.p.app_dir("alpha");
    // The state an interrupted restore leaves: the original moved aside, staged data in
    // place, the intent recorded and the app in maintenance.
    std::fs::rename(&pb_data, app_dir.join(".restore-old")).unwrap();
    write_data(&pb_data, "staged");
    std::fs::create_dir_all(app_dir.join(".restore-stage-deadbeef")).unwrap();
    std::fs::write(app_dir.join(".restore-stage-deadbeef/pb_data"), b"x").unwrap();
    let (idc, intent) = (
        "alpha".to_string(),
        json!({
            "kind": "restore",
            "attempt_id": "a_interrupted",
            "attempted_version": "1",
            "previous_version": "1",
            "started_at": "2026-01-01T00:00:00Z",
        })
        .to_string(),
    );
    h.p.db
        .run(move |c| {
            c.execute(
                "UPDATE apps SET lifecycle='maintenance', activation_intent=?2 WHERE id=?1",
                rusqlite::params![idc, intent],
            )
        })
        .await
        .unwrap();
    // An incomplete write and an orphan archive are swept too.
    std::fs::create_dir_all(h.p.backups.root.join("alpha/scheduled")).unwrap();
    std::fs::write(h.p.backups.root.join(".incoming-dead.zip"), b"partial").unwrap();
    std::fs::write(
        h.p.backups.root.join("alpha/scheduled/orphan.zip"),
        b"orphan",
    )
    .unwrap();

    h.p.startup_recovery().await.unwrap();

    let (marker, upload) = read_data(&pb_data);
    assert_eq!(marker, "original", "the previous data is back");
    assert_eq!(upload.as_deref(), Some("original"));
    assert!(!app_dir.join(".restore-old").exists());
    assert!(!app_dir.join(".restore-stage-deadbeef").exists());
    assert!(!h.p.backups.root.join(".incoming-dead.zip").exists());
    assert!(!h.p.backups.root.join("alpha/scheduled/orphan.zip").exists());
    let (s, app) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/alpha", Some(BOOTSTRAP))
        .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(app["state"]["lifecycle"], "deployed");
    assert_eq!(app["state"]["active_version"], "1");
}

#[tokio::test]
async fn restore_refuses_bad_confirmations_and_other_apps_archives() {
    let h = Harness::new().await;
    deployed(&h, "alpha", "1", "a").await;
    deployed(&h, "beta", "1", "b").await;
    for app in ["alpha", "beta"] {
        let (s, b) = patch_settings(&h, app, json!({"scheduled": true})).await;
        assert_eq!(s, StatusCode::OK, "{b}");
    }
    backup_now(&h).await;
    let alpha_id = settings(&h, "alpha").await["backups"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();

    for (body, status, code) in [
        (
            json!({"id": "a".repeat(64), "confirm": true}),
            StatusCode::NOT_FOUND,
            "backup_not_found",
        ),
        (
            json!({"id": alpha_id, "confirm": false}),
            StatusCode::BAD_REQUEST,
            "bad_request",
        ),
        (
            json!({"id": "latest", "confirm": true}),
            StatusCode::BAD_REQUEST,
            "bad_request",
        ),
        (
            json!({"id": alpha_id}),
            StatusCode::BAD_REQUEST,
            "bad_request",
        ),
    ] {
        let (s, b) = h
            .send("POST", R, "/api/v1/apps/beta/restores", BOOTSTRAP, body)
            .await;
        assert_eq!(s, status, "{b}");
        assert_eq!(b["error"]["code"], code, "{b}");
    }
    let beta = settings(&h, "beta").await;
    assert_eq!(
        beta["backups"].as_array().unwrap().len(),
        1,
        "refusals changed nothing"
    );
    let (marker, _) = read_data(&h.p.app_dir("beta").join("pb_data"));
    assert_eq!(marker, "b");
}

#[tokio::test]
async fn a_manual_archive_chooses_its_parts_and_can_be_downloaded_and_deleted() {
    let h = Harness::new().await;
    let alpha = deployed(&h, "alpha", "1", "alpha-v1").await;
    deployed(&h, "beta", "1", "beta-v1").await;
    set_variables(
        &h,
        "alpha",
        json!({"ORD": {"value": "ordinary"}, "TOKEN": {"value": "s3cret-value-9", "secret": true}}),
    )
    .await;

    let (s, b) = patch_settings(&h, "alpha", json!({"keep_manual": 10})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    seed_identity(
        &h,
        "alpha",
        Some("pending-rotation-password"),
        Some(r#"{"collections":{"posts":["title"]}}"#),
    )
    .await;

    // Everything: release, configuration, variables, data and the managed identity.
    let (s, full) = create_backup(&h, "alpha", json!({})).await;
    assert_eq!(s, StatusCode::CREATED, "{full}");
    assert_eq!(full["trigger"], "manual");
    assert_eq!(
        (full["variables"].clone(), full["data"].clone()),
        (json!(true), json!(true))
    );
    let id = full["id"].as_str().unwrap().to_string();
    let path =
        h.p.backups
            .root
            .join("alpha/manual")
            .join(format!("{id}.zip"));
    assert!(path.is_file());
    let names = zip_names(&path);
    for expected in [
        "backup.json",
        "variables.json",
        "identity.json",
        "pb_data/data.db",
        "release/manifest.json",
    ] {
        assert!(
            names.iter().any(|n| n == expected),
            "{expected} in {names:?}"
        );
    }
    let vars = zip_text(&path, "variables.json").unwrap();
    assert!(
        vars.contains("s3cret-value-9"),
        "the variables part carries secrets exactly, inside the ZIP"
    );
    assert!(
        vars.contains("ordinary") && !vars.contains("PLATFORM_"),
        "{vars}"
    );
    let meta: Value = serde_json::from_str(&zip_text(&path, "backup.json").unwrap()).unwrap();
    assert_eq!(meta["variables"], true);
    assert_eq!(meta["data"], true);
    assert_eq!(meta["platform_settings"]["PLATFORM_MODE"], "disabled");
    assert_eq!(meta["format_version"], 2);
    assert_eq!(
        meta["backup_settings"]["keep_manual"], 10,
        "backup settings travel"
    );
    // The identity is carried exactly: credential, pending rotation, settings key, policy.
    let identity: Value = serde_json::from_str(&zip_text(&path, "identity.json").unwrap()).unwrap();
    assert_eq!(identity["identity"]["password"], "native-password-1");
    assert_eq!(identity["identity"]["next"], "pending-rotation-password");
    assert_eq!(
        identity["identity"]["settings_key"],
        "0123456789abcdef0123456789abcdef"
    );
    assert_eq!(identity["policy"]["collections"]["posts"][0], "title");
    // The data files are the live files, byte for byte.
    let live = tree_hashes(&alpha);
    for (name, digest) in &live {
        assert_eq!(
            meta["files"][format!("pb_data/{name}")].as_str(),
            Some(digest.as_str()),
            "{name}"
        );
    }
    // Nothing of the host is in it.
    let everything = names.join("\n") + &vars + &meta.to_string() + &identity.to_string();
    for host_only in [
        "platform.db",
        "encryption.key",
        "bootstrap",
        "host_settings",
    ] {
        assert!(!everything.contains(host_only), "{host_only}");
    }

    // Each lens is independent; the release and settings are always there.
    let (s, no_vars) = create_backup(&h, "alpha", json!({"variables": false})).await;
    assert_eq!(s, StatusCode::CREATED, "{no_vars}");
    let p2 =
        h.p.backups
            .root
            .join("alpha/manual")
            .join(format!("{}.zip", no_vars["id"].as_str().unwrap()));
    assert!(zip_text(&p2, "variables.json").is_none());
    assert!(
        zip_text(&p2, "identity.json").is_some(),
        "the identity belongs to the data"
    );
    assert!(!zip_text(&p2, "backup.json").unwrap().contains("s3cret"));
    assert!(zip_names(&p2).iter().any(|n| n == "pb_data/data.db"));

    let (s, no_data) = create_backup(&h, "alpha", json!({"data": false})).await;
    assert_eq!(s, StatusCode::CREATED, "{no_data}");
    let p3 =
        h.p.backups
            .root
            .join("alpha/manual")
            .join(format!("{}.zip", no_data["id"].as_str().unwrap()));
    assert!(
        zip_names(&p3).iter().all(|n| !n.starts_with("pb_data")),
        "{:?}",
        zip_names(&p3)
    );
    assert!(zip_text(&p3, "variables.json").is_some());
    assert!(
        zip_text(&p3, "identity.json").is_none(),
        "no data, no identity, however many variables"
    );
    assert_eq!(no_data["data"], false);

    let (s, bare) = create_backup(&h, "alpha", json!({"variables": false, "data": false})).await;
    assert_eq!(s, StatusCode::CREATED, "{bare}");
    let p4 =
        h.p.backups
            .root
            .join("alpha/manual")
            .join(format!("{}.zip", bare["id"].as_str().unwrap()));
    let mut bare_names = zip_names(&p4);
    bare_names.retain(|n| !n.starts_with("release"));
    assert_eq!(bare_names, vec!["backup.json".to_string()]);

    // An unknown field is refused and takes no archive.
    let (s, e) = create_backup(&h, "alpha", json!({"passphrase": "x"})).await;
    assert!(
        s == StatusCode::BAD_REQUEST || s == StatusCode::UNPROCESSABLE_ENTITY,
        "{s} {e}"
    );

    // The live app was untouched by every capture.
    let (marker, upload) = read_data(&alpha);
    assert_eq!(
        (marker.as_str(), upload.as_deref()),
        ("alpha-v1", Some("alpha-v1"))
    );

    // The history lists the lenses of each archive.
    let listed = settings(&h, "alpha").await;
    let rows = listed["backups"].as_array().unwrap();
    assert_eq!(rows.len(), 4, "{listed}");
    assert!(rows.iter().all(|r| r["trigger"] == "manual"));

    // Download: exactly the stored bytes, host only, this app's archives only.
    let dl = format!("/api/v1/apps/alpha/backups/{id}/download");
    let (s, headers, body) = bytes(&h, "GET", &dl, BOOTSTRAP, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(body, std::fs::read(&path).unwrap());
    assert_eq!(headers["content-type"], "application/zip");
    assert!(
        headers["content-disposition"]
            .to_str()
            .unwrap()
            .starts_with("attachment;")
    );
    let (s, _, _) = bytes(
        &h,
        "GET",
        &format!("/api/v1/apps/beta/backups/{id}/download"),
        BOOTSTRAP,
        None,
    )
    .await;
    assert_eq!(
        s,
        StatusCode::NOT_FOUND,
        "another app's archive is not downloadable here"
    );
    let (s, _, _) = bytes(
        &h,
        "GET",
        "/api/v1/apps/alpha/backups/latest/download",
        BOOTSTRAP,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // Delete: the row and the file go, once.
    let del = format!("/api/v1/apps/alpha/backups/{id}");
    let (s, _, _) = bytes(&h, "DELETE", &del, BOOTSTRAP, None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert!(!path.exists());
    assert_eq!(
        settings(&h, "alpha").await["backups"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    let (s, _, _) = bytes(&h, "DELETE", &del, BOOTSTRAP, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _, _) = bytes(&h, "GET", &format!("{del}/download"), BOOTSTRAP, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn manual_archives_rotate_by_their_own_count_and_refuse_an_unusable_app() {
    let h = Harness::new().await;
    deployed(&h, "alpha", "1", "a").await;
    let (s, b) = patch_settings(&h, "alpha", json!({"keep_manual": 1})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, first) = create_backup(&h, "alpha", json!({"data": false})).await;
    assert_eq!(s, StatusCode::CREATED, "{first}");
    let (s, second) = create_backup(&h, "alpha", json!({"data": false})).await;
    assert_eq!(s, StatusCode::CREATED, "{second}");
    let mut kept = Vec::new();
    for _ in 0..100 {
        kept = archives(&h, "alpha", "manual");
        if kept.len() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        kept,
        vec![format!("{}.zip", second["id"].as_str().unwrap())]
    );

    // A busy app is a 409 and no archive; nothing is queued.
    let route = h.p.route_for_app("alpha").await.expect("routed");
    let guard = route.runtime.op_lock.clone().try_lock_owned().unwrap();
    let (s, e) = create_backup(&h, "alpha", json!({})).await;
    drop(guard);
    assert_eq!(s, StatusCode::CONFLICT, "{e}");
    assert_eq!(e["error"]["code"], "operation_in_progress");
    assert_eq!(archives(&h, "alpha", "manual").len(), 1);

    // An app with no active release has nothing to back up.
    h.set_base_domain("example.test").await;
    h.create_app("empty").await;
    let (s, e) = create_backup(&h, "empty", json!({})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{e}");
    assert_eq!(e["error"]["code"], "app_undeployed");
    let (s, _) = create_backup(&h, "nope", json!({})).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn automatic_triggers_follow_their_own_lens_settings() {
    let h = Harness::new().await;
    deployed(&h, "alpha", "1", "a").await;
    set_variables(&h, "alpha", json!({"ORD": {"value": "ordinary"}})).await;
    let (s, b) = patch_settings(
        &h,
        "alpha",
        json!({"scheduled": true, "scheduled_data": false}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    backup_now(&h).await;
    let files = archives(&h, "alpha", "scheduled");
    assert_eq!(files.len(), 1, "{files:?}");
    let path = h.p.backups.root.join("alpha/scheduled").join(&files[0]);
    assert!(
        zip_text(&path, "variables.json").is_some(),
        "variables default on"
    );
    assert!(
        zip_names(&path).iter().all(|n| !n.starts_with("pb_data")),
        "data switched off"
    );
    let row = &settings(&h, "alpha").await["backups"][0];
    assert_eq!(
        (row["variables"].clone(), row["data"].clone()),
        (json!(true), json!(false))
    );
}

#[tokio::test]
async fn restore_takes_only_the_parts_asked_for_and_puts_variables_back_on_failure() {
    let h = Harness::new().await;
    let pb_data = deployed(&h, "alpha", "1", "before").await;
    set_variables(&h, "alpha", json!({"ORD": {"value": "at-backup"}})).await;
    let (s, bare) = create_backup(&h, "alpha", json!({"data": false})).await;
    assert_eq!(s, StatusCode::CREATED, "{bare}");
    let id = bare["id"].as_str().unwrap().to_string();

    // Asking for a part the archive lacks is refused before anything moves.
    let (s, e) = h
        .send(
            "POST",
            R,
            "/api/v1/apps/alpha/restores",
            BOOTSTRAP,
            json!({"id": id, "confirm": true, "data": true}),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{e}");

    // Newer writes, then a variables-only restore. The harness has no launcher, so the
    // restored pair cannot start and the whole thing is rolled back, variables included.
    set_variables(
        &h,
        "alpha",
        json!({"ORD": {"value": "newer"}, "EXTRA": {"value": "x"}}),
    )
    .await;
    write_data(&pb_data, "after");
    let (s, e) = h
        .send(
            "POST",
            R,
            "/api/v1/apps/alpha/restores",
            BOOTSTRAP,
            json!({"id": id, "confirm": true}),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
    assert_eq!(e["error"]["code"], "restore_failed");
    assert_eq!(
        variable_value(&h, "alpha", "ORD").await.as_deref(),
        Some("newer")
    );
    assert_eq!(
        variable_value(&h, "alpha", "EXTRA").await.as_deref(),
        Some("x")
    );
    let (marker, _) = read_data(&pb_data);
    assert_eq!(
        marker, "after",
        "no data lens, so the data was never in play"
    );
    assert!(!h.p.app_dir("alpha").join(".restore-old").exists());
    assert_eq!(
        settings(&h, "alpha").await["backups"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

/// What a restore can change in the platform DB, as one comparable value.
async fn app_state(h: &Harness, app: &str) -> Value {
    let idc = app.to_string();
    let state =
        h.p.db
            .run(move |c| platform_gateway::db::capture_app_state(c, &idc))
            .await
            .unwrap();
    let mut value = serde_json::to_value(state).unwrap();
    // The attempt status belongs to the backup's own bookkeeping, not to the restore.
    for field in ["last_attempt_at", "last_outcome", "last_error"] {
        value["backup_settings"]
            .as_object_mut()
            .unwrap()
            .remove(field);
    }
    value
}

async fn restore_state_rows(h: &Harness) -> i64 {
    h.p.db
        .run(|c| c.query_row("SELECT count(*) FROM app_restore_state", [], |r| r.get(0)))
        .await
        .unwrap()
}

fn staging(h: &Harness, app: &str) -> Vec<String> {
    std::fs::read_dir(h.p.app_dir(app).join("tmp"))
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.starts_with("staging-"))
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn nothing_is_sanitised_or_provisioned_and_a_failed_restore_puts_every_component_back() {
    let h = Harness::new().await;
    let pb_data = deployed(&h, "alpha", "1", "alpha-v1").await;
    set_variables(
        &h,
        "alpha",
        json!({"ORD": {"value": "at-backup"}, "TOKEN": {"value": "s3cret-at-backup", "secret": true},
               "PLATFORM_EGRESS": {"value": "on"}}),
    )
    .await;
    let (s, b) = patch_settings(
        &h,
        "alpha",
        json!({"keep_manual": 7, "scheduled_data": false}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    seed_identity(&h, "alpha", Some("pending"), None).await;
    let captured_data = tree_hashes(&pb_data);
    let captured_state = app_state(&h, "alpha").await;
    h.prov.managed.lock().unwrap().clear();

    // Capture runs no provisioning at all and leaves no staged copy of the data.
    let (s, full) = create_backup(&h, "alpha", json!({})).await;
    assert_eq!(s, StatusCode::CREATED, "{full}");
    assert!(
        h.prov.managed.lock().unwrap().is_empty(),
        "{:?}",
        h.prov.managed.lock().unwrap()
    );
    assert!(staging(&h, "alpha").is_empty());
    assert_eq!(
        tree_hashes(&pb_data),
        captured_data,
        "the live data is untouched"
    );
    let id = full["id"].as_str().unwrap().to_string();
    let path =
        h.p.backups
            .root
            .join("alpha/manual")
            .join(format!("{id}.zip"));
    // The archive's files are the live files, byte for byte (SHA-256).
    let mut z = open_zip(&path);
    for (name, digest) in &captured_data {
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(
            &mut z.by_name(&format!("pb_data/{name}")).unwrap(),
            &mut bytes,
        )
        .unwrap();
        assert_eq!(&sha256(&bytes), digest, "{name}");
    }

    // Every Data/Variables combination: the restore cannot start a worker in this harness,
    // so each is rolled back, and every platform component must be exactly as it was.
    for (variables, data) in [(true, true), (true, false), (false, true), (false, false)] {
        set_variables(
            &h,
            "alpha",
            json!({"ORD": {"value": "newer"}, "EXTRA": {"value": "x"},
                   "PLATFORM_EGRESS": {"value": "off"}}),
        )
        .await;
        let (s, b) = patch_settings(&h, "alpha", json!({"keep_manual": 2})).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        seed_identity(&h, "alpha", None, Some(r#"{"collections":{"c":["f"]}}"#)).await;
        write_data(&pb_data, "after");
        let (data_before, state_before) = (tree_hashes(&pb_data), app_state(&h, "alpha").await);
        assert_ne!(state_before, captured_state);
        h.prov.managed.lock().unwrap().clear();
        let (s, e) = h
            .send(
                "POST",
                R,
                "/api/v1/apps/alpha/restores",
                BOOTSTRAP,
                json!({"id": id, "confirm": true, "variables": variables, "data": data}),
            )
            .await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
        assert_eq!(e["error"]["code"], "restore_failed");
        assert_eq!(
            tree_hashes(&pb_data),
            data_before,
            "data {variables} {data}"
        );
        assert_eq!(
            app_state(&h, "alpha").await,
            state_before,
            "state {variables} {data}"
        );
        assert!(
            h.prov.managed.lock().unwrap().is_empty(),
            "restore provisions nothing"
        );
        assert_eq!(
            restore_state_rows(&h).await,
            0,
            "no saved state outlives the restore"
        );
        assert!(!h.p.app_dir("alpha").join(".restore-old").exists());
    }

    // A restore that cannot be applied (a hostile destination override) moves nothing.
    let state_before = app_state(&h, "alpha").await;
    let (s, e) = h
        .send(
            "POST",
            R,
            "/api/v1/apps/alpha/restores",
            BOOTSTRAP,
            json!({"id": id, "confirm": true, "security": {"egress": "maybe"}}),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
    assert_eq!(app_state(&h, "alpha").await, state_before);
    assert_eq!(
        tree_hashes(&pb_data)["storage/upload.bin"],
        sha256(b"after")
    );
}

#[tokio::test]
async fn an_interrupted_restore_puts_the_database_state_back_with_the_data() {
    let h = Harness::new().await;
    let pb_data = deployed(&h, "alpha", "1", "original").await;
    set_variables(&h, "alpha", json!({"ORD": {"value": "original"}})).await;
    seed_identity(&h, "alpha", None, None).await;
    let before = app_state(&h, "alpha").await;
    let previous = {
        let idc = "alpha".to_string();
        h.p.db
            .run(move |c| platform_gateway::db::capture_app_state(c, &idc))
            .await
            .unwrap()
    };
    // What a restore got as far as doing: new data in place, the original aside, the new
    // variables, configuration and identity written, the previous ones saved, intent recorded.
    let app_dir = h.p.app_dir("alpha");
    std::fs::rename(&pb_data, app_dir.join(".restore-old")).unwrap();
    write_data(&pb_data, "staged");
    set_variables(
        &h,
        "alpha",
        json!({"ORD": {"value": "restored"}, "NEW": {"value": "n"}}),
    )
    .await;
    seed_identity(
        &h,
        "alpha",
        Some("other"),
        Some(r#"{"collections":{"c":["f"]}}"#),
    )
    .await;
    let idc = "alpha".to_string();
    let intent = json!({"kind": "restore", "attempt_id": "a_x", "attempted_version": "1",
        "previous_version": "1", "started_at": "2026-01-01T00:00:00Z"})
    .to_string();
    h.p.db
        .run(move |c| -> rusqlite::Result<()> {
            let tx = c.transaction()?;
            platform_gateway::db::save_restore_state(&tx, &idc, &previous)?;
            tx.execute(
                "UPDATE apps SET lifecycle='maintenance', activation_intent=?2 WHERE id=?1",
                rusqlite::params![idc, intent],
            )?;
            tx.commit()
        })
        .await
        .unwrap();
    assert_ne!(app_state(&h, "alpha").await, before);
    // A saved state whose restore committed (no intent) is dropped, not applied.
    h.set_base_domain("example.test").await;
    h.create_app("beta").await;
    h.p.db
        .run(|c| {
            c.execute(
                "INSERT INTO app_restore_state(app_id,state,created_at) VALUES('beta','{}','x')",
                [],
            )
        })
        .await
        .unwrap();

    h.p.startup_recovery().await.unwrap();

    assert_eq!(read_data(&pb_data).0, "original");
    assert_eq!(
        app_state(&h, "alpha").await,
        before,
        "variables, configuration, identity"
    );
    assert_eq!(restore_state_rows(&h).await, 0);
}

#[tokio::test]
async fn tampered_truncated_or_foreign_archives_never_restore() {
    let h = Harness::new().await;
    let pb_data = deployed(&h, "alpha", "1", "alpha-v1").await;
    set_variables(
        &h,
        "alpha",
        json!({"TOKEN": {"value": "s3cret-value-9", "secret": true}}),
    )
    .await;
    let (s, full) = create_backup(&h, "alpha", json!({})).await;
    assert_eq!(s, StatusCode::CREATED, "{full}");
    let id = full["id"].as_str().unwrap().to_string();
    let path =
        h.p.backups
            .root
            .join("alpha/manual")
            .join(format!("{id}.zip"));
    let good = std::fs::read(&path).unwrap();
    let (data_before, state_before) = (tree_hashes(&pb_data), app_state(&h, "alpha").await);

    let mut flipped = good.clone();
    let at = flipped.len() / 2;
    flipped[at] ^= 0x01;
    let mut header = good.clone();
    header[0] ^= 1;
    for (what, bytes) in [
        ("a flipped byte", flipped),
        ("a damaged header", header),
        ("a truncated file", good[..good.len() - 40].to_vec()),
        ("an empty file", Vec::new()),
    ] {
        std::fs::write(&path, &bytes).unwrap();
        let (s, e) = h
            .send(
                "POST",
                R,
                "/api/v1/apps/alpha/restores",
                BOOTSTRAP,
                json!({"id": id, "confirm": true}),
            )
            .await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{what}: {e}");
        assert_eq!(e["error"]["code"], "restore_failed", "{what}");
        assert_eq!(tree_hashes(&pb_data), data_before, "{what}");
        assert_eq!(app_state(&h, "alpha").await, state_before, "{what}");
        assert!(
            !h.p.app_dir("alpha").join(".restore-old").exists(),
            "{what}"
        );
        let left: Vec<_> = std::fs::read_dir(h.p.app_dir("alpha"))
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(".restore-"))
            .collect();
        assert!(left.is_empty());
    }
}
#[tokio::test]
async fn failed_capture_leaves_only_private_finished_archives() {
    let h = Harness::new().await;
    let pb_data = deployed(&h, "alpha", "1", "alpha-v1").await;
    set_variables(
        &h,
        "alpha",
        json!({"TOKEN": {"value": "s3cret-value-9", "secret": true}}),
    )
    .await;
    // A link in the data makes the capture fail half way.
    let link = pb_data.join("storage/link");
    std::os::unix::fs::symlink("/etc/hostname", &link).unwrap();
    let (s, e) = create_backup(&h, "alpha", json!({})).await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE, "{e}");
    std::fs::remove_file(&link).unwrap();
    let (s, _) = create_backup(&h, "alpha", json!({})).await;
    assert_eq!(s, StatusCode::CREATED);
    fn walk(dir: &Path, found: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            if e.path().is_dir() {
                walk(&e.path(), found);
            } else {
                found.push(e.path());
            }
        }
    }
    let mut files = Vec::new();
    walk(&h.p.backups.root, &mut files);
    assert_eq!(files.len(), 1, "{files:?}: the failed capture left nothing");
    for f in files {
        open_zip(&f);
        assert_eq!(
            std::fs::metadata(&f).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

async fn stored_release(h: &Harness, app: &str, version: &str) -> Option<String> {
    let (idc, v) = (app.to_string(), version.to_string());
    h.p.db
        .run(move |c| platform_gateway::db::get_release(c, &idc, &v))
        .await
        .unwrap()
        .map(|r| r.content_hash)
}

async fn delete_release_row(h: &Harness, app: &str, version: &str) {
    let (idc, v) = (app.to_string(), version.to_string());
    h.p.db
        .run(move |c| {
            c.execute(
                "DELETE FROM releases WHERE app_id=?1 AND version=?2",
                rusqlite::params![idc, v],
            )
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_restore_rebuilds_a_release_whose_row_and_tree_are_gone() {
    let h = Harness::new().await;
    let pb_data = deployed(&h, "alpha", "1", "before").await;
    let (s, b) = patch_settings(&h, "alpha", json!({"scheduled": true})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    backup_now(&h).await;
    let history = settings(&h, "alpha").await;
    let id = history["backups"][0]["id"].as_str().unwrap().to_string();

    // The stored copy is lost: the release row and its tree are both gone.
    let release_dir = h.p.app_dir("alpha").join("releases/1");
    let expected = tree_hashes(&release_dir);
    let hash = stored_release(&h, "alpha", "1").await.unwrap();
    delete_release_row(&h, "alpha", "1").await;
    platform_gateway::release::remove_tree(&release_dir).unwrap();
    assert!(!release_dir.exists());
    assert_eq!(stored_release(&h, "alpha", "1").await, None);

    write_data(&pb_data, "after");
    let (s, b) = h
        .send(
            "POST",
            R,
            "/api/v1/apps/alpha/restores",
            BOOTSTRAP,
            json!({"id": id, "confirm": true}),
        )
        .await;
    // This harness has no launcher, so the restored pair cannot pass readiness. D81's point is
    // that the archive's release was rebuilt and published instead of the restore being refused.
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    assert_eq!(b["error"]["code"], "restore_failed", "{b}");
    // The release the app must keep running came back, tree and row together.
    assert_eq!(tree_hashes(&release_dir), expected, "the rebuilt tree");
    assert_eq!(stored_release(&h, "alpha", "1").await, Some(hash));
    for dir in ["pb_hooks", "pb_migrations", "pb_public"] {
        assert!(release_dir.join(dir).is_dir(), "{dir}");
    }
    // The restore itself rolled back: the live data is the app's own, not the archive's.
    let (marker, upload) = read_data(&pb_data);
    assert_eq!(
        (marker.as_str(), upload.as_deref()),
        ("after", Some("after"))
    );
    let left: Vec<_> = std::fs::read_dir(h.p.app_dir("alpha"))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(".restore-"))
        .collect();
    assert!(left.is_empty(), "no staging or saved original is left");
}

#[tokio::test]
async fn a_restore_replaces_a_damaged_release_with_the_archives_copy() {
    let h = Harness::new().await;
    let pb_data = deployed(&h, "alpha", "1", "before").await;
    let (s, b) = patch_settings(&h, "alpha", json!({"scheduled": true})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    backup_now(&h).await;
    let history = settings(&h, "alpha").await;
    let id = history["backups"][0]["id"].as_str().unwrap().to_string();

    // The stored tree no longer matches its row: a damaged file in a published release.
    let release_dir = h.p.app_dir("alpha").join("releases/1");
    let expected = tree_hashes(&release_dir);
    let hash = stored_release(&h, "alpha", "1").await.unwrap();
    let damaged = release_dir.join("pb_public/index.html");
    std::fs::set_permissions(&damaged, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::fs::write(&damaged, b"damaged").unwrap();
    assert_ne!(tree_hashes(&release_dir), expected);

    let (s, b) = h
        .send(
            "POST",
            R,
            "/api/v1/apps/alpha/restores",
            BOOTSTRAP,
            json!({"id": id, "confirm": true}),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    assert_eq!(b["error"]["code"], "restore_failed", "{b}");
    // The archive's copy replaced the damaged one and the row was not rewritten.
    assert_eq!(tree_hashes(&release_dir), expected, "the repaired tree");
    assert_eq!(stored_release(&h, "alpha", "1").await, Some(hash));
    assert_eq!(
        std::fs::read_to_string(release_dir.join("pb_public/index.html")).unwrap(),
        "hello"
    );
    let (marker, _) = read_data(&pb_data);
    assert_eq!(marker, "before", "the data rollback still happened");
}
