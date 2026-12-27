//! Release API tests without PocketBase: release upload (D7, D8, D20), deletion (I10),
//! activation preflight and failure outcomes (D13–D15), the variable restart rules (D11),
//! and startup recovery of interrupted operations and staging debris. The launcher path
//! does not exist here, so every start attempt fails; successful starts run in the
//! container e2e suite against the real sandbox and PocketBase.

mod common;
use axum::http::StatusCode;
use common::*;
use platform_gateway::{db, lifecycle::StartReason, release, runtime};
use serde_json::{Value, json};
use std::{os::unix::fs::PermissionsExt, path::Path, sync::atomic::Ordering};

fn code(b: &Value) -> &str {
    b["error"]["code"]
        .as_str()
        .unwrap_or_else(|| panic!("not an error body: {b}"))
}

async fn app_with_base(h: &Harness, id: &str) {
    h.set_base_domain("example.test").await;
    h.create_app(id).await;
}

#[tokio::test]
async fn staged_release_count_excludes_uploads_older_than_the_active_release() {
    let h = Harness::new().await;
    app_with_base(&h, "notes").await;
    assert_eq!(
        h.upload("notes", BOOTSTRAP, release_zip("1.0.0", "", &[]))
            .await
            .0,
        StatusCode::CREATED
    );
    assert_eq!(
        h.upload("notes", BOOTSTRAP, release_zip("1.1.0", "", &[]))
            .await
            .0,
        StatusCode::CREATED
    );
    seed_active(&h, "notes", "1.1.0", "ok");

    let (_, app) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/notes", Some(BOOTSTRAP))
        .await;
    assert_eq!(app["staged_releases"], 0, "{app}");
    let (_, apps) = h.get("/api/v1/apps", "/api/v1/apps", Some(BOOTSTRAP)).await;
    assert_eq!(apps["apps"][0]["staged_releases"], 0, "{apps}");

    assert_eq!(
        h.upload("notes", BOOTSTRAP, release_zip("1.2.0", "", &[]))
            .await
            .0,
        StatusCode::CREATED
    );
    let (_, app) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/notes", Some(BOOTSTRAP))
        .await;
    assert_eq!(app["staged_releases"], 1, "{app}");
}

fn releases_dir(h: &Harness, app: &str) -> std::path::PathBuf {
    h.p.app_dir(app).join("releases")
}

fn entries(p: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(p)
        .map(|r| {
            r.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// Make `version` the healthy active release without starting anything.
fn seed_active(h: &Harness, app: &str, version: &str, health: &str) {
    let (a, v, hl) = (app.to_string(), version.to_string(), health.to_string());
    h.p.db.with(move |c| {
        c.execute(
            "UPDATE apps SET lifecycle='deployed', active_version=?2, health=?3 WHERE id=?1",
            rusqlite::params![a, v, hl],
        )
        .unwrap()
    });
}

#[tokio::test]
async fn upload_is_idempotent_conflicts_by_hash_and_publishes_a_sealed_tree() {
    let h = Harness::new().await;
    app_with_base(&h, "notes").await;
    let files: &[(&str, &[u8])] = &[
        (
            "pb_hooks/main.pb.js",
            b"routerAdd('GET','/x',(e)=>e.json(200,{}))\n",
        ),
        ("pb_public/index.html", b"<h1>v1</h1>"),
    ];
    let zip = release_zip("1.0.0", r#","name":"Notes""#, files);
    let (s, b) = h.upload("notes", BOOTSTRAP, zip.clone()).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert_eq!(b["created"], true);
    let r = &b["release"];
    assert_eq!(
        (r["version"].as_str(), r["active"].as_bool()),
        (Some("1.0.0"), Some(false))
    );
    assert_eq!(r["manifest"]["name"], "Notes");
    // D86: the just-uploaded release is staged, in both the single and list reads.
    let (s, app) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/notes", Some(BOOTSTRAP))
        .await;
    assert_eq!(s, StatusCode::OK, "{app}");
    assert_eq!(app["staged_releases"], 1, "{app}");
    let (s, list) = h.get("/api/v1/apps", "/api/v1/apps", Some(BOOTSTRAP)).await;
    assert_eq!(s, StatusCode::OK, "{list}");
    assert_eq!(list["apps"][0]["staged_releases"], 1, "{list}");
    // D8: the hash is over the normalised tree, recomputable independently.
    let manifest = format!(
        r#"{{"version":"1.0.0","pocketbase":"{}","name":"Notes"}}"#,
        runtime::latest()
    );
    let mut tree: Vec<(&str, &[u8])> = files.to_vec();
    tree.push(("manifest.json", manifest.as_bytes()));
    assert_eq!(r["content_hash"], release::content_hash(&tree));
    let hash = r["content_hash"].as_str().unwrap().to_string();
    // The tree is published read-only, with every native directory present.
    let dir = releases_dir(&h, "notes").join("1.0.0");
    assert_eq!(
        entries(&dir),
        ["manifest.json", "pb_hooks", "pb_migrations", "pb_public"]
    );
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        (mode(&dir), mode(&dir.join("pb_public/index.html"))),
        (0o555, 0o444)
    );
    // Same bytes, or the same content zipped differently: 200, nothing new.
    let (s, b) = h.upload("notes", BOOTSTRAP, zip).await;
    assert_eq!((s, &b["created"]), (StatusCode::OK, &json!(false)), "{b}");
    let mut reordered: Vec<(&str, &[u8])> = files.to_vec();
    reordered.reverse();
    let (s, b) = h
        .upload(
            "notes",
            BOOTSTRAP,
            release_zip("1.0.0", r#","name":"Notes""#, &reordered),
        )
        .await;
    assert_eq!(
        (s, b["release"]["content_hash"].as_str()),
        (StatusCode::OK, Some(hash.as_str()))
    );
    // Same version, different content: 409 with both hashes; the stored tree is untouched.
    let (s, b) = h
        .upload(
            "notes",
            BOOTSTRAP,
            release_zip(
                "1.0.0",
                r#","name":"Notes""#,
                &[("pb_public/index.html", b"<h1>changed</h1>")],
            ),
        )
        .await;
    assert_eq!((s, code(&b)), (StatusCode::CONFLICT, "version_conflict"));
    assert_eq!(b["error"]["details"]["existing_hash"], hash.as_str());
    assert_ne!(b["error"]["details"]["uploaded_hash"], hash.as_str());
    assert_eq!(
        std::fs::read(dir.join("pb_public/index.html")).unwrap(),
        b"<h1>v1</h1>"
    );
    // A second version; the list is newest first and no staging is left behind.
    let key = h.app_key("notes").await;
    let (s, _) = h.upload("notes", &key, release_zip("2.0.0", "", &[])).await;
    assert_eq!(s, StatusCode::CREATED);
    let (s, b) = h
        .get(
            "/api/v1/apps/{id}/releases",
            "/api/v1/apps/notes/releases",
            Some(&key),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let versions: Vec<&str> = b["releases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["version"].as_str().unwrap())
        .collect();
    assert_eq!(versions, ["2.0.0", "1.0.0"]);
    // D86: both uploaded-and-never-activated releases count as staged.
    let (_, app) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/notes", Some(BOOTSTRAP))
        .await;
    assert_eq!(app["staged_releases"], 2, "{app}");
    assert_eq!(
        entries(&h.p.app_dir("notes").join("tmp")),
        Vec::<String>::new()
    );
}

#[tokio::test]
async fn tar_uploads_hash_like_zips_and_the_format_must_match() {
    let h = Harness::new().await;
    app_with_base(&h, "notes").await;
    let files: &[(&str, &[u8])] = &[
        ("pb_hooks/main.pb.js", b"// hook\n"),
        ("pb_public/index.html", b"<h1>v1</h1>"),
    ];
    // tar.gz first: publishes the same sealed tree and D8 hash as the ZIP would.
    let (s, b) = h
        .upload_typed(
            "notes",
            BOOTSTRAP,
            release_tar("1.0.0", "", files, true),
            "application/gzip",
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let hash = b["release"]["content_hash"].as_str().unwrap().to_string();
    let manifest = format!(
        r#"{{"version":"1.0.0","pocketbase":"{}"}}"#,
        runtime::latest()
    );
    let mut tree: Vec<(&str, &[u8])> = files.to_vec();
    tree.push(("manifest.json", manifest.as_bytes()));
    assert_eq!(hash, release::content_hash(&tree));
    assert_eq!(
        entries(&releases_dir(&h, "notes").join("1.0.0")),
        ["manifest.json", "pb_hooks", "pb_migrations", "pb_public"]
    );
    // The same tree as ZIP and as plain tar: idempotent 200, same hash (D8
    // is over the tree, not the wire format).
    let (s, b) = h
        .upload("notes", BOOTSTRAP, release_zip("1.0.0", "", files))
        .await;
    assert_eq!((s, &b["created"]), (StatusCode::OK, &json!(false)), "{b}");
    let (s, b) = h
        .upload_typed(
            "notes",
            BOOTSTRAP,
            release_tar("1.0.0", "", files, false),
            "application/x-tar",
        )
        .await;
    assert_eq!(
        (s, b["release"]["content_hash"].as_str()),
        (StatusCode::OK, Some(hash.as_str())),
        "{b}"
    );
    // `application/x-gzip` is the same gzip family some clients send for `.tgz`.
    let (s, _) = h
        .upload_typed(
            "notes",
            BOOTSTRAP,
            release_tar("1.0.0", "", files, true),
            "application/x-gzip",
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    // The declared format and the bytes must agree, both ways round.
    let (s, b) = h
        .upload_typed(
            "notes",
            BOOTSTRAP,
            release_zip("2.0.0", "", files),
            "application/gzip",
        )
        .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNPROCESSABLE_ENTITY, "archive_invalid"),
        "{b}"
    );
    let (s, b) = h
        .upload_typed(
            "notes",
            BOOTSTRAP,
            release_tar("2.0.0", "", files, true),
            "application/zip",
        )
        .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNPROCESSABLE_ENTITY, "archive_invalid"),
        "{b}"
    );
    // Unsupported media is still refused before the body matters.
    let (s, b) = h
        .upload_typed(
            "notes",
            BOOTSTRAP,
            release_tar("2.0.0", "", files, true),
            "text/plain",
        )
        .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNSUPPORTED_MEDIA_TYPE, "unsupported_media_type"),
        "{b}"
    );
    // A truncated tar.gz is `archive_invalid` and publishes nothing.
    let mut truncated = release_tar("2.0.0", "", files, true);
    truncated.truncate(truncated.len() / 2);
    let (s, b) = h
        .upload_typed("notes", BOOTSTRAP, truncated, "application/gzip")
        .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNPROCESSABLE_ENTITY, "archive_invalid"),
        "{b}"
    );
    assert_eq!(entries(&releases_dir(&h, "notes")), ["1.0.0"]);
    assert_eq!(
        entries(&h.p.app_dir("notes").join("tmp")),
        Vec::<String>::new()
    );
}

