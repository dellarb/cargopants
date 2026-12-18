//! Trusted extensions without PocketBase (D95): the catalogue and host enablement, grants,
//! manifest declarations, promotion approval and the degraded state. The launcher and the
//! bundle do not exist here, so the PDFium worker is unavailable and every start attempt
//! fails; successful calls and approved promotions run in the container e2e suite.

mod common;
use axum::http::StatusCode;
use common::*;
use platform_gateway::db;
use serde_json::{Value, json};

fn code(b: &Value) -> &str {
    b["error"]["code"]
        .as_str()
        .unwrap_or_else(|| panic!("not an error body: {b}"))
}

async fn app(h: &Harness, id: &str) {
    h.set_base_domain("example.test").await;
    h.create_app(id).await;
}

async fn admin_key(h: &Harness, app: &str) -> String {
    let (s, b) = h
        .send(
            "POST",
            "/api/v1/keys",
            "/api/v1/keys",
            BOOTSTRAP,
            json!({"name": "admin agent", "scope": {"type": "apps", "apps": [{"app": app, "permissions": {"administer_app": true}}]}}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    b["token"].as_str().unwrap().to_string()
}

async fn grant(h: &Harness, app: &str, ext: &str, key: &str, on: bool) -> (StatusCode, Value) {
    let (s, _, b) = h
        .api(
            if on { "PUT" } else { "DELETE" },
            "/api/v1/apps/{id}/extensions/{extension}",
            &format!("/api/v1/apps/{app}/extensions/{ext}"),
            Some(key),
            None,
        )
        .await;
    (s, b)
}

async fn decide(h: &Harness, app: &str, ext: &str, key: &str, on: bool) -> (StatusCode, Value) {
    let (s, _, b) = h
        .api(
            if on { "PUT" } else { "DELETE" },
            "/api/v1/apps/{id}/extensions/{extension}/decline",
            &format!("/api/v1/apps/{app}/extensions/{ext}/decline"),
            Some(key),
            None,
        )
        .await;
    (s, b)
}

async fn promote(h: &Harness, app: &str, key: &str, body: Value) -> (StatusCode, Value) {
    h.send(
        "PUT",
        "/api/v1/apps/{id}/active",
        &format!("/api/v1/apps/{app}/active"),
        key,
        body,
    )
    .await
}

fn grants(h: &Harness, app: &str) -> Vec<String> {
    h.p.db
        .with(|c| db::extension_grants(c, app).unwrap().into_keys().collect())
}

/// Make `version` the active release directly (no worker can start in this harness).
fn force_active(h: &Harness, app: &str, version: &str) {
    h.p.db.with(|c| {
        c.execute(
            "UPDATE apps SET lifecycle='deployed', health='ok', active_version=?2 WHERE id=?1",
            rusqlite::params![app, version],
        )
        .unwrap();
    });
}

#[tokio::test]
async fn the_catalogue_is_host_only_and_describes_pdfium_without_paths() {
    let h = Harness::new().await;
    app(&h, "alpha").await;
    let (s, b) = h
        .get("/api/v1/extensions", "/api/v1/extensions", Some(BOOTSTRAP))
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let list = b["extensions"].as_array().unwrap();
    assert_eq!(list.len(), 10);
    let e = &list[0];
    assert_eq!(e["id"], "pdfium");
    assert_eq!(e["name"], "PDFium");
    assert_eq!(e["formats"][0]["mime"], "application/pdf");
    assert_eq!(e["enabled"], true);
    // No bundle in this harness: the preflight fails closed.
    assert_eq!(e["available"], false);
    assert!(e["operations"].as_array().unwrap().len() >= 16);
    // The second catalogue entry is Office Oxide, experimental, with its own formats.
    let o = &list[1];
    assert_eq!(o["id"], "office-oxide");
    assert_eq!(o["name"], "Office Oxide");
    assert_eq!(o["experimental"], true);
    assert_eq!(o["formats"].as_array().unwrap().len(), 6);
    assert_eq!(o["available"], false);
    assert_eq!(o["operations"].as_array().unwrap().len(), 11);
    // The email extensions (D97): Mail Parser (EML, stable) and MSG Parser (MSG, experimental).
    let m = &list[2];
    assert_eq!(m["id"], "mail-parser");
    assert_eq!(m["name"], "Mail Parser");
    assert_eq!(m["experimental"], false);
    assert_eq!(
        m["formats"],
        serde_json::json!([{"name": "EML", "mime": "message/rfc822"}])
    );
    assert_eq!(m["engine"]["version"], "0.11.9");
    assert_eq!(m["licence"], "Apache-2.0 OR MIT");
    assert_eq!(m["operations"].as_array().unwrap().len(), 4);
    assert_eq!(m["available"], false);
    let g = &list[3];
    assert_eq!(g["id"], "msg-parser");
    assert_eq!(g["name"], "MSG Parser");
    assert_eq!(g["experimental"], true);
    assert_eq!(
        g["formats"],
        serde_json::json!([{"name": "MSG", "mime": "application/vnd.ms-outlook"}])
    );
    assert_eq!(g["engine"]["version"], "0.3.6");
    assert_eq!(g["licence"], "MIT");
    assert_eq!(g["operations"].as_array().unwrap().len(), 4);
    assert_eq!(g["available"], false);
    // rxing (D100): QR codes and barcodes from images, experimental, one operation.
    let r = &list[4];
    assert_eq!(r["id"], "rxing");
    assert_eq!(r["name"], "rxing");
    assert_eq!(
        r["description"],
        "QR code and barcode recognition from images."
    );
    // D102: the one-phrase summary shown in lists, beside the full description.
    assert_eq!(r["summary"], "Extracts links from QR codes");
    assert_eq!(r["experimental"], true);
    assert_eq!(
        r["formats"],
        serde_json::json!([
            {"name": "PNG", "mime": "image/png"},
            {"name": "JPEG", "mime": "image/jpeg"},
            {"name": "WEBP", "mime": "image/webp"},
            {"name": "BMP", "mime": "image/bmp"},
            {"name": "TIFF", "mime": "image/tiff"}
        ])
    );
    assert_eq!(
        r["engine"],
        serde_json::json!({"name": "rxing", "version": "0.9.4"})
    );
    assert_eq!(r["licence"], "Apache-2.0");
    assert_eq!(r["upstream_url"], "https://github.com/rxing-core/rxing");
    assert_eq!(r["operations"].as_array().unwrap().len(), 1);
    assert_eq!(r["operations"][0]["name"], "decode");
    assert_eq!(r["operations"][0]["output"], "application/json");
    assert_eq!(
        r["operations"][0]["invocation"],
        serde_json::json!(["inline", "workspace"])
    );
    assert_eq!(r["limits"]["max_input_bytes"], 20 << 20);
    assert_eq!(r["limits"]["max_output_bytes"], 1 << 20);
    assert_eq!(r["limits"]["memory_bytes"], 256 << 20);
    assert_eq!(r["limits"]["max_concurrency"], 2);
    assert_eq!(r["limits"]["max_barcodes"], 100);
    assert_eq!(r["limits"]["max_pixels"], 20_000_000);
    assert_eq!(r["available"], false);
    // The document extensions (D101): five Python engines sharing one worker, experimental.
    let expected = [
        (
            "openpyxl",
            "3.1.5",
            "XLSX",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            5,
            "MIT",
        ),
        (
            "python-docx",
            "1.2.0",
            "DOCX",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            6,
            "MIT",
        ),
        (
            "python-pptx",
            "1.0.2",
            "PPTX",
            "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            5,
            "MIT",
        ),
        (
            "pypdf",
            "7.4.1",
            "PDF",
            "application/pdf",
            6,
            "BSD-3-Clause",
        ),
        (
            "reportlab",
            "5.1.3",
            "PDF",
            "application/pdf",
            2,
            "BSD-3-Clause",
        ),
    ];
    for (i, (id, version, format, mime, ops, licence)) in expected.iter().enumerate() {
        let e = &list[5 + i];
        assert_eq!(e["id"], *id);
        assert_eq!(e["name"], *id);
        assert_eq!(e["experimental"], true, "{id}");
        assert_eq!(
            e["formats"],
            json!([{"name": format, "mime": mime}]),
            "{id}"
        );
        assert_eq!(e["engine"], json!({"name": id, "version": version}), "{id}");
        assert_eq!(e["licence"], *licence, "{id}");
        assert_eq!(e["operations"].as_array().unwrap().len(), *ops, "{id}");
        assert_eq!(e["available"], false, "{id}");
        assert_eq!(
            e["operations"][0]["invocation"],
            json!(["inline", "workspace"]),
            "{id}"
        );
    }
    // The write operations produce a document (D101): inline their output is the document's own
    // type, in the workspace they read and write the selected files together.
    let docx = &list[6];
    let create = docx["operations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["name"] == "document.create")
        .unwrap();
    assert_eq!(create["output"], "application/octet-stream");
    assert_eq!(create["workspace"]["process"], "together");
    assert_eq!(
        create["workspace"]["access"],
        json!(["read_output", "read_write"])
    );
    let inspect = docx["operations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["name"] == "document.inspect")
        .unwrap();
    assert_eq!(inspect["output"], "application/json");
    assert_eq!(inspect["workspace"]["process"], "each");
    let text = b.to_string();
    assert!(!text.contains("libexec") && !text.contains("pdfium-worker"));
    assert!(!text.contains("office-oxide-worker"));
    assert!(!text.contains("mail-parser-worker") && !text.contains("msg-parser-worker"));
    assert!(!text.contains("rxing-worker") && !text.contains("libexec"));
    assert!(!text.contains("document-worker"));
    let key = admin_key(&h, "alpha").await;
    let (s, b) = h
        .get("/api/v1/extensions", "/api/v1/extensions", Some(&key))
        .await;
    assert_eq!((s, code(&b)), (StatusCode::FORBIDDEN, "forbidden_scope"));
}

#[tokio::test]
async fn grants_are_host_only_idempotent_and_reported_per_app() {
    let h = Harness::new().await;
    app(&h, "alpha").await;
    let admin = admin_key(&h, "alpha").await;
    // No app key can grant, including Administer.
    let (s, b) = grant(&h, "alpha", "pdfium", &admin, true).await;
    assert_eq!((s, code(&b)), (StatusCode::FORBIDDEN, "forbidden_scope"));
    let (s, b) = grant(&h, "alpha", "pdfium", BOOTSTRAP, true).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["changed"], true);
    assert_eq!(b["extension"]["state"], "granted_not_declared");
    assert_eq!(b["extension"]["effective"], false);
    let (s, b) = grant(&h, "alpha", "pdfium", BOOTSTRAP, true).await;
    assert_eq!((s, &b["changed"]), (StatusCode::OK, &json!(false)));
    assert_eq!(grants(&h, "alpha"), ["pdfium"]);
    // An app key reads its own app's status.
    let (s, b) = h
        .get(
            "/api/v1/apps/{id}/extensions",
            "/api/v1/apps/alpha/extensions",
            Some(&admin),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["extensions"][0]["granted"], true);
    // Unknown IDs and apps.
    let (s, b) = grant(&h, "alpha", "synthetic-ocr", BOOTSTRAP, true).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::NOT_FOUND, "extension_not_found")
    );
    // The second registered extension is known here too.
    let (s, b) = grant(&h, "alpha", "office-oxide", BOOTSTRAP, true).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["extension"]["id"], "office-oxide");
    assert_eq!(grants(&h, "alpha"), ["office-oxide", "pdfium"]);
    grant(&h, "alpha", "office-oxide", BOOTSTRAP, false).await;
    let (s, b) = grant(&h, "nope", "pdfium", BOOTSTRAP, true).await;
    assert_eq!((s, code(&b)), (StatusCode::NOT_FOUND, "app_not_found"));
    // Revoke.
    let (s, b) = grant(&h, "alpha", "pdfium", &admin, false).await;
    assert_eq!((s, code(&b)), (StatusCode::FORBIDDEN, "forbidden_scope"));
    let (s, b) = grant(&h, "alpha", "pdfium", BOOTSTRAP, false).await;
    assert_eq!((s, &b["changed"]), (StatusCode::OK, &json!(true)));
    assert!(grants(&h, "alpha").is_empty());
    // The pre-D95 grant setting is not a variable any more.
    let (s, b) = h
        .send(
            "PATCH",
            "/api/v1/apps/{id}/variables",
            "/api/v1/apps/alpha/variables",
            BOOTSTRAP,
            json!({"variables": {"PLATFORM_ADDON_PDF_READER": {"value": "on"}}}),
        )
        .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNPROCESSABLE_ENTITY, "reserved_variable")
    );
}

