//! D59 local backups: opt-in settings, an atomically published archive, count rotation
//! per app and trigger, safe skips, and the staged restore with rollback and interruption
//! recovery. The launcher does not exist in this harness, so a restore can validate and
//! swap but cannot pass readiness; the container e2e suite covers the successful path with
//! real PocketBase.

mod common;
use axum::http::StatusCode;
use common::*;
use serde_json::{Value, json};
use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};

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

fn zip_names(path: &Path) -> Vec<String> {
    let f = std::fs::File::open(path).unwrap();
    let mut z = zip::ZipArchive::new(f).unwrap();
    (0..z.len())
        .map(|i| z.by_index(i).unwrap().name().unwrap().to_string())
        .collect()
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
               "keep_scheduled": 3, "keep_pre_activation": 1})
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
               "keep_scheduled": 2, "keep_pre_activation": 4}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(
        b["settings"],
        json!({"scheduled": true, "interval_minutes": 60, "pre_activation": true,
               "keep_scheduled": 2, "keep_pre_activation": 4})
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