#[tokio::test]
async fn bad_uploads_leave_nothing_behind() {
    let h = Harness::new().await;
    app_with_base(&h, "notes").await;
    let other_zip = release_zip("1", "", &[("pb_data/data.db", b"x")]);
    let (s, b) = h.upload("notes", BOOTSTRAP, other_zip).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNPROCESSABLE_ENTITY, "archive_invalid")
    );
    assert_eq!(b["error"]["details"]["path"], "pb_data/data.db");
    let (s, b) = h
        .upload(
            "notes",
            BOOTSTRAP,
            release_zip("1", "", &[("pb_hooks/../../x", b"x")]),
        )
        .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNPROCESSABLE_ENTITY, "archive_invalid")
    );
    let (s, b) = h
        .upload(
            "notes",
            BOOTSTRAP,
            release_zip("1", "", &[("pb_public/a.bin", b"\x7fELF\x02")]),
        )
        .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNPROCESSABLE_ENTITY, "archive_invalid"),
        "{b}"
    );
    let (s, b) = h
        .upload(
            "notes",
            BOOTSTRAP,
            release_zip("1", r#","extra":true"#, &[]),
        )
        .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNPROCESSABLE_ENTITY, "manifest_invalid")
    );
    let wrong = {
        let mut z = release_zip_with(zip::CompressionMethod::Stored, "1", "", &[]);
        let latest = runtime::latest().as_bytes();
        let i = z.windows(latest.len()).position(|w| w == latest).unwrap();
        z[i..i + 6].copy_from_slice(b"0.39.0");
        z
    };
    let (s, b) = h.upload("notes", BOOTSTRAP, wrong).await;
    // The patched bytes break the CRC, so either the CRC check or the runtime check refuses it.
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    let (s, b) = h.upload("notes", BOOTSTRAP, b"not a zip".to_vec()).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNPROCESSABLE_ENTITY, "archive_invalid")
    );
    // Wrong media type, oversize declaration, unknown app.
    let (s, _, b) = raw(
        &h.shared,
        "POST",
        MGMT,
        "/api/v1/apps/notes/releases",
        Some(BOOTSTRAP),
        Some(("application/json", b"{}".to_vec())),
    )
    .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNSUPPORTED_MEDIA_TYPE, "unsupported_media_type")
    );
    let big = vec![0u8; 64 * 1024 * 1024 + 1];
    let (s, b) = h.upload("notes", BOOTSTRAP, big).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large")
    );
    let (s, b) = h.upload("nope", BOOTSTRAP, release_zip("1", "", &[])).await;
    assert_eq!((s, code(&b)), (StatusCode::NOT_FOUND, "app_not_found"));
    // D7: the free-space floor.
    h.p.storage_floor.store(u64::MAX / 2, Ordering::Release);
    let (s, b) = h
        .upload("notes", BOOTSTRAP, release_zip("1", "", &[]))
        .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::INSUFFICIENT_STORAGE, "insufficient_storage")
    );
    // Nothing was published or staged.
    assert!(entries(&releases_dir(&h, "notes")).is_empty());
    assert!(entries(&h.p.app_dir("notes").join("tmp")).is_empty());
    let n: i64 = h.p.db.with(|c| {
        c.query_row("SELECT COUNT(*) FROM releases", [], |r| r.get(0))
            .unwrap()
    });
    assert_eq!(n, 0);
}

#[tokio::test]
async fn app_keys_are_scoped_and_revalidated_for_release_operations() {
    let h = Harness::new().await;
    app_with_base(&h, "alpha").await;
    h.create_app("beta").await;
    let key = h.app_key("alpha").await;
    let (s, b) = h.upload("beta", &key, release_zip("1", "", &[])).await;
    assert_eq!((s, code(&b)), (StatusCode::NOT_FOUND, "app_not_found"));
    let (s, b) = h.activate("beta", &key, "1").await;
    assert_eq!((s, code(&b)), (StatusCode::NOT_FOUND, "app_not_found"));
    let (s, _) = h.upload("alpha", &key, release_zip("1", "", &[])).await;
    assert_eq!(s, StatusCode::CREATED);
    let (s, b) = h
        .get(
            "/api/v1/apps/{id}/active",
            "/api/v1/apps/beta/active",
            Some(&key),
        )
        .await;
    assert_eq!((s, code(&b)), (StatusCode::NOT_FOUND, "app_not_found"));
    // Revocation is immediate for uploads and activations.
    let (_, keys) = h
        .get("/api/v1/keys", "/api/v1/keys?app=alpha", Some(BOOTSTRAP))
        .await;
    let id = keys["keys"][0]["id"].as_str().unwrap().to_string();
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
    let (s, b) = h.upload("alpha", &key, release_zip("2", "", &[])).await;
    assert_eq!((s, code(&b)), (StatusCode::UNAUTHORIZED, "key_revoked"));
    let (s, b) = h.activate("alpha", &key, "1").await;
    assert_eq!((s, code(&b)), (StatusCode::UNAUTHORIZED, "key_revoked"));

    // The HTTP middleware may have accepted the key before the request was revoked.
    // Both an identical upload and a conflicting one must recheck it at publication.
    let app = h.p.db.with(|c| db::get_app(c, "alpha").unwrap().unwrap());
    for zip in [
        release_zip("1", "", &[]),
        release_zip("1", r#", "name":"Changed""#, &[]),
    ] {
        let e =
            h.p.upload_release(
                app.clone(),
                Some(id.clone()),
                zip.into(),
                None,
                release::ArchiveFormat::Zip,
            )
            .await
            .unwrap_err();
        assert_eq!(e.code, "key_revoked");
    }
    assert!(entries(&h.p.app_dir("alpha").join("tmp")).is_empty());
}

#[tokio::test]
async fn an_upload_for_a_deleted_app_cannot_use_its_replacement() {
    let h = Harness::new().await;
    app_with_base(&h, "notes").await;
    let old = h.p.db.with(|c| db::get_app(c, "notes").unwrap().unwrap());
    let (status, _, _) = h
        .api(
            "DELETE",
            "/api/v1/apps/{id}",
            "/api/v1/apps/notes?confirm=notes",
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    h.create_app("notes").await;
    let e =
        h.p.upload_release(
            old,
            None,
            release_zip("1", "", &[]).into(),
            None,
            release::ArchiveFormat::Zip,
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, "app_not_found");
    assert!(entries(&releases_dir(&h, "notes")).is_empty());
    assert!(entries(&h.p.app_dir("notes").join("tmp")).is_empty());
}

#[tokio::test]
async fn a_disconnected_variable_patch_finishes_its_restart() {
    let h = std::sync::Arc::new(Harness::new().await);
    app_with_base(&h, "notes").await;
    assert_eq!(
        h.upload("notes", BOOTSTRAP, release_zip("1", "", &[]))
            .await
            .0,
        StatusCode::CREATED
    );
    seed_active(&h, "notes", "1", "ok");
    h.p.reload_routes().await.unwrap();
    let rt = h.p.existing_runtime("notes").unwrap();
    *rt.worker.lock().await = Some(platform_gateway::platform::Worker {
        sockets: tokio::sync::watch::channel(()).0,
        generation: 1,
        custom: false,
        started: std::time::Instant::now(),
        child: tokio::process::Command::new("sleep")
            .arg("30")
            .kill_on_drop(true)
            .spawn()
            .unwrap(),
        version: "1".into(),
        tmp: std::env::temp_dir(),
        memory_limit: None,
        broker: None,
        egress: false,
        tail: Default::default(),
        capacity: h.p.capacity.try_acquire().unwrap(),
    });
    rt.ordinary_inflight.store(1, Ordering::Release);
    let h2 = h.clone();
    let patch = tokio::spawn(async move {
        h2.api(
            "PATCH",
            "/api/v1/apps/{id}/variables",
            "/api/v1/apps/notes/variables",
            Some(BOOTSTRAP),
            Some(json!({"variables": {"COLOR": {"value": "blue"}}})),
        )
        .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while h.p.active_view("notes").await.unwrap()["in_progress"] != true {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    patch.abort();
    assert!(patch.await.unwrap_err().is_cancelled());
    rt.ordinary_inflight.store(0, Ordering::Release);
    let _operation = tokio::time::timeout(std::time::Duration::from_secs(3), rt.op_lock.lock())
        .await
        .unwrap();
    let view = h.p.active_view("notes").await.unwrap();
    assert_eq!(view["in_progress"], false);
    assert_eq!(view["state"]["health"], "start_failed");
    assert_eq!(view["active_version"], "1");
    assert_eq!(
        h.p.db
            .with(|c| db::get_variable(c, "notes", "COLOR"))
            .unwrap()
            .as_deref(),
        Some("blue")
    );
}

#[tokio::test]
async fn first_activation_preflight_and_failure_without_a_previous_release() {
    let h = Harness::new().await;
    app_with_base(&h, "notes").await;
    let (s, b) = h.activate("notes", BOOTSTRAP, "1").await;
    assert_eq!((s, code(&b)), (StatusCode::NOT_FOUND, "release_not_found"));
    let (s, b) = h
        .send(
            "PUT",
            "/api/v1/apps/{id}/active",
            "/api/v1/apps/notes/active",
            BOOTSTRAP,
            json!({"version": "../x"}),
        )
        .await;
    assert_eq!((s, code(&b)), (StatusCode::BAD_REQUEST, "bad_request"));
    let zip = release_zip("1", r#","required_variables":["API_TOKEN","MODE_X"]"#, &[]);
    assert_eq!(
        h.upload("notes", BOOTSTRAP, zip).await.0,
        StatusCode::CREATED
    );
    // Missing variables block activation, not upload, and change nothing.
    let (s, b) = h.activate("notes", BOOTSTRAP, "1").await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNPROCESSABLE_ENTITY, "missing_variables")
    );
    assert_eq!(
        b["error"]["details"]["missing"],
        json!(["API_TOKEN", "MODE_X"])
    );
    let (s, b) = h
        .send("PATCH", "/api/v1/apps/{id}/variables", "/api/v1/apps/notes/variables", BOOTSTRAP,
              json!({"variables": {"API_TOKEN": {"value": "s3cr3t-token-value", "secret": true}, "MODE_X": {"value": "a"}}}))
        .await;
    assert_eq!(
        (s, &b["restart"]["outcome"]),
        (StatusCode::OK, &json!("dormant")),
        "{b}"
    );
    // No previous release: the start fails, the app stays undeployed, mode untouched.
    let (s, b) = h.activate("notes", BOOTSTRAP, "1").await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNPROCESSABLE_ENTITY, "activation_failed"),
        "{b}"
    );
    let d = &b["error"]["details"];
    assert_eq!(
        (d["outcome"].as_str(), d["recovery"].as_str()),
        (Some("failed"), Some("no_previous"))
    );
    assert_eq!(
        (
            d["active_version"].clone(),
            d["data_may_have_changed"].clone()
        ),
        (Value::Null, json!(false))
    );
    assert_eq!(d["errors"][0]["stage"], "start");
    assert_eq!(b["error"]["state"]["lifecycle"], "undeployed");
    assert!(!b.to_string().contains("s3cr3t-token-value"));
    // No filesystem path of the platform's own layout reaches the response.
    let leaked = |v: &Value| {
        let text = v.to_string();
        let root = h.dir.path().to_string_lossy().into_owned();
        text.contains(&root)
            || text.contains("/data/")
            || text.contains("/usr/")
            || text.contains("/tmp/")
    };
    assert!(!leaked(&b), "{b}");
    let (s, v) = h
        .get(
            "/api/v1/apps/{id}/active",
            "/api/v1/apps/notes/active",
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        (v["in_progress"].as_bool(), v["intent"].clone()),
        (Some(false), Value::Null)
    );
    assert_eq!(v["last"]["outcome"], "failed");
    assert_eq!(v["last"]["attempt_id"], d["record"]["attempt_id"]);
    assert!(v["last"].get("prior_lifecycle").is_none());
    // Still undeployed: the hostname keeps answering 503.
    let (s, _, b) = raw(&h.shared, "GET", "notes.example.test", "/", None, None).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::SERVICE_UNAVAILABLE, "app_undeployed")
    );
    // Break the release tree on disk so the start fails on a path the platform itself
    // names: the response still carries the reason without the directory.
    {
        use std::os::unix::fs::PermissionsExt;
        let release = h.p.app_dir("notes").join("releases").join("1");
        let writable = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(&release, writable.clone()).unwrap();
        std::fs::set_permissions(release.join("pb_hooks"), writable).unwrap();
        std::fs::remove_dir_all(release.join("pb_hooks")).unwrap();
    }
    let (s, b) = h.activate("notes", BOOTSTRAP, "1").await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNPROCESSABLE_ENTITY, "activation_failed"),
        "{b}"
    );
    let message = b["error"]["details"]["errors"][0]["message"]
        .as_str()
        .unwrap();
    assert!(!message.is_empty() && !leaked(&b), "{b}");
    let (_, log) = h
        .get(
            "/api/v1/apps/{id}/logs",
            "/api/v1/apps/notes/logs?limit=50",
            Some(BOOTSTRAP),
        )
        .await;
    assert!(
        !leaked(&log),
        "the retained log carries no platform paths: {log}"
    );
}