#[tokio::test]
async fn manifests_declare_extensions_with_validated_syntax_and_staging_never_grants() {
    let h = Harness::new().await;
    app(&h, "alpha").await;
    for bad in [
        r#", "extensions": {"PDFium": "required"}"#,
        r#", "extensions": {"pdfium": "maybe"}"#,
        r#", "extensions": {"a--b": "optional"}"#,
        r#", "extensions": ["pdfium"]"#,
    ] {
        let (s, b) = h
            .upload("alpha", BOOTSTRAP, release_zip("1", bad, &[]))
            .await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::UNPROCESSABLE_ENTITY, "manifest_invalid"),
            "{bad}"
        );
    }
    let (s, b) = h
        .upload(
            "alpha",
            BOOTSTRAP,
            release_zip(
                "1",
                r#", "extensions": {"pdfium": "required", "synthetic-ocr": "optional"}"#,
                &[],
            ),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let ext = &b["release"]["extensions"];
    assert_eq!(ext["status"], "blocked", "{ext}");
    let items = ext["items"].as_array().unwrap();
    let oxide = items.iter().find(|i| i["id"] == "synthetic-ocr").unwrap();
    assert_eq!(
        (oxide["known"].clone(), oxide["warning"].is_string()),
        (json!(false), true)
    );
    let pdf = items.iter().find(|i| i["id"] == "pdfium").unwrap();
    assert_eq!(
        (pdf["change"].clone(), pdf["blocker"].clone()),
        (json!("new"), json!("unavailable"))
    );
    assert!(grants(&h, "alpha").is_empty(), "staging grants nothing");
    // The list shows the same evaluation, and a release without declarations is `none`.
    h.upload("alpha", BOOTSTRAP, release_zip("2", "", &[]))
        .await;
    let (_, b) = h
        .get(
            "/api/v1/apps/{id}/releases",
            "/api/v1/apps/alpha/releases",
            Some(BOOTSTRAP),
        )
        .await;
    let status: Vec<(String, String)> = b["releases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["version"].as_str().unwrap().into(),
                r["extensions"]["status"].as_str().unwrap().into(),
            )
        })
        .collect();
    assert!(status.contains(&("1".into(), "blocked".into())));
    assert!(status.contains(&("2".into(), "none".into())));
}

