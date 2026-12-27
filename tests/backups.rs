//! D59/D80/D83 local backups: host-level schedules and deploy policy, an atomically published
//! archive, count rotation per app and schedule, safe skips, lossless capture of data, variables, configuration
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
    let zip = release_zip(
        version,
        "",
        &[
            ("pb_public/index.html", b"hello"),
            ("source/src/app.ts", b"src"),
        ],
    );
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

/// The app's backup view: history plus the automatic policies that apply to it.
async fn view(h: &Harness, app: &str) -> Value {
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

const SCHEDULES: &str = "/api/v1/backup-schedules";

async fn host(h: &Harness, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
    // The contract template of a schedule path: the id segment is a parameter.
    let template = path
        .split('/')
        .map(|p| {
            if p.starts_with("bs_") {
                "{schedule}"
            } else {
                p
            }
        })
        .collect::<Vec<_>>()
        .join("/");
    h.send(method, &template, path, BOOTSTRAP, body).await
}

async fn add_schedule(h: &Harness, body: Value) -> Value {
    let (s, b) = host(h, "POST", SCHEDULES, body).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    b
}

async fn run_schedule(h: &Harness, id: &str) -> Value {
    let (s, b) = host(h, "POST", &format!("{SCHEDULES}/{id}/run"), json!({})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    b
}

/// Take a scheduled backup of every app: run the host's all-apps schedule (made on demand).
async fn backup_now(h: &Harness) {
    let (_, list) = host(h, "GET", SCHEDULES, json!(null)).await;
    let id = match list["schedules"].as_array().and_then(|a| a.first()) {
        Some(s) => s["id"].as_str().unwrap().to_string(),
        None => add_schedule(h, json!({"name": "all apps", "cron": "0 3 * * *"})).await["id"]
            .as_str()
            .unwrap()
            .to_string(),
    };
    run_schedule(h, &id).await;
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

async fn all_grants_key(h: &Harness, apps: &[&str]) -> String {
    let scoped: Vec<Value> = apps
        .iter()
        .map(|a| json!({"app": a, "permissions": {"deploy":true,"upload_releases":true,"data_access":true}}))
        .collect();
    let (s, b) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": "admin agent", "scope": {"type": "apps", "apps": scoped}}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    b["token"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn policy_defaults_validation_and_host_only_configuration() {
    let h = Harness::new().await;
    h.set_base_domain("example.test").await;
    h.create_app("alpha").await;
    h.create_app("beta").await;

    let path = "/api/v1/backup-destination";
    assert_eq!(
        host(&h, "GET", path, json!(null)).await.1,
        json!({"storage":"local_zip","configured":false})
    );
    // Removed options are unknown fields for either destination.
    for storage in ["local_zip", "remote_restic"] {
        let (status, err) = host(
            &h,
            "PATCH",
            path,
            json!({"storage":storage,"fast_deploy":true}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{err}");
    }
    for invalid in [
        json!({"storage":"local_restic"}),
        json!({"storage":"remote_restic"}),
        json!({"storage":"remote_restic","repository_url":"file:///data","repository_password":"private"}),
        json!({"storage":"remote_restic","repository_url":"https://user:private@example.test","repository_password":"private"}),
        json!({"storage":"remote_restic","repository_url":"https://example.test","repository_password":"private","username":"user"}),
    ] {
        let (status, err) = host(&h, "PATCH", path, invalid).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(!err.to_string().contains("private"));
    }
    // Deploy policy defaults: on, every app, three kept. No schedule exists.
    let (s, d) = host(&h, "GET", "/api/v1/backup-deploy", json!(null)).await;
    assert_eq!(s, StatusCode::OK, "{d}");
    assert_eq!(
        d,
        json!({"enabled": true, "selection": "all", "apps": [], "keep": 3})
    );
    let (_, list) = host(&h, "GET", SCHEDULES, json!(null)).await;
    assert_eq!(list["schedules"], json!([]));
    assert!(list["timezone"].is_string(), "{list}");

    // Bounds, unknown fields and an empty selection are refused without storing anything.
    for (body, code) in [
        (json!({"cron": "0 3 * * *"}), "validation_failed"),
        (json!({"name": "x"}), "validation_failed"),
        (
            json!({"name": "x", "cron": "61 * * * *"}),
            "validation_failed",
        ),
        (json!({"name": "x", "cron": "* * *"}), "validation_failed"),
        (
            json!({"name": "x", "cron": "@daily", "keep": 0}),
            "validation_failed",
        ),
        (
            json!({"name": "x", "cron": "@daily", "keep": 101}),
            "validation_failed",
        ),
        (json!({"name": " ", "cron": "@daily"}), "validation_failed"),
        (
            json!({"name": "x", "cron": "@daily", "selection": "include"}),
            "validation_failed",
        ),
        (
            json!({"name": "x", "cron": "@daily", "selection": "some"}),
            "validation_failed",
        ),
        (
            json!({"name": "x", "cron": "@daily", "apps": ["Bad_Id"], "selection": "exclude"}),
            "validation_failed",
        ),
        (
            json!({"name": "x", "cron": "@daily", "interval_minutes": 5}),
            "bad_request",
        ),
        (
            json!({"name": "x", "cron": "@daily", "data": "yes"}),
            "bad_request",
        ),
    ] {
        let (s, e) = host(&h, "POST", SCHEDULES, body).await;
        assert!(
            s == StatusCode::BAD_REQUEST || s == StatusCode::UNPROCESSABLE_ENTITY,
            "{s} {e}"
        );
        assert_eq!(e["error"]["code"], code, "{e}");
    }
    let (s, e) = host(&h, "PATCH", "/api/v1/backup-deploy", json!({"keep": 0})).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
    assert_eq!(
        host(&h, "GET", SCHEDULES, json!(null)).await.1["schedules"],
        json!([])
    );

    // The editor's preview uses the scheduler's own engine.
    let (s, p) = h
        .get(
            "/api/v1/backup-schedules/preview",
            "/api/v1/backup-schedules/preview?cron=0%203%20*%20*%20*",
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{p}");
    assert_eq!(p["next_runs"].as_array().unwrap().len(), 3, "{p}");
    let (s, e) = h
        .get(
            "/api/v1/backup-schedules/preview",
            "/api/v1/backup-schedules/preview?cron=nope",
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{e}");

    // A schedule starts with both contents on, enabled, and a next run in the future.
    let s1 = add_schedule(
        &h,
        json!({"name": "  nightly ", "cron": "0 3  * * *", "keep": 2}),
    )
    .await;
    assert_eq!(s1["name"], "nightly");
    assert_eq!(s1["cron"], "0 3 * * *");
    assert_eq!(
        (
            s1["variables"].clone(),
            s1["data"].clone(),
            s1["enabled"].clone(),
            s1["selection"].clone()
        ),
        (json!(true), json!(true), json!(true), json!("all"))
    );
    assert!(
        s1["next_run_at"].is_string() && s1["last_run_at"].is_null(),
        "{s1}"
    );

    // Edit, disable (no next run) and delete.
    let path = format!("{SCHEDULES}/{}", s1["id"].as_str().unwrap());
    let (s, e) = host(
        &h,
        "PATCH",
        &path,
        json!({"selection": "exclude", "apps": ["beta"], "enabled": false, "keep": 5, "data": false}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{e}");
    assert_eq!(
        (
            e["selection"].clone(),
            e["apps"].clone(),
            e["keep"].clone(),
            e["data"].clone()
        ),
        (json!("exclude"), json!(["beta"]), json!(5), json!(false))
    );
    assert!(
        e["next_run_at"].is_null(),
        "a disabled schedule has no next run: {e}"
    );
    let (s, d) = host(
        &h,
        "PATCH",
        "/api/v1/backup-deploy",
        json!({"selection": "include", "apps": ["alpha"], "keep": 7}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{d}");
    assert_eq!(
        (
            d["selection"].clone(),
            d["keep"].clone(),
            d["enabled"].clone()
        ),
        (json!("include"), json!(7), json!(true))
    );
    let (s, _) = host(&h, "DELETE", &path, json!(null)).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, e) = host(&h, "PATCH", &path, json!({"keep": 1})).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{e}");
    assert_eq!(e["error"]["code"], "schedule_not_found");
}

#[tokio::test]
async fn only_hosts_see_applicable_policies_and_manage_app_backups() {
    let h = Harness::new().await;
    deployed(&h, "alpha", "1", "a").await;
    deployed(&h, "beta", "1", "b").await;
    let all = add_schedule(&h, json!({"name": "everything", "cron": "@daily"})).await;
    let only_beta = add_schedule(
        &h,
        json!({"name": "beta only", "cron": "@hourly", "selection": "include", "apps": ["beta"]}),
    )
    .await;
    let (s, _) = host(
        &h,
        "PATCH",
        "/api/v1/backup-deploy",
        json!({"selection": "exclude", "apps": ["alpha"]}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);

    // Only the host can view applicable backup policies.
    let deploy_only = h.app_key("alpha").await;
    let (s, _) = h
        .get(
            "/api/v1/apps/{id}/backups",
            "/api/v1/apps/alpha/backups",
            Some(&deploy_only),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let key = all_grants_key(&h, &["alpha"]).await;
    let (s, v) = h
        .get(
            "/api/v1/apps/{id}/backups",
            "/api/v1/apps/alpha/backups",
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let names: Vec<&str> = v["policies"]["schedules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["everything"], "{v}");
    assert!(v["policies"]["schedules"][0].get("apps").is_none(), "{v}");
    assert_eq!(
        v["policies"]["deploy"],
        json!({"enabled": false, "keep": 3})
    );
    let (s, _) = h
        .get(
            "/api/v1/apps/{id}/backups",
            "/api/v1/apps/beta/backups",
            Some(&key),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "backups are host only");
    for (method, template, path, body) in [
        (
            "GET",
            "/api/v1/backups",
            "/api/v1/backups".to_string(),
            json!(null),
        ),
        (
            "GET",
            "/api/v1/backup-schedules",
            SCHEDULES.to_string(),
            json!(null),
        ),
        (
            "POST",
            "/api/v1/backup-schedules",
            SCHEDULES.to_string(),
            json!({"name": "x", "cron": "@daily"}),
        ),
        (
            "PATCH",
            "/api/v1/backup-schedules/{schedule}",
            format!("{SCHEDULES}/{}", all["id"].as_str().unwrap()),
            json!({"keep": 1}),
        ),
        (
            "DELETE",
            "/api/v1/backup-schedules/{schedule}",
            format!("{SCHEDULES}/{}", only_beta["id"].as_str().unwrap()),
            json!(null),
        ),
        (
            "POST",
            "/api/v1/backup-schedules/{schedule}/run",
            format!("{SCHEDULES}/{}/run", all["id"].as_str().unwrap()),
            json!({}),
        ),
        (
            "GET",
            "/api/v1/backup-destination",
            "/api/v1/backup-destination".to_string(),
            json!(null),
        ),
        (
            "PATCH",
            "/api/v1/backup-destination",
            "/api/v1/backup-destination".to_string(),
            json!({"storage":"local_zip"}),
        ),
        (
            "GET",
            "/api/v1/backup-snapshots",
            "/api/v1/backup-snapshots".to_string(),
            json!(null),
        ),
        (
            "POST",
            "/api/v1/backup-snapshots/{backup}/import",
            format!("/api/v1/backup-snapshots/{}/import", "a".repeat(64)),
            json!({}),
        ),
        (
            "GET",
            "/api/v1/backup-deploy",
            "/api/v1/backup-deploy".to_string(),
            json!(null),
        ),
        (
            "PATCH",
            "/api/v1/backup-deploy",
            "/api/v1/backup-deploy".to_string(),
            json!({"enabled": false}),
        ),
        (
            "POST",
            "/api/v1/imports",
            "/api/v1/imports".to_string(),
            json!({}),
        ),
    ] {
        let (s, _, b) = h.api(method, template, &path, Some(&key), Some(body)).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{method} {path}: {b}");
    }
    assert_eq!(
        host(&h, "GET", SCHEDULES, json!(null)).await.1["schedules"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let app_key = key;
    let key = BOOTSTRAP.to_owned();
    let (s, made) = h
        .send(
            "POST",
            "/api/v1/apps/{id}/backups",
            "/api/v1/apps/alpha/backups",
            &key,
            json!({"data": false, "notes": " before the migration "}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{made}");
    assert_eq!(
        (made["type"].clone(), made["notes"].clone()),
        (json!("manual"), json!("before the migration"))
    );
    let id = made["id"].as_str().unwrap();
    let one = format!("/api/v1/apps/alpha/backups/{id}");
    let (s, e) = h
        .send(
            "PATCH",
            "/api/v1/apps/{id}/backups/{backup}",
            &one,
            &key,
            json!({"notes": "x".repeat(501)}),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
    let (s, e) = h
        .send(
            "PATCH",
            "/api/v1/apps/{id}/backups/{backup}",
            &one,
            &key,
            json!({}),
        )
        .await;
    assert_eq!(
        s,
        StatusCode::BAD_REQUEST,
        "notes are required, so an empty body clears nothing: {e}"
    );

    // Notes are database metadata: the archive is byte for byte the same afterwards.
    let file =
        h.p.backups
            .root
            .join("alpha/manual")
            .join(format!("{id}.zip"));
    let before = std::fs::read(&file).unwrap();
    let (s, e) = h
        .send(
            "PATCH",
            "/api/v1/apps/{id}/backups/{backup}",
            &one,
            &key,
            json!({"notes": "restore point"}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{e}");
    assert_eq!(e["notes"], "restore point");
    assert_eq!(
        std::fs::read(&file).unwrap(),
        before,
        "editing notes never rewrites the archive"
    );
    assert_eq!(
        view(&h, "alpha").await["backups"][0]["notes"],
        "restore point"
    );
    let (s, e) = h
        .send(
            "PATCH",
            "/api/v1/apps/{id}/backups/{backup}",
            &one,
            &key,
            json!({"notes": null}),
        )
        .await;
    assert_eq!((s, e["notes"].clone()), (StatusCode::OK, Value::Null));
    let (s, _, _) = bytes(&h, "GET", &format!("{one}/download"), &key, None).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = h
        .send(
            "POST",
            "/api/v1/apps/{id}/backups",
            "/api/v1/apps/beta/backups",
            &app_key,
            json!({}),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _, _) = bytes(&h, "DELETE", &one, &key, None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert!(archives(&h, "alpha", "manual").is_empty());
}

#[tokio::test]
async fn overlapping_schedules_keep_their_own_backups_and_new_apps_are_included() {
    let h = Harness::new().await;
    deployed(&h, "alpha", "1", "a").await;
    deployed(&h, "beta", "1", "b").await;
    let nightly = add_schedule(
        &h,
        json!({"name": "nightly", "cron": "0 3 * * *", "keep": 1}),
    )
    .await;
    let hourly = add_schedule(
        &h,
        json!({"name": "hourly alpha", "cron": "0 * * * *", "keep": 2, "selection": "include", "apps": ["alpha"], "variables": false}),
    )
    .await;
    let (n, hr) = (
        nightly["id"].as_str().unwrap(),
        hourly["id"].as_str().unwrap(),
    );

    let first = run_schedule(&h, n).await;
    assert_eq!(first["last_result"], "ok", "{first}");
    assert_eq!(first["last_detail"], "2 backed up, 0 failed, 0 skipped");
    run_schedule(&h, hr).await;
    // Retention counts per app and per schedule: the hourly run did not prune the nightly
    // archive of alpha, and each run adds its own.
    assert_eq!(archives(&h, "alpha", "scheduled").len(), 2);
    assert_eq!(archives(&h, "beta", "scheduled").len(), 1);
    for _ in 0..2 {
        run_schedule(&h, hr).await;
        run_schedule(&h, n).await;
    }
    let rows = view(&h, "alpha").await["backups"]
        .as_array()
        .unwrap()
        .clone();
    let by = |id: &str| rows.iter().filter(|r| r["schedule_id"] == id).count();
    assert_eq!(
        (by(n), by(hr)),
        (1, 2),
        "keep 1 and keep 2, independently: {rows:?}"
    );
    assert_eq!(archives(&h, "alpha", "scheduled").len(), 3);
    assert_eq!(
        archives(&h, "beta", "scheduled").len(),
        1,
        "keep 1 for beta's nightly"
    );
    let notes: Vec<&str> = rows.iter().map(|r| r["notes"].as_str().unwrap()).collect();
    assert!(
        notes.contains(&"nightly") && notes.contains(&"hourly alpha"),
        "{notes:?}"
    );
    // The hourly schedule left variables out; the nightly one has everything.
    let hourly_row = rows.iter().find(|r| r["schedule_id"] == hr).unwrap();
    assert_eq!(
        (hourly_row["variables"].clone(), hourly_row["data"].clone()),
        (json!(false), json!(true))
    );

    // A manual archive and a legacy scheduled one (no schedule) are never pruned by a schedule.
    let (s, manual) = create_backup(&h, "alpha", json!({"data": false})).await;
    assert_eq!(s, StatusCode::CREATED, "{manual}");
    let (idc, legacy) = ("alpha".to_string(), "c".repeat(64));
    let stored = legacy.clone();
    h.p.db
        .run(move |c| {
            platform_gateway::db::insert_backup(
                c,
                &platform_gateway::db::BackupRow {
                    app_uuid: None,
                    repository: None,
                    app_id: idc,
                    snapshot: stored,
                    trigger: "scheduled".into(),
                    release: "1".into(),
                    created_at: "2020-01-01T00:00:00Z".into(),
                    size_bytes: 1,
                    files: 0,
                    variables: false,
                    data: true,
                    schedule_id: None,
                    notes: None,
                    pocketbase: None,
                },
            )
        })
        .await
        .unwrap();
    run_schedule(&h, n).await;
    let after = view(&h, "alpha").await;
    let ids: Vec<&str> = after["backups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    assert!(
        ids.contains(&manual["id"].as_str().unwrap()) && ids.contains(&legacy.as_str()),
        "{ids:?}"
    );

    // A new app joins an all-apps schedule on its next run; the include-list schedule ignores it.
    deployed(&h, "gamma", "1", "g").await;
    run_schedule(&h, n).await;
    run_schedule(&h, hr).await;
    assert_eq!(archives(&h, "gamma", "scheduled").len(), 1);
    assert_eq!(view(&h, "gamma").await["backups"][0]["schedule_id"], n);

    // Deleting or disabling a schedule keeps what it made; Run Now works on a disabled one.
    let (s, _) = host(
        &h,
        "PATCH",
        &format!("{SCHEDULES}/{hr}"),
        json!({"enabled": false}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let run = run_schedule(&h, hr).await;
    assert_eq!(run["last_result"], "ok");
    let kept = archives(&h, "alpha", "scheduled").len();
    let (s, _) = host(&h, "DELETE", &format!("{SCHEDULES}/{hr}"), json!(null)).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(
        archives(&h, "alpha", "scheduled").len(),
        kept,
        "deleting a schedule removes no backup"
    );
    assert!(
        view(&h, "alpha").await["backups"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["schedule_id"] == hr)
    );
    let (s, e) = host(&h, "POST", &format!("{SCHEDULES}/{hr}/run"), json!({})).await;
    assert_eq!(
        (s, e["error"]["code"].clone()),
        (StatusCode::NOT_FOUND, json!("schedule_not_found"))
    );

    // The consolidated history lists every app, filters by app and type, and totals the bytes.
    let (s, all) = h
        .get("/api/v1/backups", "/api/v1/backups", Some(BOOTSTRAP))
        .await;
    assert_eq!(s, StatusCode::OK, "{all}");
    let rows = all["backups"].as_array().unwrap();
    assert!(
        rows.iter().any(|r| r["app_id"] == "gamma") && rows.iter().any(|r| r["app_id"] == "beta")
    );
    assert_eq!(
        all["total_bytes"],
        rows.iter()
            .map(|r| r["size_bytes"].as_i64().unwrap())
            .sum::<i64>()
    );
    let (_, f) = h
        .get(
            "/api/v1/backups",
            "/api/v1/backups?app=beta&type=scheduled",
            Some(BOOTSTRAP),
        )
        .await;
    assert!(
        f["backups"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["app_id"] == "beta" && r["type"] == "scheduled")
    );
    let (_, f) = h
        .get(
            "/api/v1/backups",
            "/api/v1/backups?type=manual",
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(f["backups"].as_array().unwrap().len(), 1);
    let (s, _) = h
        .get(
            "/api/v1/backups",
            "/api/v1/backups?type=nightly",
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn the_clock_runs_due_schedules_once_and_survives_a_restart() {
    let h = Harness::new().await;
    deployed(&h, "alpha", "1", "a").await;
    let s = add_schedule(&h, json!({"name": "every minute", "cron": "* * * * *"})).await;
    let id = s["id"].as_str().unwrap();
    let disabled = add_schedule(
        &h,
        json!({"name": "off", "cron": "* * * * *", "enabled": false}),
    )
    .await;

    // Nothing is due before the first cron match after creation.
    // Whole-minute ticks, so the result never depends on which second the test starts.
    let now = time::OffsetDateTime::now_utc()
        .replace_second(0)
        .unwrap()
        .replace_nanosecond(0)
        .unwrap();
    h.p.backup_tick(now).await;
    assert!(archives(&h, "alpha", "scheduled").is_empty());
    // At the next minute the schedule runs once, records the outcome and moves its clock on.
    h.p.backup_tick(now + time::Duration::seconds(130)).await;
    assert_eq!(archives(&h, "alpha", "scheduled").len(), 1);
    h.p.backup_tick(now + time::Duration::seconds(170)).await;
    assert_eq!(
        archives(&h, "alpha", "scheduled").len(),
        1,
        "a run is never repeated for the same minute"
    );
    let (_, list) = host(&h, "GET", SCHEDULES, json!(null)).await;
    let row = list["schedules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == id)
        .unwrap();
    assert_eq!(row["last_result"], "ok", "{row}");
    assert!(row["last_run_at"].is_string() && row["next_run_at"].is_string());
    assert!(
        list["schedules"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["id"] == disabled["id"])
            .unwrap()["last_run_at"]
            .is_null()
    );

    // The cursor is stored: a rebuilt platform on the same data sees the same schedules and
    // state, and does not repeat the run.
    let before = view(&h, "alpha").await["backups"].as_array().unwrap().len();
    let data = h.close();
    let again = start(
        data.path(),
        &[("MANAGEMENT_KEY", BOOTSTRAP.to_string())],
        std::sync::Arc::new(FakeProvisioner::default()),
    )
    .await
    .unwrap();
    let schedules = again
        .db
        .run(|c| platform_gateway::db::list_schedules(c))
        .await
        .unwrap();
    assert_eq!(schedules.len(), 2);
    assert!(
        schedules
            .iter()
            .any(|s| s.id == id && s.last_result.as_deref() == Some("ok"))
    );
    again.backup_tick(now + time::Duration::seconds(170)).await;
    let count = |p: &std::sync::Arc<platform_gateway::platform::Platform>| {
        let p = p.clone();
        async move {
            p.db.run(|c| platform_gateway::db::list_backups(c, Some("alpha"), None, 100))
                .await
                .unwrap()
                .len()
        }
    };
    assert_eq!(
        count(&again).await,
        before,
        "a restart does not repeat a run"
    );
    let policy = again
        .db
        .run(|c| platform_gateway::db::deploy_policy(c))
        .await
        .unwrap();
    assert_eq!(policy.keep, 3);
}

#[tokio::test]
async fn a_busy_or_failing_app_is_recorded_and_the_rest_still_run() {
    let h = Harness::new().await;
    let alpha = deployed(&h, "alpha", "1", "a").await;
    deployed(&h, "beta", "1", "b").await;
    let s = add_schedule(&h, json!({"name": "all", "cron": "@daily"})).await;
    let id = s["id"].as_str().unwrap();

    // A busy app is a logged skip with no archive; the other app is still backed up.
    let route = h.p.route_for_app("alpha").await.expect("the app is routed");
    let guard = route.runtime.op_lock.clone().try_lock_owned().unwrap();
    let r = run_schedule(&h, id).await;
    drop(guard);
    assert_eq!(r["last_result"], "skipped");
    assert_eq!(r["last_detail"], "1 backed up, 0 failed, 1 skipped");
    assert!(archives(&h, "alpha", "scheduled").is_empty());
    assert_eq!(archives(&h, "beta", "scheduled").len(), 1);
    let (_, logs) = h
        .get(
            "/api/v1/apps/{id}/logs",
            "/api/v1/apps/alpha/logs?level=warn",
            Some(BOOTSTRAP),
        )
        .await;
    assert!(
        logs["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["message"]
                .as_str()
                .is_some_and(|m| m.contains("scheduled backup skipped"))
                && e["fields"]["outcome"] == "skipped"),
        "{logs}"
    );

    // A failed run (no room under the floor) is recorded, keeps the last good archives and
    // is reported with the reason.
    let kept = archives(&h, "beta", "scheduled");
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
    let r = run_schedule(&h, id).await;
    assert_eq!(r["last_result"], "failed", "{r}");
    assert!(
        r["last_detail"]
            .as_str()
            .is_some_and(|d| d.contains("2 failed") && d.contains("floor")),
        "{r}"
    );
    assert_eq!(
        archives(&h, "beta", "scheduled"),
        kept,
        "the last good archive was retained"
    );
    let (_, logs) = h
        .get(
            "/api/v1/apps/{id}/logs",
            "/api/v1/apps/alpha/logs?level=warn",
            Some(BOOTSTRAP),
        )
        .await;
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
    let (marker, upload) = read_data(&alpha);
    assert_eq!(
        (marker.as_str(), upload.as_deref()),
        ("a", Some("a")),
        "a failure leaves the data untouched"
    );
}

#[tokio::test]
async fn manual_archives_are_never_pruned_and_refuse_an_unusable_app() {
    let h = Harness::new().await;
    deployed(&h, "alpha", "1", "a").await;
    for _ in 0..5 {
        let (s, b) = create_backup(&h, "alpha", json!({"data": false})).await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
        assert!(b["notes"].is_null(), "notes are optional at creation: {b}");
    }
    // No retention pass exists for manual archives: all five remain, with a settle window.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(archives(&h, "alpha", "manual").len(), 5);
    // Scheduled and deploy retention (even at 1) leave them alone.
    let s = add_schedule(&h, json!({"name": "n", "cron": "@daily", "keep": 1})).await;
    run_schedule(&h, s["id"].as_str().unwrap()).await;
    run_schedule(&h, s["id"].as_str().unwrap()).await;
    assert_eq!(archives(&h, "alpha", "manual").len(), 5);
    assert_eq!(archives(&h, "alpha", "scheduled").len(), 1);

    // A busy app is a 409 and no archive; nothing is queued.
    let route = h.p.route_for_app("alpha").await.expect("routed");
    let guard = route.runtime.op_lock.clone().try_lock_owned().unwrap();
    let (s, e) = create_backup(&h, "alpha", json!({})).await;
    drop(guard);
    assert_eq!(s, StatusCode::CONFLICT, "{e}");
    assert_eq!(e["error"]["code"], "operation_in_progress");
    assert_eq!(archives(&h, "alpha", "manual").len(), 5);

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
async fn a_scheduled_run_follows_the_schedules_contents() {
    let h = Harness::new().await;
    deployed(&h, "alpha", "1", "a").await;
    set_variables(&h, "alpha", json!({"ORD": {"value": "ordinary"}})).await;
    let s = add_schedule(
        &h,
        json!({"name": "no data", "cron": "@daily", "data": false}),
    )
    .await;
    run_schedule(&h, s["id"].as_str().unwrap()).await;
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
    let row = &view(&h, "alpha").await["backups"][0];
    assert_eq!(
        (
            row["variables"].clone(),
            row["data"].clone(),
            row["type"].clone()
        ),
        (json!(true), json!(false), json!("scheduled"))
    );
}

#[tokio::test]
async fn a_restore_that_cannot_start_puts_the_whole_pair_back() {
    let h = Harness::new().await;
    let pb_data = deployed(&h, "alpha", "1", "before").await;
    backup_now(&h).await;
    let backed_up = view(&h, "alpha").await;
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
        view(&h, "alpha").await["backups"].as_array().unwrap().len(),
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
    backup_now(&h).await;
    let alpha_id = view(&h, "alpha").await["backups"][0]["id"]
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
    let beta = view(&h, "beta").await;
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
    assert_eq!(full["type"], "manual");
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
    assert_eq!(meta["format_version"], 3);
    assert!(
        meta.get("backup_settings").is_none(),
        "backup policy is host state and never travels"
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
    let listed = view(&h, "alpha").await;
    let rows = listed["backups"].as_array().unwrap();
    assert_eq!(rows.len(), 4, "{listed}");
    assert!(rows.iter().all(|r| r["type"] == "manual"));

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
        view(&h, "alpha").await["backups"].as_array().unwrap().len(),
        3
    );
    let (s, _, _) = bytes(&h, "DELETE", &del, BOOTSTRAP, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _, _) = bytes(&h, "GET", &format!("{del}/download"), BOOTSTRAP, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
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
        view(&h, "alpha").await["backups"].as_array().unwrap().len(),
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
    serde_json::to_value(state).unwrap()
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
/// D133: more files than an uploaded archive may hold, saved and put back.
#[tokio::test]
async fn an_app_with_many_files_is_backed_up_and_its_archive_verifies_on_restore() {
    let h = Harness::new().await;
    let pb_data = deployed(&h, "alpha", "1", "alpha-v1").await;
    for n in 0..7_000 {
        let dir = pb_data.join(format!("storage/pbc_1/{n:015}"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("photo.jpg"), n.to_string()).unwrap();
        std::fs::write(dir.join("photo.jpg.attrs"), "{}").unwrap();
    }
    let before = tree_hashes(&pb_data);
    let (s, made) = create_backup(&h, "alpha", json!({})).await;
    assert_eq!(s, StatusCode::CREATED, "{made}");
    assert!(made["files"].as_i64().unwrap() > 14_000, "{made}");
    // No launcher here, so the restore reads and checks every file, then puts the app back.
    let (s, e) = h
        .send(
            "POST",
            R,
            "/api/v1/apps/alpha/restores",
            BOOTSTRAP,
            json!({"id": made["id"], "confirm": true}),
        )
        .await;
    assert_eq!(e["error"]["code"], "restore_failed", "{s} {e}");
    assert!(
        e["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("did not start")),
        "past every archive check: {e}"
    );
    assert_eq!(tree_hashes(&pb_data), before);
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
    backup_now(&h).await;
    let history = view(&h, "alpha").await;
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
    backup_now(&h).await;
    let history = view(&h, "alpha").await;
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

#[tokio::test]
async fn a_deploy_backup_precedes_activation_by_host_policy_and_blocks_it_on_failure() {
    let h = Harness::new().await;
    deployed(&h, "alpha", "1", "a").await;
    deployed(&h, "beta", "1", "b").await;
    let up = |app: &'static str, v: &'static str| {
        let h = &h;
        async move {
            let (s, b) = h
                .upload(
                    app,
                    BOOTSTRAP,
                    release_zip(v, "", &[("pb_public/index.html", b"x")]),
                )
                .await;
            assert_eq!(s, StatusCode::CREATED, "{b}");
        }
    };
    for v in ["2", "3", "4", "5"] {
        up("alpha", v).await;
    }
    up("beta", "2").await;

    // Default policy: every app, three kept. The harness has no launcher, so the activation
    // itself cannot finish, but the backup of the pair being replaced comes first.
    let (s, _) = h.activate("alpha", BOOTSTRAP, "2").await;
    assert_ne!(s, StatusCode::OK);
    let rows = view(&h, "alpha").await["backups"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        (rows[0]["type"].clone(), rows[0]["release"].clone()),
        (json!("deploy"), json!("1"))
    );
    assert_eq!(rows[0]["notes"], "v1 \u{2192} v2");
    assert_eq!(
        (rows[0]["variables"].clone(), rows[0]["data"].clone()),
        (json!(true), json!(true))
    );
    assert_eq!(archives(&h, "alpha", "pre_activation").len(), 1);

    // Deploy retention is per app and independent of manual and scheduled archives.
    let (s, _) = create_backup(&h, "alpha", json!({"data": false})).await;
    assert_eq!(s, StatusCode::CREATED);
    for v in ["3", "4", "5"] {
        h.activate("alpha", BOOTSTRAP, v).await;
    }
    assert_eq!(
        archives(&h, "alpha", "pre_activation").len(),
        3,
        "three kept"
    );
    assert_eq!(archives(&h, "alpha", "manual").len(), 1);

    // The policy decides per app: excluded or disabled means no backup.
    let (s, _) = host(
        &h,
        "PATCH",
        "/api/v1/backup-deploy",
        json!({"selection": "exclude", "apps": ["beta"]}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    h.activate("beta", BOOTSTRAP, "2").await;
    assert!(archives(&h, "beta", "pre_activation").is_empty());
    let (s, _) = host(
        &h,
        "PATCH",
        "/api/v1/backup-deploy",
        json!({"selection": "all", "enabled": false}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let before = archives(&h, "alpha", "pre_activation");
    h.activate("alpha", BOOTSTRAP, "2").await;
    assert_eq!(archives(&h, "alpha", "pre_activation"), before);

    // D133: a backup that cannot fit is refused before the app is touched, and says so.
    let (s, _) = host(
        &h,
        "PATCH",
        "/api/v1/backup-deploy",
        json!({"enabled": true}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let state = app_state(&h, "alpha").await;
    let sparse = h.p.app_dir("alpha").join("pb_data/storage/large.bin");
    std::fs::File::create(&sparse)
        .unwrap()
        .set_len(60 << 30)
        .unwrap();
    let floor = |bytes: u64| {
        let h = &h;
        async move {
            let settings = "/api/v1/host/settings";
            let body = json!({"storage_floor_bytes": bytes});
            let (s, b) = h.send("PATCH", settings, settings, BOOTSTRAP, body).await;
            assert_eq!(s, StatusCode::OK, "{b}");
        }
    };
    let free = platform_gateway::activation::fs_space(&h.p.app_dir("alpha"))
        .unwrap()
        .0;
    // Room for the deploy itself, not for a second copy of the data.
    floor(free.saturating_sub(30 << 30)).await;
    let (s, e) = h.activate("alpha", BOOTSTRAP, "3").await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
    assert_eq!(e["error"]["code"], "deploy_backup_impossible", "{e}");
    assert!(
        e["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("still running") && m.contains("host floor")),
        "{e}"
    );
    assert_eq!(
        app_state(&h, "alpha").await,
        state,
        "no maintenance, no attempt"
    );
    floor(0).await;
    std::fs::remove_file(&sparse).unwrap();

    // A failing required backup stops the activation before the target release can run.
    let (s, _) = host(
        &h,
        "PATCH",
        "/api/v1/backup-deploy",
        json!({"enabled": true}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    std::fs::remove_dir_all(h.p.app_dir("alpha").join("pb_data")).unwrap();
    let (s, e) = h.activate("alpha", BOOTSTRAP, "3").await;
    assert_ne!(s, StatusCode::OK, "{e}");
    let first = &e["error"]["details"]["errors"][0];
    assert_eq!(first["stage"], "snapshot", "{e}");
    assert!(
        first["message"]
            .as_str()
            .is_some_and(|m| m.contains("required deploy backup failed")),
        "{e}"
    );
    assert_eq!(
        archives(&h, "alpha", "pre_activation"),
        before,
        "no archive from a failed backup"
    );
    let (_, logs) = h
        .get(
            "/api/v1/apps/{id}/logs",
            "/api/v1/apps/alpha/logs?level=error",
            Some(BOOTSTRAP),
        )
        .await;
    assert!(
        logs["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["message"]
                .as_str()
                .is_some_and(|m| m.contains("deploy backup failed"))),
        "{logs}"
    );
}

#[test]
fn migration_drops_per_app_settings_keeps_archives_and_seeds_host_defaults() {
    use platform_gateway::db;
    let mut c = rusqlite::Connection::open_in_memory().unwrap();
    // The schema as the previous version left it: per-app settings, history without notes.
    c.execute_batch(
        "CREATE TABLE releases (app_id TEXT, version TEXT, notes TEXT, uploaded_at TEXT,
            PRIMARY KEY (app_id, version));
         CREATE TABLE apps (id TEXT PRIMARY KEY);
         -- Present since migration 1; migration 20 (D103) reads the old extension grant from it.
         CREATE TABLE app_variables (app_id TEXT, name TEXT, value TEXT, secret INTEGER, updated_at TEXT);
         CREATE TABLE keys (id TEXT PRIMARY KEY, name TEXT, token_hash TEXT UNIQUE, scope_type TEXT,
            app_id TEXT, created_at TEXT, expires_at TEXT, revoked_at TEXT, last_used_at TEXT,
            app_permissions INTEGER NOT NULL DEFAULT 0, enabled INTEGER NOT NULL DEFAULT 1);
         CREATE TABLE key_app_scopes (key_id TEXT, app_id TEXT, permissions INTEGER NOT NULL,
            PRIMARY KEY (key_id, app_id));
         CREATE TABLE app_backup_settings (app_id TEXT PRIMARY KEY, scheduled INTEGER);
         CREATE TABLE app_backups (
            app_id TEXT NOT NULL, snapshot TEXT NOT NULL, trigger TEXT NOT NULL,
            release TEXT NOT NULL, created_at TEXT NOT NULL, size_bytes INTEGER NOT NULL,
            files INTEGER NOT NULL, variables INTEGER NOT NULL DEFAULT 0,
            data INTEGER NOT NULL DEFAULT 1, PRIMARY KEY (app_id, snapshot));
         INSERT INTO app_backup_settings VALUES ('alpha', 1);
         INSERT INTO app_backups(app_id,snapshot,trigger,release,created_at,size_bytes,files)
            VALUES ('alpha', 'a', 'scheduled', '1', '2025-01-01T00:00:00Z', 10, 2),
                   ('alpha', 'b', 'pre_activation', '1', '2025-01-02T00:00:00Z', 20, 2),
                   ('alpha', 'c', 'manual', '1', '2025-01-03T00:00:00Z', 30, 2);
         PRAGMA user_version = 16;",
    )
    .unwrap();
    db::migrate(&mut c).unwrap();
    // Per-app policy is gone; the host starts with the documented defaults and no schedule.
    assert!(
        c.prepare("SELECT 1 FROM app_backup_settings").is_err(),
        "the per-app settings table is dropped"
    );
    assert!(db::list_schedules(&c).unwrap().is_empty());
    let policy = db::deploy_policy(&c).unwrap();
    assert_eq!(
        (
            policy.enabled,
            policy.selector.mode.as_str(),
            policy.selector.apps.len(),
            policy.keep
        ),
        (true, "all", 0, 3)
    );
    // Every archive is kept as it was: scheduled ones belong to no schedule, pre-activation
    // ones are the Deploy type, and none has notes.
    let rows = db::list_backups(&c, Some("alpha"), None, 10).unwrap();
    assert_eq!(rows.len(), 3);
    assert!(
        rows.iter()
            .all(|r| r.schedule_id.is_none() && r.notes.is_none() && r.repository.is_none())
    );
    assert!(
        rows.iter()
            .any(|r| r.snapshot == "b" && r.trigger == "pre_activation"),
        "stored as pre_activation, shown as Deploy"
    );
    assert_eq!(db::backup_bytes(&c).unwrap(), 60);
    // Only Deploy retention reaches a legacy pre-activation archive; a schedule's reaches none.
    assert!(
        db::backups_beyond(&c, "alpha", "scheduled", Some("bs_x"), 0, None)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        db::backups_beyond(&c, "alpha", "pre_activation", None, 0, None)
            .unwrap()
            .len(),
        1
    );
}

/// D130: refuse the write that ends an operation, as a failing database would.
fn refuse_outcomes(h: &Harness, refuse: bool) {
    h.p.db.with(|c| {
        c.execute_batch(if refuse {
            "CREATE TRIGGER refuse_outcome BEFORE UPDATE OF activation_intent ON apps
               WHEN NEW.activation_intent IS NULL BEGIN SELECT RAISE(ABORT, 'refused'); END"
        } else {
            "DROP TRIGGER refuse_outcome"
        })
        .unwrap()
    });
}

async fn recover(h: &Harness) {
    for task in h.p.recover_stranded().await {
        task.await.unwrap();
    }
}

async fn lifecycle(h: &Harness, id: &str) -> String {
    let (_, app) = h
        .get(
            "/api/v1/apps/{id}",
            &format!("/api/v1/apps/{id}"),
            Some(BOOTSTRAP),
        )
        .await;
    app["state"]["lifecycle"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn a_backup_or_restore_that_cannot_record_its_outcome_is_recovered_without_a_restart() {
    let h = Harness::new().await;
    let pb_data = deployed(&h, "alpha", "1", "before").await;
    refuse_outcomes(&h, true);
    let (s, b) = create_backup(&h, "alpha", json!({})).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let id = b["id"].as_str().unwrap().to_string();
    assert_eq!(lifecycle(&h, "alpha").await, "maintenance");
    refuse_outcomes(&h, false);
    recover(&h).await;
    assert_eq!(lifecycle(&h, "alpha").await, "deployed");

    write_data(&pb_data, "after");
    // What an earlier, committed restore failed to clean up is never taken for this rollback.
    write_data(&h.p.app_dir("alpha").join(".restore-old"), "ancient");
    refuse_outcomes(&h, true);
    let (s, b) = h
        .send(
            "POST",
            R,
            "/api/v1/apps/alpha/restores",
            BOOTSTRAP,
            json!({"id": id, "confirm": true}),
        )
        .await;
    assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR, "{b}");
    assert_eq!(lifecycle(&h, "alpha").await, "maintenance");
    refuse_outcomes(&h, false);
    recover(&h).await;
    assert_eq!(lifecycle(&h, "alpha").await, "deployed");
    assert_eq!(read_data(&pb_data).0, "after");
    assert!(!h.p.app_dir("alpha").join(".restore-old").exists());
}

#[tokio::test]
async fn a_restore_that_cannot_be_rolled_back_keeps_its_data_and_the_other_apps_start() {
    check_blocked_restore(0o500).await;
}

#[tokio::test]
async fn a_restore_that_cannot_inspect_the_previous_data_stays_in_maintenance() {
    // Without search permission even the metadata lookup fails.
    check_blocked_restore(0o400).await;
}

async fn check_blocked_restore(blocked_mode: u32) {
    let h = Harness::new().await;
    let pb_data = deployed(&h, "alpha", "1", "original").await;
    let beta_data = deployed(&h, "beta", "1", "original").await;
    for (id, data) in [("alpha", &pb_data), ("beta", &beta_data)] {
        std::fs::rename(data, h.p.app_dir(id).join(".restore-old")).unwrap();
        write_data(data, "staged");
        let intent = json!({"kind": "restore", "attempt_id": "a_x", "attempted_version": "1",
            "previous_version": "1", "started_at": "2026-01-01T00:00:00Z"})
        .to_string();
        h.p.db.with(|c| {
            c.execute(
                "UPDATE apps SET lifecycle='maintenance', activation_intent=?2 WHERE id=?1",
                rusqlite::params![id, intent],
            )
            .unwrap()
        });
    }
    // Nothing in alpha's directory can be renamed or removed.
    let app_dir = h.p.app_dir("alpha");
    let mode = |m| std::fs::set_permissions(&app_dir, std::fs::Permissions::from_mode(m)).unwrap();
    mode(blocked_mode);
    let started = h.p.startup_recovery().await;
    mode(0o700);
    started.unwrap();

    assert_eq!(lifecycle(&h, "beta").await, "deployed");
    assert_eq!(read_data(&beta_data).0, "original");
    assert_eq!(lifecycle(&h, "alpha").await, "maintenance");
    assert_eq!(
        read_data(&app_dir.join(".restore-old")).0,
        "original",
        "the only copy of the previous data survives the sweep"
    );
    // The fault is gone: the running gateway finishes the job.
    recover(&h).await;
    assert_eq!(lifecycle(&h, "alpha").await, "deployed");
    assert_eq!(read_data(&pb_data).0, "original");
    assert!(!app_dir.join(".restore-old").exists());
}

#[tokio::test]
async fn the_host_timezone_setting_moves_schedules_without_running_them() {
    let h = Harness::new().await;
    let settings = "/api/v1/host/settings";
    let s = add_schedule(&h, json!({"name": "nightly", "cron": "0 3 * * *"})).await;
    let cursor = || {
        h.p.db
            .with(|c| platform_gateway::db::list_schedules(c))
            .unwrap()[0]
            .cursor_at
            .clone()
    };
    h.p.db
        .with(|c| {
            c.execute(
                "UPDATE backup_schedules SET cursor_at = '2020-01-01T00:00:00Z'",
                [],
            )
        })
        .unwrap();
    let (status, e) = h
        .send(
            "PATCH",
            settings,
            settings,
            BOOTSTRAP,
            json!({"timezone": "Mars/Olympus"}),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
    let (status, b) = h
        .send(
            "PATCH",
            settings,
            settings,
            BOOTSTRAP,
            json!({"timezone": "asia/tokyo"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{b}");
    assert_eq!(b["timezone"], "Asia/Tokyo");
    assert!(
        cursor().as_str() > "2021",
        "a zone change restarts from now"
    );
    let (_, list) = host(&h, "GET", SCHEDULES, json!(null)).await;
    assert_eq!(list["timezone"], "JST (UTC+09:00)");
    assert_eq!(list["utc_offset_seconds"], 32400);
    // 03:00 in Tokyo is 18:00 UTC.
    let next = list["schedules"][0]["next_run_at"].as_str().unwrap();
    assert!(next.contains("T18:00:00"), "{next} {s}");
    let (_, info) = h.get("/api/v1/info", "/api/v1/info", Some(BOOTSTRAP)).await;
    assert_eq!(info["timezone"], "Asia/Tokyo");
    let (status, b) = h
        .send(
            "PATCH",
            settings,
            settings,
            BOOTSTRAP,
            json!({"timezone": null}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{b}");
    assert!(b["timezone"].is_null());
}