#[tokio::test]
async fn failed_target_and_failed_revert_keep_the_mode_and_the_previous_selection() {
    let h = Harness::new().await;
    app_with_base(&h, "notes").await;
    // This is about the target and the revert; the host's deploy backup (on by default, D83)
    // has no data to copy in this fixture and is covered by tests/backups.rs.
    let (s, b) = h
        .send(
            "PATCH",
            "/api/v1/backup-deploy",
            "/api/v1/backup-deploy",
            BOOTSTRAP,
            json!({"enabled": false}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    for v in ["1", "2"] {
        assert_eq!(
            h.upload("notes", BOOTSTRAP, release_zip(v, "", &[]))
                .await
                .0,
            StatusCode::CREATED
        );
    }
    seed_active(&h, "notes", "1", "ok");
    h.p.reload_routes().await.unwrap();
    // The same healthy version is a no-op that starts nothing.
    let (s, b) = h.activate("notes", BOOTSTRAP, "1").await;
    assert_eq!(
        (s, b["outcome"].as_str()),
        (StatusCode::OK, Some("unchanged")),
        "{b}"
    );
    assert_eq!(b["url"], "https://notes.example.test", "{b}");
    // Target fails, previous fails too (no launcher here): revert_failed, mode unchanged (D129).
    let (s, b) = h.activate("notes", BOOTSTRAP, "2").await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNPROCESSABLE_ENTITY, "activation_failed")
    );
    let d = &b["error"]["details"];
    assert_eq!(
        (d["outcome"].as_str(), d["active_version"].as_str()),
        (Some("revert_failed"), Some("1"))
    );
    assert_eq!(d["errors"].as_array().unwrap().len(), 2);
    assert_eq!(
        (
            d["errors"][0]["version"].as_str(),
            d["errors"][1]["version"].as_str()
        ),
        (Some("2"), Some("1"))
    );
    let st = &b["error"]["state"];
    assert_eq!(
        (
            st["mode"].as_str(),
            st["health"].as_str(),
            st["lifecycle"].as_str()
        ),
        (Some("on-demand"), Some("start_failed"), Some("deployed"))
    );
    // The failure earned a cooldown, so a request does not start a crash loop.
    let rt = h.p.existing_runtime("notes").unwrap();
    assert!(rt.cooldown.lock().unwrap().remaining().is_some());
    let (_, _, b) = raw(&h.shared, "GET", "notes.example.test", "/", None, None).await;
    assert_eq!(code(&b), "app_unavailable");
    // Not healthy: re-activating the same version is a real retry, not a no-op.
    let (s, b) = h.activate("notes", BOOTSTRAP, "1").await;
    assert_eq!(
        (s, b["error"]["details"]["outcome"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("failed")),
        "{b}"
    );
    assert_eq!(b["error"]["details"]["recovery"], "no_previous");
    // The active release cannot be deleted; an inactive one can.
    let hr = &h;
    let del = move |v: &'static str| async move {
        hr.api(
            "DELETE",
            "/api/v1/apps/{id}/releases/{version}",
            &format!("/api/v1/apps/notes/releases/{v}"),
            Some(BOOTSTRAP),
            None,
        )
        .await
    };
    let (s, _, b) = del("1").await;
    assert_eq!((s, code(&b)), (StatusCode::CONFLICT, "release_active"));
    let (s, _, _) = del("2").await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(entries(&releases_dir(&h, "notes")), ["1"]);
    let (s, _, b) = del("2").await;
    assert_eq!((s, code(&b)), (StatusCode::NOT_FOUND, "release_not_found"));
}

#[tokio::test]
async fn operations_are_serialised_and_capacity_is_checked_before_maintenance() {
    let h = Harness::new().await;
    app_with_base(&h, "notes").await;
    assert_eq!(
        h.upload("notes", BOOTSTRAP, release_zip("1", "", &[]))
            .await
            .0,
        StatusCode::CREATED
    );
    let rt = h.p.existing_runtime("notes").unwrap();
    {
        let _held = rt.op_lock.clone().try_lock_owned().unwrap();
        let (s, b) = h.activate("notes", BOOTSTRAP, "1").await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::CONFLICT, "operation_in_progress")
        );
        assert_eq!(b["error"]["state"]["lifecycle"], "undeployed");
        let (s, _, b) = h
            .api(
                "DELETE",
                "/api/v1/apps/{id}/releases/{version}",
                "/api/v1/apps/notes/releases/1",
                Some(BOOTSTRAP),
                None,
            )
            .await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::CONFLICT, "operation_in_progress")
        );
    }
    // Every worker slot taken: the activation is refused before anything changes.
    // D54: with no cap configured there are no slots to take, so set one explicitly.
    let (s, b) = h
        .send(
            "PATCH",
            "/api/v1/host/settings",
            "/api/v1/host/settings",
            BOOTSTRAP,
            json!({"max_active_workers": 1}),
        )
        .await;
    assert_eq!(
        (s, b["max_active_workers"].as_i64()),
        (StatusCode::OK, Some(1))
    );
    let mut held = Vec::new();
    while let Some(g) = h.p.capacity.try_acquire() {
        held.push(g);
    }
    let (s, b) = h.activate("notes", BOOTSTRAP, "1").await;
    assert_eq!((s, code(&b)), (StatusCode::SERVICE_UNAVAILABLE, "capacity"));
    let (_, v) = h
        .get(
            "/api/v1/apps/{id}/active",
            "/api/v1/apps/notes/active",
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(v["last"], Value::Null);
    drop(held);
    h.p.storage_floor.store(u64::MAX / 2, Ordering::Release);
    let (s, b) = h.activate("notes", BOOTSTRAP, "1").await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::INSUFFICIENT_STORAGE, "insufficient_storage")
    );
}