#[tokio::test]
async fn promotion_enforces_requirements_and_host_only_approval() {
    let h = Harness::new().await;
    app(&h, "alpha").await;
    let deploy = h.app_key("alpha").await;
    let admin = admin_key(&h, "alpha").await;
    // Required but unavailable on this host: no approval overrides it.
    h.upload(
        "alpha",
        BOOTSTRAP,
        release_zip("req", r#", "extensions": {"pdfium": "required"}"#, &[]),
    )
    .await;
    let (s, b) = promote(
        &h,
        "alpha",
        BOOTSTRAP,
        json!({"version": "req", "extension_approvals": {"pdfium": true}}),
    )
    .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::CONFLICT, "extension_unavailable"),
        "{b}"
    );
    assert_eq!(b["error"]["details"]["unavailable"], json!(["pdfium"]));
    // An unknown required extension blocks promotion too, after staging was allowed.
    h.upload(
        "alpha",
        BOOTSTRAP,
        release_zip(
            "unk",
            r#", "extensions": {"synthetic-ocr": "required"}"#,
            &[],
        ),
    )
    .await;
    let (s, b) = promote(&h, "alpha", BOOTSTRAP, json!({"version": "unk"})).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::CONFLICT, "extension_unavailable")
    );
    assert_eq!(b["error"]["details"]["unknown"], json!(["synthetic-ocr"]));
    // A host disablement is reported as such.
    let (s, _) = h
        .send(
            "PATCH",
            "/api/v1/extensions/{extension}",
            "/api/v1/extensions/pdfium",
            BOOTSTRAP,
            json!({"enabled": false}),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let (_, b) = promote(&h, "alpha", BOOTSTRAP, json!({"version": "req"})).await;
    assert_eq!(
        b["error"]["details"]["disabled"],
        json!([]),
        "unavailable wins over disabled: {b}"
    );
    h.send(
        "PATCH",
        "/api/v1/extensions/{extension}",
        "/api/v1/extensions/pdfium",
        BOOTSTRAP,
        json!({"enabled": true}),
    )
    .await;

    // Optional: never blocks. App keys cannot approve, but may decline.
    h.upload(
        "alpha",
        BOOTSTRAP,
        release_zip("opt", r#", "extensions": {"pdfium": "optional"}"#, &[]),
    )
    .await;
    for key in [&deploy, &admin] {
        let (s, b) = promote(
            &h,
            "alpha",
            key,
            json!({"version": "opt", "extension_approvals": {"pdfium": true}}),
        )
        .await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::FORBIDDEN, "forbidden_scope"),
            "{b}"
        );
    }
    // Declining passes the extension preflight; the start then fails in this harness.
    let (s, b) = promote(
        &h,
        "alpha",
        &deploy,
        json!({"version": "opt", "extension_approvals": {"pdfium": false}}),
    )
    .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNPROCESSABLE_ENTITY, "activation_failed"),
        "{b}"
    );
    // A host approval with a failed activation leaves no grant behind.
    let (s, b) = promote(
        &h,
        "alpha",
        BOOTSTRAP,
        json!({"version": "opt", "extension_approvals": {"pdfium": true}}),
    )
    .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNPROCESSABLE_ENTITY, "activation_failed"),
        "{b}"
    );
    assert!(
        grants(&h, "alpha").is_empty(),
        "a failed promotion grants nothing"
    );

    // Approvals must name a declared extension; the release binding must match.
    let (s, b) = promote(
        &h,
        "alpha",
        BOOTSTRAP,
        json!({"version": "opt", "extension_approvals": {"tesseract": true}}),
    )
    .await;
    assert_eq!(
        (s, code(&b)),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            "extension_approval_invalid"
        )
    );
    let stale = format!("sha256:{}", "0".repeat(64));
    let (s, b) = promote(
        &h,
        "alpha",
        BOOTSTRAP,
        json!({"version": "opt", "content_hash": stale}),
    )
    .await;
    assert_eq!((s, code(&b)), (StatusCode::CONFLICT, "release_mismatch"));
    let (s, b) = promote(
        &h,
        "alpha",
        BOOTSTRAP,
        json!({"version": "opt", "extension_approvals": {"pdfium": "yes"}}),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
}