#[tokio::test]
async fn required_variables_of_the_active_release_cannot_be_deleted() {
    let h = Harness::new().await;
    app_with_base(&h, "notes").await;
    let zip = release_zip("1", r#","required_variables":["API_TOKEN"]"#, &[]);
    assert_eq!(
        h.upload("notes", BOOTSTRAP, zip).await.0,
        StatusCode::CREATED
    );
    let hr = &h;
    let patch = move |vars: Value| async move {
        hr.send(
            "PATCH",
            "/api/v1/apps/{id}/variables",
            "/api/v1/apps/notes/variables",
            BOOTSTRAP,
            json!({"variables": vars}),
        )
        .await
    };
    assert_eq!(
        patch(json!({"API_TOKEN": {"value": "x", "secret": true}}))
            .await
            .0,
        StatusCode::OK
    );
    // Not active yet: deletion is allowed.
    assert_eq!(patch(json!({"API_TOKEN": null})).await.0, StatusCode::OK);
    assert_eq!(
        patch(json!({"API_TOKEN": {"value": "y"}})).await.0,
        StatusCode::OK
    );
    seed_active(&h, "notes", "1", "ok");
    let (s, b) = patch(json!({"API_TOKEN": null, "OTHER": {"value": "1"}})).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNPROCESSABLE_ENTITY, "required_variable")
    );
    assert_eq!(b["error"]["details"]["name"], "API_TOKEN");
    let (_, vars) = h
        .get(
            "/api/v1/apps/{id}/variables",
            "/api/v1/apps/notes/variables",
            Some(BOOTSTRAP),
        )
        .await;
    assert!(
        vars["variables"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["name"] != "OTHER"),
        "atomic"
    );
    // A new value is fine; a dormant app stays dormant.
    let (s, b) = patch(json!({"API_TOKEN": {"value": "z"}})).await;
    assert_eq!(
        (s, &b["restart"]["outcome"]),
        (StatusCode::OK, &json!("dormant"))
    );
}

#[tokio::test]
async fn worker_environment_holds_only_ordinary_variables_with_secrets_decrypted() {
    let h = Harness::new().await;
    app_with_base(&h, "notes").await;
    h.create_app("other").await;
    for (app, vars) in [
        (
            "notes",
            json!({"PLAIN": {"value": "p"}, "TOKEN": {"value": "t0p-s3cret", "secret": true}}),
        ),
        ("other", json!({"FOREIGN": {"value": "nope"}})),
    ] {
        let (s, _) = h
            .send(
                "PATCH",
                "/api/v1/apps/{id}/variables",
                &format!("/api/v1/apps/{app}/variables"),
                BOOTSTRAP,
                json!({"variables": vars}),
            )
            .await;
        assert_eq!(s, StatusCode::OK);
    }
    let (env, secrets) = h.p.worker_env("notes").await.unwrap();
    assert_eq!(
        env,
        vec![
            ("PLAIN".to_string(), "p".to_string()),
            ("TOKEN".to_string(), "t0p-s3cret".to_string())
        ]
    );
    assert_eq!(secrets, ["t0p-s3cret"]);
}

#[tokio::test]
async fn restart_recovers_interrupted_operations_and_sweeps_release_debris() {
    let h = Harness::new().await;
    app_with_base(&h, "notes").await;
    assert_eq!(
        h.upload("notes", BOOTSTRAP, release_zip("1", "", &[]))
            .await
            .0,
        StatusCode::CREATED
    );
    assert_eq!(
        h.upload("notes", BOOTSTRAP, release_zip("2", "", &[]))
            .await
            .0,
        StatusCode::CREATED
    );
    seed_active(&h, "notes", "1", "ok");
    // A gateway that died mid-activation left maintenance and an intent behind.
    let intent = json!({"kind": "activation", "attempt_id": "a_crash", "attempted_version": "2", "previous_version": "1",
                        "started_at": "2026-12-01T00:00:00Z", "prior_lifecycle": "deployed"});
    assert!(
        h.p.db
            .with(|c| db::begin_operation(c, "notes", &intent.to_string(), None))
            .unwrap()
            .unwrap()
    );
    // ... plus staging and an unpublished release directory.
    let app = h.p.app_dir("notes");
    std::fs::create_dir_all(app.join("tmp/staging-deadbeef/pb_hooks")).unwrap();
    std::fs::create_dir_all(app.join("releases/9/pb_public")).unwrap();
    std::fs::set_permissions(
        app.join("releases/9"),
        std::fs::Permissions::from_mode(0o555),
    )
    .unwrap();
    let dir = h.close();
    let p = start(
        dir.path(),
        &[],
        std::sync::Arc::new(FakeProvisioner::default()),
    )
    .await
    .unwrap();
    let v = p.active_view("notes").await.unwrap();
    assert_eq!(
        (v["in_progress"].as_bool(), v["active_version"].as_str()),
        (Some(false), Some("1"))
    );
    assert_eq!(
        (
            v["last"]["outcome"].as_str(),
            v["last"]["attempt_id"].as_str()
        ),
        (Some("interrupted"), Some("a_crash"))
    );
    assert_eq!(
        (
            v["state"]["lifecycle"].as_str(),
            v["state"]["health"].as_str()
        ),
        (Some("deployed"), Some("unknown"))
    );
    assert!(v["last"].get("prior_lifecycle").is_none());
    assert_eq!(entries(&app.join("releases")), ["1", "2"]);
    assert!(entries(&app.join("tmp")).is_empty());
}

#[tokio::test]
async fn activation_timeout_leaves_the_operation_locked_and_pollable() {
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };
    use tokio::time::{advance, pause, resume};

    let h = Arc::new(Harness::new().await);
    app_with_base(&h, "notes").await;
    assert_eq!(
        h.upload("notes", BOOTSTRAP, release_zip("1", "", &[]))
            .await
            .0,
        StatusCode::CREATED
    );
    // Stall the detached task after the durable intent, before launching anything.
    let reload = h.p.reload_lock.lock().await;
    pause();
    let client = {
        let h = h.clone();
        tokio::spawn(async move { h.activate("notes", BOOTSTRAP, "1").await })
    };
    let wait_until = Instant::now() + Duration::from_secs(3);
    // Keep the scheduler runnable until SQLite publishes the intent, without advancing time.
    let view = loop {
        let view = h.p.db.with(|c| db::get_app(c, "notes").unwrap().unwrap());
        if let Some(intent) = view.activation_intent {
            break serde_json::from_str::<Value>(&intent).unwrap();
        }
        assert!(
            Instant::now() < wait_until,
            "activation never reached maintenance"
        );
        tokio::task::yield_now().await;
    };
    advance(Duration::from_secs(57)).await;
    assert!(!client.is_finished());
    advance(Duration::from_secs(1)).await;
    let (status, body) = client.await.unwrap();
    resume();
    assert_eq!(
        (status, code(&body)),
        (StatusCode::GATEWAY_TIMEOUT, "activation_timeout")
    );
    assert_eq!(body["error"]["details"]["attempt_id"], view["attempt_id"]);
    assert_eq!(body["error"]["details"]["attempted_version"], "1");
    let pending = h.p.active_view("notes").await.unwrap();
    assert_eq!(pending["in_progress"], true);
    assert_eq!(pending["intent"]["attempt_id"], view["attempt_id"]);
    let (status, conflict) = h.activate("notes", BOOTSTRAP, "1").await;
    assert_eq!(
        (status, code(&conflict)),
        (StatusCode::CONFLICT, "operation_in_progress")
    );

    drop(reload);
    let rt = h.p.existing_runtime("notes").unwrap();
    let _operation = tokio::time::timeout(Duration::from_secs(3), rt.op_lock.lock())
        .await
        .unwrap();
    let done = h.p.active_view("notes").await.unwrap();
    assert_eq!(done["in_progress"], false);
    assert_eq!(done["last"]["attempt_id"], view["attempt_id"]);
    assert_eq!(done["last"]["outcome"], "failed");
}

#[tokio::test]
async fn deleting_an_app_removes_its_sealed_releases_and_rows() {
    let h = Harness::new().await;
    app_with_base(&h, "notes").await;
    assert_eq!(
        h.upload(
            "notes",
            BOOTSTRAP,
            release_zip("1", "", &[("pb_public/a/b/c.txt", b"x")])
        )
        .await
        .0,
        StatusCode::CREATED
    );
    let (s, _, b) = h
        .api(
            "DELETE",
            "/api/v1/apps/{id}",
            "/api/v1/apps/notes?confirm=notes",
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert!(!h.p.app_dir("notes").exists());
    assert!(entries(&h.p.paths.apps).is_empty());
    let n: i64 = h.p.db.with(|c| {
        c.query_row("SELECT COUNT(*) FROM releases", [], |r| r.get(0))
            .unwrap()
    });
    assert_eq!(n, 0);
}

/// D9: one runtime-compatibility policy for every start path. A release stored while a
/// different runtime was bundled (the image-change upgrade case) is refused identically at
/// activation, at restart and on the traffic wake path, and its worker never starts. The
/// recovery is the same everywhere: re-upload a release built for the bundled version, or
/// restore the image that produced it. Nothing is upgraded silently.
#[tokio::test]
async fn an_incompatible_stored_release_is_refused_at_activation_restart_and_start() {
    let h = Harness::new().await;
    app_with_base(&h, "notes").await;
    assert_eq!(
        h.upload("notes", BOOTSTRAP, release_zip("1", "", &[]))
            .await
            .0,
        StatusCode::CREATED
    );
    // The app was deployed under an older image: the stored manifest names that runtime.
    h.p.db.with(|c| {
        c.execute(
            "UPDATE releases SET manifest=?2 WHERE app_id=?1 AND version='1'",
            rusqlite::params!["notes", r#"{"version":"1","pocketbase":"0.39.0"}"#],
        )
        .unwrap()
    });

    // Activation: the preflight refuses before any state change.
    let (s, b) = h.activate("notes", BOOTSTRAP, "1").await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNPROCESSABLE_ENTITY, "incompatible_runtime"),
        "{b}"
    );
    assert_eq!(
        (
            b["error"]["details"]["required"].as_str(),
            b["error"]["details"]["available"].as_str()
        ),
        (Some("0.39.0"), Some(runtime::latest()))
    );
    let v = h.p.active_view("notes").await.unwrap();
    assert_eq!(
        (
            v["in_progress"].as_bool(),
            v["intent"].is_null(),
            v["last"].is_null()
        ),
        (Some(false), true, true),
        "a refused activation leaves no intent and no attempt record: {v}"
    );

    // Restart: refused, and the app is left exactly as it was (still the active version,
    // health unchanged, no maintenance record).
    seed_active(&h, "notes", "1", "unknown");
    let (s, b) = h
        .send(
            "POST",
            "/api/v1/apps/{id}/restart",
            "/api/v1/apps/notes/restart",
            BOOTSTRAP,
            json!({}),
        )
        .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNPROCESSABLE_ENTITY, "restart_failed"),
        "{b}"
    );
    let errors = b["error"]["details"]["errors"].as_array().expect("errors");
    assert_eq!(errors.len(), 1);
    let message = errors[0]["message"].as_str().unwrap_or_default();
    assert_eq!(
        (errors[0]["version"].as_str(), errors[0]["stage"].as_str()),
        (Some("1"), Some("start")),
        "the refusal names the release and the start stage: {errors:?}"
    );
    assert!(
        message.contains("0.39.0") && message.contains(runtime::latest()),
        "the refusal names both runtimes: {message}"
    );
    let v = h.p.active_view("notes").await.unwrap();
    assert_eq!(
        (
            v["active_version"].as_str(),
            v["state"]["lifecycle"].as_str(),
            v["in_progress"].as_bool()
        ),
        (Some("1"), Some("deployed"), Some(false)),
        "a refused restart changes nothing: {v}"
    );
    assert!(v["last"].is_null(), "no restart attempt was recorded: {v}");

    // Wake path (`start_worker`, what a routed request uses): the same policy applies inside
    // `launch()`, so the wake fails exactly like any other failed start — `503` at the proxy,
    // `health: start_failed`, the D30 cooldown, and no worker. The message is the ordinary
    // start-failure text (the compatibility reason goes to the app's log), which is what the
    // refusal looks like to an operator watching a wake.
    assert_eq!(
        h.send(
            "PATCH",
            "/api/v1/apps/{id}/variables",
            "/api/v1/apps/notes/variables",
            BOOTSTRAP,
            json!({"variables": {"PLATFORM_MODE": {"value": "on-demand"}}})
        )
        .await
        .0,
        StatusCode::OK
    );
    let route =
        h.p.route_snapshot()
            .values()
            .find(|r| r.id == "notes")
            .cloned()
            .expect("route");
    h.p.existing_runtime("notes")
        .unwrap()
        .cooldown
        .lock()
        .unwrap()
        .clear();
    let mut slot = None;
    h.p.start_worker(&route, &mut slot, StartReason::Request)
        .await
        .expect_err("an incompatible release is not started");
    assert!(slot.is_none(), "no worker was started");
    assert_eq!(
        h.p.existing_runtime("notes").unwrap().runtime_name(),
        "stopped",
        "the runtime is left stopped, never running unvalidated code"
    );
    assert_eq!(
        h.p.db
            .with(|c| db::get_app(c, "notes").unwrap().unwrap())
            .health,
        "start_failed",
        "the wake path records the failed start like any other start failure"
    );
    // The log carries the compatibility reason and names both versions.
    let (s, log) = h
        .get(
            "/api/v1/apps/{id}/logs",
            "/api/v1/apps/notes/logs?limit=20",
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let text = log.to_string();
    assert!(
        text.contains("requires PocketBase 0.39.0")
            && text.contains(&format!("this app runs PocketBase {}", runtime::latest())),
        "the failed wake logged the compatibility refusal: {text}"
    );
    // A start also refuses when the stored manifest itself is unreadable.
    h.p.db.with(|c| {
        c.execute(
            "UPDATE releases SET manifest='not json' WHERE app_id=?1 AND version='1'",
            rusqlite::params!["notes"],
        )
        .unwrap()
    });
    h.p.existing_runtime("notes")
        .unwrap()
        .cooldown
        .lock()
        .unwrap()
        .clear();
    let mut slot = None;
    h.p.start_worker(&route, &mut slot, StartReason::Request)
        .await
        .expect_err("an unreadable manifest is not started");
    assert!(slot.is_none());

    // The supported path back: a release whose manifest matches the bundled runtime starts
    // through the same check. (The launcher is absent here, so the failure is the launcher,
    // proof that the compatibility gate let it through.)
    h.p.db.with(|c| {
        c.execute(
            "UPDATE releases SET manifest=?2 WHERE app_id=?1 AND version='1'",
            rusqlite::params![
                "notes",
                format!(r#"{{"version":"1","pocketbase":"v{}"}}"#, runtime::latest())
            ],
        )
        .unwrap()
    });
    h.p.existing_runtime("notes")
        .unwrap()
        .cooldown
        .lock()
        .unwrap()
        .clear();
    let mut slot = None;
    let e =
        h.p.start_worker(&route, &mut slot, StartReason::Request)
            .await
            .expect_err("no launcher in this harness")
            .to_string();
    assert!(
        !e.contains("requires PocketBase"),
        "past the runtime gate: {e}"
    );
}

// ---------------------------------------------------------------- D58 release notes

const NOTES: &str = "release_notes";

fn notes_of(release: &Value) -> Option<&str> {
    release[NOTES]
        .as_str()
        .inspect(|_| assert_ne!(release[NOTES], Value::Null))
}

#[tokio::test]
async fn release_notes_ride_an_optional_header_and_stay_immutable() {
    let h = Harness::new().await;
    app_with_base(&h, "notes").await;
    let header = platform_gateway::naming::NOTES_HEADER;
    let zip = release_zip("1.0.0", r#","name":"Notes""#, &[]);

    // Absent header: the field is present and null, and nothing else changes.
    let (s, b) = h.upload("notes", BOOTSTRAP, zip.clone()).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert_eq!(b["release"][NOTES], Value::Null);
    // Identical retry without a note is still the ordinary idempotent read.
    let (s, b) = h.upload("notes", BOOTSTRAP, zip.clone()).await;
    assert_eq!((s, &b["created"]), (StatusCode::OK, &json!(false)), "{b}");
    assert_eq!(b["release"][NOTES], Value::Null);

    // A note is stored trimmed and returned verbatim on the upload and on every read.
    let note = "Fix the note list paging - 42 tickets closed";
    let (s, b) = h
        .upload_with(
            "notes",
            BOOTSTRAP,
            release_zip("2.0.0", "", &[]),
            &[(header, &format!("  {note}  "))],
        )
        .await
        .expect("a sendable note header");
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert_eq!(notes_of(&b["release"]), Some(note));
    let (_, list) = h
        .get(
            "/api/v1/apps/{id}/releases",
            "/api/v1/apps/notes/releases",
            Some(BOOTSTRAP),
        )
        .await;
    let listed: Vec<(Option<&str>, &str)> = list["releases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (notes_of(r), r["version"].as_str().unwrap()))
        .collect();
    assert_eq!(listed, [(Some(note), "2.0.0"), (None, "1.0.0")]);
    // A reload (a second gateway start over the same data dir) reads the note back.
    let reopened = h.p.db.with(|c| db::list_releases(c, "notes").unwrap());
    assert_eq!(
        reopened
            .iter()
            .map(|r| r.notes.as_deref())
            .collect::<Vec<_>>(),
        [Some(note), None]
    );

    // An identical retry carrying a different note is still `200 created: false` and the
    // stored note is never rewritten — retries cannot silently edit history.
    let (s, b) = h
        .upload_with(
            "notes",
            BOOTSTRAP,
            zip.clone(),
            &[(header, "retried with other text")],
        )
        .await
        .expect("a sendable note header");
    assert_eq!((s, &b["created"]), (StatusCode::OK, &json!(false)), "{b}");
    // The original upload of version 1.0.0 carried no note, and a retry cannot add one.
    assert_eq!(b["release"][NOTES], Value::Null);
    let (s, b) = h
        .upload_with("notes", BOOTSTRAP, zip, &[(header, &"x".repeat(1000))])
        .await
        .expect("a sendable note header");
    assert_eq!(
        (s.as_u16(), b["created"].as_bool(), &b["release"][NOTES]),
        (200, Some(false), &Value::Null)
    );

    // Conflicting content under a used version keeps its own error and the stored note.
    let (s, b) = h
        .upload_with(
            "notes",
            BOOTSTRAP,
            release_zip("2.0.0", "", &[("pb_public/a.txt", b"changed")]),
            &[(header, "conflicting upload")],
        )
        .await
        .expect("a sendable note header");
    assert_eq!((s, code(&b)), (StatusCode::CONFLICT, "version_conflict"));
    let stored =
        h.p.db
            .with(|c| db::get_release(c, "notes", "2.0.0").unwrap().unwrap());
    assert_eq!(stored.notes.as_deref(), Some(note));
    assert!(entries(&h.p.app_dir("notes").join("tmp")).is_empty());
}

#[tokio::test]
async fn release_notes_are_bounded_single_line_text() {
    let h = Harness::new().await;
    app_with_base(&h, "notes").await;
    let header = platform_gateway::naming::NOTES_HEADER;
    // A value that no HTTP client can put on the wire (a newline, a CR) never reaches the
    // gateway; the API-level refusal for control characters is unit-tested on the rule
    // below, and the over-long note exercises the same pre-body rejection here.
    assert!(
        h.upload_with(
            "notes",
            BOOTSTRAP,
            b"not a zip".to_vec(),
            &[(header, "line one\nline two")]
        )
        .await
        .is_none()
    );
    // Over the bound (1001 characters), also before the archive is read.
    // (The bound counts characters: Latin-1 header bytes carry it, so a note is not
    // limited to ASCII; a multi-byte UTF-8 note must arrive as valid header bytes.)
    let over = "\u{e9}".repeat(1001);
    let (s, b) = h
        .upload_with(
            "notes",
            BOOTSTRAP,
            b"not a zip".to_vec(),
            &[(header, &over)],
        )
        .await
        .expect("a sendable note header");
    assert_eq!(
        (s, code(&b)),
        (StatusCode::BAD_REQUEST, "release_notes_invalid")
    );
    // Blank or whitespace-only is no note at all, not an error.
    let (s, b) = h
        .upload_with(
            "notes",
            BOOTSTRAP,
            release_zip("1", "", &[]),
            &[(header, "   ")],
        )
        .await
        .expect("a sendable note header");
    assert_eq!(
        (s, b["release"][NOTES].as_str()),
        (StatusCode::CREATED, None),
        "{b}"
    );
    // Exactly 1000 characters fills the bound (one more is refused above).
    let longest = "x".repeat(1000);
    let (s, b) = h
        .upload_with(
            "notes",
            BOOTSTRAP,
            release_zip("2", "", &[]),
            &[(header, &longest)],
        )
        .await
        .expect("a sendable note header");
    assert_eq!(
        (s, notes_of(&b["release"])),
        (StatusCode::CREATED, Some(longest.as_str())),
        "{b}"
    );
    // The stored note is never markup: it is returned unchanged, angle brackets included.
    let markup = "<img src=x onerror=alert(1)> & <b>bold</b>";
    let (s, b) = h
        .upload_with(
            "notes",
            BOOTSTRAP,
            release_zip("3", "", &[]),
            &[(header, markup)],
        )
        .await
        .expect("a sendable note header");
    assert_eq!(
        (s, notes_of(&b["release"])),
        (StatusCode::CREATED, Some(markup))
    );
}

#[tokio::test]
async fn release_notes_are_not_part_of_the_content_identity() {
    // D8: the content hash covers the release tree only, so a note never changes which
    // uploads are considered identical (and never needs the ZIP rebuilt).
    let h = Harness::new().await;
    app_with_base(&h, "notes").await;
    let header = platform_gateway::naming::NOTES_HEADER;
    let (s, first) = h
        .upload_with(
            "notes",
            BOOTSTRAP,
            release_zip("1", "", &[]),
            &[(header, "first note")],
        )
        .await
        .expect("a sendable note header");
    assert_eq!(s, StatusCode::CREATED);
    let (s, second) = h
        .upload_with(
            "notes",
            BOOTSTRAP,
            release_zip("1", "", &[]),
            &[(header, "second note")],
        )
        .await
        .expect("a sendable note header");
    assert_eq!(
        (
            s,
            second["created"].as_bool(),
            second["release"]["content_hash"].as_str()
        ),
        (
            StatusCode::OK,
            Some(false),
            first["release"]["content_hash"].as_str()
        )
    );
    assert_eq!(notes_of(&second["release"]), Some("first note"));
}

// ---------------------------------------------------------------- D85: Upload Releases

async fn issue_key(h: &Harness, scope: Value) -> String {
    let (s, b) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": "k", "scope": scope, "expires_at": null}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    b["token"].as_str().unwrap().to_string()
}

fn single(app: &str, permissions: Value) -> Value {
    json!({"type": "app", "app": app, "permissions": permissions})
}

fn app_state(h: &Harness, app: &str) -> (String, Option<String>, String) {
    let a = app.to_string();
    h.p.db.with(move |c| {
        let r = db::get_app(c, &a).unwrap().unwrap();
        (r.lifecycle, r.active_version, r.health)
    })
}

/// An Upload Releases key stores a release and reads the release views; it cannot promote,
/// delete, run or reach anything else, only for the app it names, and a staged upload leaves
/// the running app exactly as it was.
#[tokio::test]
async fn upload_only_key_stages_a_release_and_cannot_promote_or_reach_anything_else() {
    let h = Harness::new().await;
    app_with_base(&h, "alpha").await;
    h.create_app("bravo").await;
    h.create_app("charlie").await;
    assert_eq!(
        h.upload("alpha", BOOTSTRAP, release_zip("1", "", &[]))
            .await
            .0,
        StatusCode::CREATED
    );
    seed_active(&h, "alpha", "1", "ok");
    // Upload on alpha only; Deploy only on bravo (no cross-app union); charlie is outside.
    let up = issue_key(
        &h,
        json!({"type": "apps", "apps": [
            {"app": "alpha", "permissions": {"upload_releases": true}},
            {"app": "bravo", "permissions": {"deploy": true}}]}),
    )
    .await;
    let before = app_state(&h, "alpha");

    let (s, b) = h
        .upload(
            "alpha",
            &up,
            release_zip("2", r#","description":"next""#, &[]),
        )
        .await;
    assert_eq!(
        (s, &b["release"]["staged"]),
        (StatusCode::CREATED, &json!(true)),
        "{b}"
    );
    // The same version again is the idempotent answer, not a rewrite.
    assert_eq!(
        h.upload(
            "alpha",
            &up,
            release_zip("2", r#","description":"next""#, &[])
        )
        .await
        .0,
        StatusCode::OK
    );
    let (s, b) = h
        .upload(
            "alpha",
            &up,
            release_zip("2", r#","description":"other""#, &[]),
        )
        .await;
    assert_eq!((s, code(&b)), (StatusCode::CONFLICT, "version_conflict"));
    // The running app is untouched: same release, same state, no operation recorded.
    assert_eq!(app_state(&h, "alpha"), before);

    // The release views are readable; the active one is not staged, the upload is.
    let (s, b) = h
        .get(
            "/api/v1/apps/{id}/releases",
            "/api/v1/apps/alpha/releases",
            Some(&up),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let staged: Vec<(&str, bool, bool)> = b["releases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["version"].as_str().unwrap(),
                r["active"].as_bool().unwrap(),
                r["staged"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(staged, vec![("2", false, true), ("1", true, false)]);
    for (template, path) in [
        ("/api/v1/apps/{id}", "/api/v1/apps/alpha"),
        ("/api/v1/apps/{id}/active", "/api/v1/apps/alpha/active"),
    ] {
        assert_eq!(
            h.get(template, path, Some(&up)).await.0,
            StatusCode::OK,
            "{path}"
        );
    }

    // Nothing else opens: no promotion, deletion, lifecycle, variables, logs or backups.
    let denied = |s: StatusCode, b: &Value| {
        (s, code(b).to_string()) == (StatusCode::FORBIDDEN, "forbidden_scope".into())
    };
    let (s, b) = h.activate("alpha", &up, "2").await;
    assert!(denied(s, &b), "activate: {s} {b}");
    // Raw requests: the denial is the generic scope refusal, not an operation-specific answer.
    for (method, path) in [
        ("DELETE", "/api/v1/apps/alpha/releases/2"),
        ("POST", "/api/v1/apps/alpha/restart"),
        ("POST", "/api/v1/apps/alpha/stop"),
        ("PATCH", "/api/v1/apps/alpha/variables"),
        ("GET", "/api/v1/apps/alpha/variables"),
        ("GET", "/api/v1/apps/alpha/logs"),
        ("POST", "/api/v1/apps/alpha/backups"),
    ] {
        let (s, _, b) = raw(
            &h.shared,
            method,
            MGMT,
            path,
            Some(&up),
            Some(("application/json", b"{}".to_vec())),
        )
        .await;
        assert!(denied(s, &b), "{method} {path}: {s} {b}");
    }
    // Multi-app isolation: Deploy on bravo does not let it upload there, and upload on alpha
    // opens nothing on bravo or charlie.
    let (s, b) = h.upload("bravo", &up, release_zip("1", "", &[])).await;
    assert!(denied(s, &b), "bravo upload: {s} {b}");
    let (s, b) = h.upload("charlie", &up, release_zip("1", "", &[])).await;
    assert_eq!((s, code(&b)), (StatusCode::NOT_FOUND, "app_not_found"));
    assert_eq!(
        h.get(
            "/api/v1/apps/{id}/releases",
            "/api/v1/apps/bravo/releases",
            Some(&up)
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        app_state(&h, "alpha"),
        before,
        "refused calls changed nothing"
    );
}

/// Deploy alone promotes a staged release but cannot upload; both together, with or without Data access,
/// do both. A promotion that fails still leaves the release staged.
#[tokio::test]
async fn deploy_promotes_what_upload_staged_and_combined_and_full_keys_do_both() {
    let h = Harness::new().await;
    app_with_base(&h, "alpha").await;
    let up = issue_key(&h, single("alpha", json!({"upload_releases": true}))).await;
    let deploy = issue_key(&h, single("alpha", json!({"deploy": true}))).await;
    let both = issue_key(
        &h,
        single("alpha", json!({"upload_releases": true, "deploy": true})),
    )
    .await;
    let admin = issue_key(
        &h,
        single(
            "alpha",
            json!({"deploy":true,"upload_releases":true,"data_access":true}),
        ),
    )
    .await;
    let legacy = h.app_key("alpha").await;

    assert_eq!(
        h.upload("alpha", &up, release_zip("1", "", &[])).await.0,
        StatusCode::CREATED
    );
    // Deploy-only cannot upload, whether the version exists or not.
    for v in ["1", "2"] {
        let (s, b) = h.upload("alpha", &deploy, release_zip(v, "", &[])).await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::FORBIDDEN, "forbidden_scope"),
            "deploy upload v{v}"
        );
    }
    // It reads the release it did not upload, and promotes it through the one endpoint: the
    // start has no launcher here, so it fails and the release is still never-activated.
    let (s, b) = h
        .get(
            "/api/v1/apps/{id}/releases",
            "/api/v1/apps/alpha/releases",
            Some(&deploy),
        )
        .await;
    assert_eq!(
        (s, &b["releases"][0]["staged"]),
        (StatusCode::OK, &json!(true)),
        "{b}"
    );
    let (s, b) = h.activate("alpha", &deploy, "1").await;
    assert_ne!(s, StatusCode::FORBIDDEN, "Deploy reaches activation: {b}");
    let (_, b) = h
        .get(
            "/api/v1/apps/{id}/releases",
            "/api/v1/apps/alpha/releases",
            Some(&deploy),
        )
        .await;
    assert_eq!(
        b["releases"][0]["staged"],
        json!(true),
        "a failed promotion stamps nothing"
    );

    for (name, key, version) in [
        ("both", &both, "2"),
        ("admin", &admin, "3"),
        ("default", &legacy, "4"),
    ] {
        let (s, b) = h.upload("alpha", key, release_zip(version, "", &[])).await;
        assert_eq!(s, StatusCode::CREATED, "{name} uploads: {b}");
        let (s, b) = h.activate("alpha", key, version).await;
        assert_ne!(s, StatusCode::FORBIDDEN, "{name} promotes: {b}");
    }
    // Discovery states exactly what each key holds.
    let perms = |key: String| {
        let h = &h;
        async move {
            let (_, b) = h.get("/api/v1/info", "/api/v1/info", Some(&key)).await;
            b["caller"]["effective_permissions"].clone()
        }
    };
    let all = |upload, deploy, admin_on| json!({"upload_releases": upload, "deploy": deploy, "data_access": admin_on});
    assert_eq!(perms(up).await, all(true, false, false));
    assert_eq!(perms(deploy).await, all(false, true, false));
    assert_eq!(perms(both).await, all(true, true, false));
    assert_eq!(perms(admin).await, all(true, true, true));
    assert_eq!(
        perms(legacy).await,
        all(true, true, false),
        "a key issued without permissions keeps the Deploy bundle"
    );
}

/// A key that creates an app (D64) can upload to it and promote there.
#[tokio::test]
async fn a_created_app_grants_its_creating_key_upload_and_deploy() {
    let h = Harness::new().await;
    app_with_base(&h, "alpha").await;
    let key = issue_key(
        &h,
        json!({"type": "apps", "apps": [{"app": "alpha", "permissions": {"deploy": true}}],
               "app_management": {"create_apps": true, "max_apps": 2}}),
    )
    .await;
    let (s, b) = h
        .send(
            "POST",
            "/api/v1/apps",
            "/api/v1/apps",
            &key,
            json!({"id": "fresh"}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert_eq!(
        h.upload("fresh", &key, release_zip("1", "", &[])).await.0,
        StatusCode::CREATED
    );
    let (s, b) = h.activate("fresh", &key, "1").await;
    assert_ne!(s, StatusCode::FORBIDDEN, "{b}");
    // The Deploy-only entry the issuer chose for alpha stays Deploy-only.
    let (s, b) = h.upload("alpha", &key, release_zip("1", "", &[])).await;
    assert_eq!((s, code(&b)), (StatusCode::FORBIDDEN, "forbidden_scope"));
}

// ------------------------------------------- D85: in-flight permission downgrade rechecks

/// Id of the key most recently issued (the id is not part of the issue response's token).
fn last_key_id(h: &Harness) -> String {
    h.p.db.with(|c| {
        c.query_row("SELECT id FROM keys ORDER BY rowid DESC LIMIT 1", [], |r| {
            r.get(0)
        })
        .unwrap()
    })
}

/// Rewrite a key's stored grant for one app, as if it were downgraded after the HTTP
/// middleware had already accepted the request.
fn set_grant(h: &Harness, key_id: &str, app: &str, bits: u8) {
    let (k, a) = (key_id.to_string(), app.to_string());
    h.p.db.with(move |c| {
        c.execute(
            "UPDATE keys SET app_permissions = ?2 WHERE id = ?1",
            rusqlite::params![k, bits],
        )
        .unwrap();
        c.execute(
            "UPDATE key_app_scopes SET permissions = ?3 WHERE key_id = ?1 AND app_id = ?2",
            rusqlite::params![k, a, bits],
        )
        .unwrap();
    });
}

const GRANULAR: u8 = 1 << 5;
const UPLOAD: u8 = 64;
const DEPLOY: u8 = 1;
const DATA: u8 = 2;

#[tokio::test]
async fn upload_rechecks_upload_releases_at_publication() {
    let h = Harness::new().await;
    app_with_base(&h, "alpha").await;
    h.create_app("bravo").await;
    assert_eq!(
        h.upload("alpha", BOOTSTRAP, release_zip("1", "", &[]))
            .await
            .0,
        StatusCode::CREATED
    );
    let app = h.p.db.with(|c| db::get_app(c, "alpha").unwrap().unwrap());
    // Single-app and multi-app keys; the multi-app one also holds Upload on another app, which
    // must not count for alpha (D60).
    issue_key(&h, single("alpha", json!({"upload_releases": true}))).await;
    let single_id = last_key_id(&h);
    issue_key(
        &h,
        json!({"type": "apps", "apps": [
            {"app": "alpha", "permissions": {"upload_releases": true}},
            {"app": "bravo", "permissions": {"upload_releases": true}}]}),
    )
    .await;
    let multi_id = last_key_id(&h);

    for (id, others) in [(&single_id, false), (&multi_id, true)] {
        // Downgraded to Deploy only (and to nothing): an identical upload, a new one and a
        // conflicting one are all refused at publication, and nothing is stored.
        for bits in [GRANULAR | DEPLOY, GRANULAR] {
            set_grant(&h, id, "alpha", bits);
            for zip in [
                release_zip("1", "", &[]),
                release_zip("1", r#", "name":"Changed""#, &[]),
                release_zip("2", "", &[]),
            ] {
                let e =
                    h.p.upload_release(
                        app.clone(),
                        Some(id.clone()),
                        zip.into(),
                        None,
                        release::ArchiveFormat::Zip,
                    )
                    .await
                    .unwrap_err();
                assert_eq!(e.code, "forbidden_scope", "bits {bits} others {others}");
            }
        }
        // Explicit upload still works alongside Data access.
        set_grant(&h, id, "alpha", GRANULAR | DATA | UPLOAD);
        let (created, _) =
            h.p.upload_release(
                app.clone(),
                Some(id.clone()),
                release_zip("2", "", &[]).into(),
                None,
                release::ArchiveFormat::Zip,
            )
            .await
            .unwrap_or_else(|e| panic!("explicit upload: {}", e.code));
        assert!(created);
        h.p.db.with(|c| {
            c.execute("DELETE FROM releases WHERE version = '2'", [])
                .unwrap()
        });
    }
    let n: i64 = h.p.db.with(|c| {
        c.query_row(
            "SELECT COUNT(*) FROM releases WHERE app_id = 'alpha'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    });
    assert_eq!(n, 1, "only the bootstrap upload is stored");
}

#[tokio::test]
async fn activation_and_release_deletion_recheck_deploy_in_flight() {
    let h = Harness::new().await;
    app_with_base(&h, "alpha").await;
    h.create_app("bravo").await;
    for v in ["1", "2"] {
        assert_eq!(
            h.upload("alpha", BOOTSTRAP, release_zip(v, "", &[]))
                .await
                .0,
            StatusCode::CREATED
        );
    }
    seed_active(&h, "alpha", "1", "ok");
    issue_key(
        &h,
        json!({"type": "apps", "apps": [
            {"app": "alpha", "permissions": {"deploy": true}},
            {"app": "bravo", "permissions": {"deploy": true}}]}),
    )
    .await;
    let id = last_key_id(&h);
    let before = app_state(&h, "alpha");

    // Downgraded to Upload Releases only (or nothing) after the request was accepted. Deploy
    // on bravo does not carry over to alpha.
    for bits in [GRANULAR | UPLOAD, GRANULAR] {
        set_grant(&h, &id, "alpha", bits);
        let e =
            h.p.activate("alpha".into(), "2".into(), Some(id.clone()))
                .await
                .unwrap_err();
        assert_eq!(e.code, "forbidden_scope", "activate, bits {bits}");
        let e = h.p.delete_release("alpha", "2", Some(id.clone())).await;
        assert_eq!(
            e.unwrap_err().code,
            "forbidden_scope",
            "delete, bits {bits}"
        );
    }
    // Nothing moved: the same active release, state and both rows.
    assert_eq!(app_state(&h, "alpha"), before);
    assert!(
        h.p.db
            .with(|c| db::get_release(c, "alpha", "2").unwrap().is_some())
    );
    assert!(releases_dir(&h, "alpha").join("2").exists());

    // Data plus Deploy: the recheck passes and the deletion goes through.
    set_grant(&h, &id, "alpha", GRANULAR | DATA | DEPLOY);
    h.p.delete_release("alpha", "2", Some(id.clone()))
        .await
        .expect("explicit deploy");
    assert!(
        h.p.db
            .with(|c| db::get_release(c, "alpha", "2").unwrap().is_none())
    );
}

#[tokio::test]
async fn partial_release_keeps_unselected_files_and_replaces_whole_folders() {
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;
    let h = Harness::new().await;
    app_with_base(&h, "notes").await;
    let original: &[(&str, &[u8])] = &[
        ("pb_public/old.html", b"old"),
        ("pb_hooks/main.pb.js", b"original"),
        ("pb_hooks/keep.js", b"keep"),
        ("pb_migrations/initial.js", b"migration"),
    ];
    let (s, b) = h
        .upload("notes", BOOTSTRAP, release_zip("1", "", original))
        .await;
    assert_eq!(s, StatusCode::CREATED);
    let hash = b["release"]["content_hash"].as_str().unwrap();
    let send = |base: String, path: &str| {
        let req = Request::post("/api/v1/apps/notes/releases")
            .header("host", MGMT)
            .header("authorization", format!("Bearer {BOOTSTRAP}"))
            .header("content-type", "application/x-tar")
            .header("X-Release-Base", base)
            .body(Body::from(release_tar(
                "2",
                "",
                &[(path, b"update"), ("pb_public/new.html", b"new")],
                false,
            )))
            .unwrap();
        h.shared.clone().oneshot(req)
    };
    let base = format!("1 {hash} pb_public");
    assert_eq!(
        send("1 stale".into(), "pb_hooks/main.pb.js")
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(base.clone(), "pb_hooks/KEEP.js")
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        send(base, "pb_hooks/main.pb.js").await.unwrap().status(),
        StatusCode::CREATED
    );
    let expected = release_zip(
        "2",
        "",
        &[
            ("pb_public/new.html", b"new"),
            ("pb_hooks/main.pb.js", b"update"),
            original[2],
            original[3],
        ],
    );
    let (s, b) = h.upload("notes", BOOTSTRAP, expected).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["release"]["active"], false);
    assert_eq!(
        release::hash_tree(&releases_dir(&h, "notes").join("1")).unwrap(),
        hash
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

#[tokio::test]
async fn an_activation_that_cannot_record_its_outcome_is_recovered_without_a_restart() {
    let h = Harness::new().await;
    app_with_base(&h, "notes").await;
    for v in ["1", "2"] {
        assert_eq!(
            h.upload("notes", BOOTSTRAP, release_zip(v, "", &[]))
                .await
                .0,
            StatusCode::CREATED
        );
    }
    seed_active(&h, "notes", "1", "ok");
    h.p.reload_routes().await.unwrap();
    refuse_outcomes(&h, true);
    // Not through `activate`: an internal error is outside the documented answers it checks.
    let (s, _, b) = raw(
        &h.shared,
        "PUT",
        MGMT,
        "/api/v1/apps/notes/active",
        Some(BOOTSTRAP),
        Some(("application/json", br#"{"version":"2"}"#.to_vec())),
    )
    .await;
    assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR, "{b}");
    let lifecycle = |h: &Harness| {
        h.p.db
            .with(|c| db::get_app(c, "notes").unwrap().unwrap().lifecycle)
    };
    // Stranded: the lock is free, yet every operation is refused.
    let (s, b) = h.activate("notes", BOOTSTRAP, "2").await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::CONFLICT, "operation_in_progress")
    );
    // While the database still refuses, recovery fails and is tried again.
    recover(&h).await;
    recover(&h).await;
    let rt = h.p.existing_runtime("notes").unwrap();
    assert_eq!(rt.recovery_failures.load(Ordering::Acquire), 2);
    assert_eq!(lifecycle(&h), "maintenance");
    refuse_outcomes(&h, false);
    // An operation that is really running owns the lock and is left alone.
    let running = rt.op_lock.clone().lock_owned().await;
    recover(&h).await;
    assert_eq!(lifecycle(&h), "maintenance");
    drop(running);
    // A stopping gateway leaves the intent for the next start.
    h.p.stopping.store(true, Ordering::Release);
    recover(&h).await;
    assert_eq!(lifecycle(&h), "maintenance");
    h.p.stopping.store(false, Ordering::Release);

    recover(&h).await;
    let v = h.p.active_view("notes").await.unwrap();
    assert_eq!(
        (
            v["in_progress"].as_bool(),
            v["active_version"].as_str(),
            v["last"]["outcome"].as_str(),
            v["state"]["lifecycle"].as_str()
        ),
        (
            Some(false),
            Some("1"),
            Some("interrupted"),
            Some("deployed")
        ),
        "{v}"
    );
    assert_eq!(rt.recovery_failures.load(Ordering::Acquire), 0);
    // The route is back and the next operation is accepted.
    let (_, _, b) = raw(&h.shared, "GET", "notes.example.test", "/", None, None).await;
    assert_eq!(code(&b), "app_unavailable", "no launcher here: {b}");
    let (s, b) = h.activate("notes", BOOTSTRAP, "2").await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNPROCESSABLE_ENTITY, "activation_failed")
    );
}

#[tokio::test]
async fn a_deletion_that_cannot_finish_does_not_keep_the_gateway_down() {
    let h = Harness::new().await;
    app_with_base(&h, "gone").await;
    h.create_app("notes").await;
    h.p.db.with(|c| {
        c.execute_batch(
            "UPDATE apps SET lifecycle='deleting' WHERE id='gone';
             CREATE TRIGGER refuse_delete BEFORE DELETE ON apps BEGIN SELECT RAISE(ABORT, 'refused'); END",
        )
        .unwrap()
    });
    let dir = h.close();
    let boot = || {
        start(
            dir.path(),
            &[],
            std::sync::Arc::new(FakeProvisioner::default()),
        )
    };
    let ids = |p: &platform_gateway::platform::Platform| -> Vec<(String, String)> {
        p.db.with(|c| db::list_apps(c))
            .unwrap()
            .into_iter()
            .map(|a| (a.id, a.lifecycle))
            .collect()
    };
    let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
    let p = boot().await.unwrap();
    assert_eq!(
        ids(&p),
        [pair("gone", "deleting"), pair("notes", "undeployed")]
    );
    p.db.with(|c| c.execute_batch("DROP TRIGGER refuse_delete").unwrap());
    drop(p);
    let p = boot().await.unwrap();
    assert_eq!(
        ids(&p),
        [pair("notes", "undeployed")],
        "the next start finishes it"
    );
}

async fn download(h: &Harness, path: &str, key: &str) -> (StatusCode, Vec<u8>) {
    use tower::ServiceExt;
    let req = axum::http::Request::get(path)
        .header("host", MGMT)
        .header("authorization", format!("Bearer {key}"))
        .body(axum::body::Body::empty())
        .unwrap();
    let resp = h.shared.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let body = axum::body::to_bytes(resp.into_body(), 8 * 1024 * 1024)
        .await
        .unwrap();
    (status, body.to_vec())
}

#[tokio::test]
async fn keys_with_code_access_download_any_release_and_it_uploads_back_unchanged() {
    let h = Harness::new().await;
    app_with_base(&h, "alpha").await;
    h.create_app("bravo").await;
    let files: &[(&str, &[u8])] = &[
        ("pb_hooks/main.pb.js", b"// hook"),
        ("pb_public/app.js", b"built"),
        ("source/src/app.ts", b"original"),
    ];
    let (s, b) = h
        .upload("alpha", BOOTSTRAP, release_zip("1", "", files))
        .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert_eq!(
        h.upload("alpha", BOOTSTRAP, release_zip("2", "", &[]))
            .await
            .0,
        StatusCode::CREATED
    );
    seed_active(&h, "alpha", "2", "ok");
    let key = |permissions: Value| issue_key(&h, single("alpha", permissions));
    let upload = key(json!({"upload_releases": true})).await;
    let deploy = key(json!({"deploy": true})).await;
    let data = key(json!({"data_access": true})).await;

    // The earlier, inactive version, with either code permission.
    let url = "/api/v1/apps/alpha/releases/1/download";
    let (s, archive) = download(&h, url, &upload).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(download(&h, url, &deploy).await.0, StatusCode::OK);
    assert_eq!(download(&h, url, &data).await.0, StatusCode::FORBIDDEN);
    for missing in [
        "/api/v1/apps/bravo/releases/1/download",
        "/api/v1/apps/alpha/releases/9/download",
    ] {
        assert_eq!(
            download(&h, missing, &upload).await.0,
            StatusCode::NOT_FOUND
        );
    }
    // Same version, same hash: the upload route takes the download as it is.
    let (s, b) = h
        .upload_typed("alpha", &upload, archive, "application/gzip")
        .await;
    assert_eq!((s, &b["created"]), (StatusCode::OK, &json!(false)), "{b}");
    // Nothing is left in the app's temporary directory.
    assert_eq!(
        entries(&h.p.app_dir("alpha").join("tmp")),
        Vec::<String>::new()
    );
}