#[tokio::test]
async fn host_disablement_degrades_running_apps_only_after_confirmation() {
    let h = Harness::new().await;
    app(&h, "alpha").await;
    h.upload(
        "alpha",
        BOOTSTRAP,
        release_zip("1", r#", "extensions": {"pdfium": "required"}"#, &[]),
    )
    .await;
    force_active(&h, "alpha", "1");
    grant(&h, "alpha", "pdfium", BOOTSTRAP, true).await;
    let t = "/api/v1/extensions/{extension}";
    let (s, b) = h
        .send(
            "PATCH",
            t,
            "/api/v1/extensions/pdfium",
            BOOTSTRAP,
            json!({"enabled": false}),
        )
        .await;
    assert_eq!((s, code(&b)), (StatusCode::CONFLICT, "extension_in_use"));
    assert_eq!(b["error"]["details"]["apps"], json!(["alpha"]));
    let admin = admin_key(&h, "alpha").await;
    let (s, b) = h
        .send(
            "PATCH",
            t,
            "/api/v1/extensions/pdfium",
            &admin,
            json!({"enabled": false, "confirm": true}),
        )
        .await;
    assert_eq!((s, code(&b)), (StatusCode::FORBIDDEN, "forbidden_scope"));
    let (s, b) = h
        .send(
            "PATCH",
            t,
            "/api/v1/extensions/pdfium",
            BOOTSTRAP,
            json!({"enabled": false, "confirm": true}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["affected_apps"], json!(["alpha"]));
    let (s, b) = h
        .send(
            "PATCH",
            t,
            "/api/v1/extensions/nope",
            BOOTSTRAP,
            json!({"enabled": false}),
        )
        .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::NOT_FOUND, "extension_not_found")
    );
    // The app reports the degraded requirement; the call state denies.
    let (_, b) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/alpha", Some(BOOTSTRAP))
        .await;
    assert_eq!(b["unsatisfied_extensions"], json!(["pdfium"]));
    let (_, b) = h
        .get(
            "/api/v1/apps/{id}/extensions",
            "/api/v1/apps/alpha/extensions",
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(b["extensions"][0]["state"], "disabled");
    let state =
        h.p.db
            .with(|c| db::extension_call_state(c, "alpha", "pdfium").unwrap());
    assert!(!state.enabled && state.granted && state.declared.is_some());
    let (_, b) = h
        .get("/api/v1/extensions", "/api/v1/extensions", Some(BOOTSTRAP))
        .await;
    assert_eq!(b["extensions"][0]["enabled"], false);
    assert_eq!(
        b["extensions"][0]["declaring_apps"],
        json!([{"app": "alpha", "requirement": "required", "granted": true}])
    );
    assert_eq!(b["extensions"][0]["granted_apps"], json!(["alpha"]));
}

#[tokio::test]
async fn declarations_follow_the_active_release_and_grants_outlive_them() {
    let h = Harness::new().await;
    app(&h, "alpha").await;
    h.upload(
        "alpha",
        BOOTSTRAP,
        release_zip("1", r#", "extensions": {"pdfium": "optional"}"#, &[]),
    )
    .await;
    h.upload("alpha", BOOTSTRAP, release_zip("2", "", &[]))
        .await;
    h.upload(
        "alpha",
        BOOTSTRAP,
        release_zip("3", r#", "extensions": {"pdfium": "required"}"#, &[]),
    )
    .await;
    grant(&h, "alpha", "pdfium", BOOTSTRAP, true).await;
    force_active(&h, "alpha", "1");
    let state = |h: &Harness| {
        h.p.db
            .with(|c| db::extension_call_state(c, "alpha", "pdfium").unwrap())
    };
    assert!(state(&h).declared.is_some());
    // Release 2 removes the declaration: access goes, the grant stays and is shown unused.
    force_active(&h, "alpha", "2");
    assert!(state(&h).declared.is_none() && state(&h).granted);
    let (_, b) = h
        .get(
            "/api/v1/apps/{id}/extensions",
            "/api/v1/apps/alpha/extensions",
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(b["extensions"][0]["state"], "granted_not_declared");
    // Release 3 reintroduces it as required: the existing grant is reused, no approval needed.
    let (_, b) = h
        .get(
            "/api/v1/apps/{id}/releases",
            "/api/v1/apps/alpha/releases",
            Some(BOOTSTRAP),
        )
        .await;
    let r3 = b["releases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["version"] == "3")
        .unwrap()
        .clone();
    let item = &r3["extensions"]["items"][0];
    assert_eq!(
        (
            item["change"].clone(),
            item["granted"].clone(),
            item["approval_required"].clone()
        ),
        (json!("new"), json!(true), json!(false))
    );
    // Revocation is not undone by rolling back.
    grant(&h, "alpha", "pdfium", BOOTSTRAP, false).await;
    force_active(&h, "alpha", "1");
    assert!(!state(&h).granted);
    let (_, b) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/alpha", Some(BOOTSTRAP))
        .await;
    assert_eq!(
        b["unsatisfied_extensions"],
        json!([]),
        "optional never degrades"
    );
    // Deleting the app removes its grants.
    grant(&h, "alpha", "pdfium", BOOTSTRAP, true).await;
    h.p.db.with(|c| {
        c.execute(
            "UPDATE apps SET active_version=NULL, lifecycle='undeployed' WHERE id='alpha'",
            [],
        )
        .unwrap()
    });
    let (s, _, _) = h
        .api(
            "DELETE",
            "/api/v1/apps/{id}",
            "/api/v1/apps/alpha?confirm=alpha",
            Some(BOOTSTRAP),
            None,
        )
        .await;
    assert!(s.is_success(), "{s}");
    assert!(
        h.p.db
            .with(|c| db::all_extension_grants(c).unwrap())
            .is_empty()
    );
}

#[tokio::test]
async fn declining_an_optional_declaration_silences_the_prompt_until_a_new_release() {
    let h = Harness::new().await;
    app(&h, "alpha").await;
    h.upload(
        "alpha",
        BOOTSTRAP,
        release_zip("1", r#", "extensions": {"pdfium": "optional"}"#, &[]),
    )
    .await;
    h.upload(
        "alpha",
        BOOTSTRAP,
        release_zip("2", r#", "extensions": {"pdfium": "required"}"#, &[]),
    )
    .await;
    force_active(&h, "alpha", "1");
    async fn view(h: &Harness) -> Value {
        h.get(
            "/api/v1/apps/{id}/extensions",
            "/api/v1/apps/alpha/extensions",
            Some(BOOTSTRAP),
        )
        .await
        .1
    }
    // Optional, not granted: in this harness the worker is unavailable, so it is not on
    // the attention list (a worker that cannot be isolated cannot be granted either — the
    // unit test in admin.rs covers the available case).
    let b = view(&h).await;
    assert_eq!(b["extensions"][0]["declined"], json!(false));
    assert_eq!(b["attention"], json!([]));
    let (_, appb) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/alpha", Some(BOOTSTRAP))
        .await;
    assert_eq!(appb["pending_extensions"], json!([]));
    assert_eq!(appb["unsatisfied_extensions"], json!([]));

    // An app key can never decline; only a host key can.
    let admin = admin_key(&h, "alpha").await;
    let (s, b) = decide(&h, "alpha", "pdfium", &admin, true).await;
    assert_eq!((s, code(&b)), (StatusCode::FORBIDDEN, "forbidden_scope"));

    // A host declines: the prompt clears, access does not change.
    let (s, b) = decide(&h, "alpha", "pdfium", BOOTSTRAP, true).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["changed"], json!(true));
    assert_eq!(b["extension"]["declined"], json!(true));
    assert_eq!(b["extension"]["effective"], json!(false));
    // Idempotent: a second decline changes nothing.
    let (s, b) = decide(&h, "alpha", "pdfium", BOOTSTRAP, true).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["changed"], json!(false));
    let b = view(&h).await;
    assert_eq!(b["attention"], json!([]));
    assert_eq!(b["extensions"][0]["declined"], json!(true));
    assert!(b["extensions"][0]["declined_at"].is_string());
    let (_, appb) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/alpha", Some(BOOTSTRAP))
        .await;
    assert_eq!(appb["pending_extensions"], json!([]));
    // Still unusable: nothing was granted.
    assert!(
        !h.p.db
            .with(|c| db::extension_granted(c, "alpha", "pdfium").unwrap())
    );

    // A new active release re-arms the prompt, even for the same extension.
    force_active(&h, "alpha", "2");
    let b = view(&h).await;
    assert_eq!(b["extensions"][0]["declined"], json!(false));
    // A required declaration cannot be declined; it must be granted.
    let (s, b) = decide(&h, "alpha", "pdfium", BOOTSTRAP, true).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNPROCESSABLE_ENTITY, "extension_not_optional")
    );
    // Rolling back to the declined release silences it again (same version, same decision).
    force_active(&h, "alpha", "1");
    assert_eq!(view(&h).await["extensions"][0]["declined"], json!(true));

    // Clearing the decline brings the prompt back.
    let (s, b) = decide(&h, "alpha", "pdfium", BOOTSTRAP, false).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["changed"], json!(true));
    let (s, b) = decide(&h, "alpha", "pdfium", BOOTSTRAP, false).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["changed"], json!(false));
    assert_eq!(view(&h).await["extensions"][0]["declined"], json!(false));

    // A grant clears a decline.
    decide(&h, "alpha", "pdfium", BOOTSTRAP, true).await;
    let (s, _) = grant(&h, "alpha", "pdfium", BOOTSTRAP, true).await;
    assert_eq!(s, StatusCode::OK);
    let b = view(&h).await;
    assert_eq!(b["extensions"][0]["declined"], json!(false));
    assert!(!b["extensions"][0]["declined_at"].is_string());
    let (s, b) = decide(&h, "alpha", "pdfium", BOOTSTRAP, true).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNPROCESSABLE_ENTITY, "extension_not_optional")
    );
    // An ID the active release does not declare is not declinable either.
    let (s, b) = decide(&h, "alpha", "nope", BOOTSTRAP, true).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNPROCESSABLE_ENTITY, "extension_not_optional")
    );
    assert_eq!(b["error"]["details"]["extension"], json!("nope"));
}

#[tokio::test]
async fn grant_changes_never_interleave_with_a_running_operation() {
    let h = Harness::new().await;
    app(&h, "alpha").await;
    let row = h.p.db.with(|c| db::get_app(c, "alpha").unwrap().unwrap());
    let rt = h.p.runtime_for(&row.id, row.port);
    // An activation (or any app operation) holds the lock: grant and revoke wait their turn.
    let held = rt.op_lock.clone().try_lock_owned().unwrap();
    for on in [true, false] {
        let (s, b) = grant(&h, "alpha", "pdfium", BOOTSTRAP, on).await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::CONFLICT, "operation_in_progress")
        );
    }
    assert!(grants(&h, "alpha").is_empty());
    drop(held);
    let (s, _) = grant(&h, "alpha", "pdfium", BOOTSTRAP, true).await;
    assert_eq!(s, StatusCode::OK);
}
