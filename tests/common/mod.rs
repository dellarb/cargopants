//! Shared harness for the in-process API tests: a real `Platform` over a temp data dir,
//! a fake provisioner (PocketBase is exercised by the container e2e tests), and a
//! contract checker that validates every response against `contract/openapi.json`.
#![allow(dead_code)]

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{HeaderMap, Request, StatusCode},
};
use futures_util::future::BoxFuture;
use platform_gateway::{api, config::Config, platform::*, server, startup};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
};
use tower::ServiceExt;

pub const MGMT: &str = "manage.example.test";
pub const BOOTSTRAP: &str = "bootstrap-key-0123456789-0123456789-abcdef";
pub const OPENAPI: &str = include_str!("../../contract/openapi.json");

/// Compiled contract validators, cached process-wide by schema document.
/// `validator_for` recompiles the schema on every call, and `validate` runs
/// for every response of every in-process test, so an uncached check with an
/// identical schema paid full compilation repeatedly. The cache key is the
/// schema alone because the other half of the validated root — `components`
/// — comes from the embedded `OPENAPI` for every `Harness` (`Harness::with`
/// is the only constructor); if a second spec source is ever added, the key
/// must gain a spec discriminator. First compiles serialise on the cache
/// lock (a handful of schemas), later hits clone the `Arc` and validate
/// outside the lock.
fn validator_cache() -> &'static Mutex<HashMap<String, Arc<jsonschema::Validator>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<jsonschema::Validator>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Records provisioning calls and fails on demand; never stores the password.
#[derive(Default)]
pub struct FakeProvisioner {
    pub calls: Mutex<Vec<(String, String)>>,
    /// Managed steps performed, without credential material: `(app, operation, id, email)`.
    pub managed: Mutex<Vec<(String, String, String, String)>>,
    /// Upcoming managed steps to fail, so a retry can be observed.
    pub fail_managed: AtomicUsize,
    /// Upcoming managed steps that report verified drift (D71).
    pub drift_managed: AtomicUsize,
    /// D84: `(app, runtime)` of every provisioning step, managed or not.
    pub runtimes: Mutex<Vec<(String, String)>>,
}
impl Provision for FakeProvisioner {
    fn provision_managed<'a>(
        &'a self,
        _p: &'a Platform,
        id: &'a str,
        _uid: u32,
        pocketbase: &'a str,
        _path: &'a Path,
        payload: Value,
        _settings_key: &'a str,
    ) -> BoxFuture<'a, Result<(), ProvisionError>> {
        // Apps named `nomanaged…` cannot get their managed identity.
        Box::pin(async move {
            self.runtimes
                .lock()
                .unwrap()
                .push((id.to_string(), pocketbase.to_string()));
            self.managed.lock().unwrap().push((
                id.to_string(),
                payload["managed"].as_str().unwrap_or_default().to_string(),
                payload["id"].as_str().unwrap_or_default().to_string(),
                payload["email"].as_str().unwrap_or_default().to_string(),
            ));
            if self.drift_managed.load(Ordering::SeqCst) > 0 {
                self.drift_managed.fetch_sub(1, Ordering::SeqCst);
                return Err(ProvisionError::Drift);
            }
            if self.fail_managed.load(Ordering::SeqCst) > 0 {
                self.fail_managed.fetch_sub(1, Ordering::SeqCst);
                return Err(ProvisionError::Failed("managed step failed".into()));
            }
            if id.starts_with("nomanaged") {
                return Err(ProvisionError::Failed("managed step failed".into()));
            }
            Ok(())
        })
    }
    fn provision<'a>(
        &'a self,
        p: &'a Platform,
        req: ProvisionRequest<'a>,
    ) -> BoxFuture<'a, Result<(), ProvisionError>> {
        Box::pin(async move {
            self.calls
                .lock()
                .unwrap()
                .push((req.app_id.to_string(), req.email.to_string()));
            self.runtimes
                .lock()
                .unwrap()
                .push((req.app_id.to_string(), req.pocketbase.to_string()));
            // The directories must exist before provisioning, as in production.
            assert!(p.app_dir(req.app_id).join("pb_data").is_dir());
            if req.email.starts_with("reject") {
                return Err(ProvisionError::Rejected(
                    "email: Must be a valid email address.".into(),
                ));
            }
            if req.email.starts_with("fail") {
                return Err(ProvisionError::Failed(
                    "the provisioning step did not complete".into(),
                ));
            }
            Ok(())
        })
    }
}

pub fn paths(dir: &Path) -> Paths {
    Paths {
        data: dir.to_path_buf(),
        apps: dir.join("apps"),
        runtimes: dir.join("runtimes"),
        // Never the network: a test that empties the cache sees a failed download.
        runtime_urls: vec!["http://127.0.0.1:1/{version}/{arch}".into()],
        launcher: PathBuf::from("/nonexistent/launcher"),
        provision_hooks: PathBuf::from("/nonexistent/hooks"),
        provision_migrations: PathBuf::from("/nonexistent/migrations"),
        cron_hooks: PathBuf::from("/nonexistent/cron"),
    }
}

/// D137: stand-in cached runtimes; no test here runs PocketBase.
pub fn seed_runtimes(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    for version in platform_gateway::runtime::supported() {
        let dir = dir
            .join("runtimes")
            .join(platform_gateway::runtime::arch())
            .join(version);
        std::fs::create_dir_all(&dir).unwrap();
        let binary = dir.join("pocketbase");
        std::fs::write(&binary, b"#!/bin/false\n").unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

pub fn env(dir: &Path, extra: &[(&str, String)]) -> Vec<(String, String)> {
    // D116: operator variables are bare names; the harness passes each extra
    // under its operator name (or as given when it is already a full env name).
    let mut v = vec![
        ("DATA_DIR".to_string(), dir.display().to_string()),
        ("MANAGEMENT_HOST".to_string(), MGMT.to_string()),
        ("LISTEN".to_string(), "127.0.0.1:0".to_string()),
    ];
    v.extend(extra.iter().map(|(k, val)| (k.to_string(), val.clone())));
    v
}

pub async fn start(
    dir: &Path,
    extra: &[(&str, String)],
    prov: Arc<dyn Provision>,
) -> anyhow::Result<Arc<Platform>> {
    let cfg = Config::from_pairs(&env(dir, extra))?;
    seed_runtimes(dir);
    startup::build(cfg, paths(dir), prov).await
}

pub struct Harness {
    pub p: Arc<Platform>,
    pub shared: Router,
    pub prov: Arc<FakeProvisioner>,
    pub dir: tempfile::TempDir,
    pub spec: Value,
}

impl Harness {
    pub async fn new() -> Harness {
        Harness::with(&[("MANAGEMENT_KEY", BOOTSTRAP.to_string())]).await
    }
    /// The first host key's id, no longer owned by `MANAGEMENT_KEY`: an ordinary key that can be
    /// revoked and edited like any other (D45).
    pub fn ordinary_first_key(&self) -> String {
        self.p.db.with(|c| {
            assert!(platform_gateway::db::release_management_key(c).unwrap());
            c.query_row("SELECT id FROM keys WHERE name = 'management'", [], |r| {
                r.get(0)
            })
            .unwrap()
        })
    }
    pub async fn with(extra: &[(&str, String)]) -> Harness {
        let dir = tempfile::tempdir().unwrap();
        let prov = Arc::new(FakeProvisioner::default());
        let p = start(dir.path(), extra, prov.clone())
            .await
            .expect("platform starts");
        Harness {
            shared: Self::shared_router(&p),
            p,
            prov,
            dir,
            spec: serde_json::from_str(OPENAPI).unwrap(),
        }
    }
    pub fn shared_router(p: &Arc<Platform>) -> Router {
        let (mgmt, _) = api::router(p.clone());
        server::service(server::Dispatch {
            p: p.clone(),
            mgmt,
            serves_management: true,
            management_only: false,
        })
    }
    pub fn separate_routers(p: &Arc<Platform>) -> (Router, Router) {
        let (mgmt, _) = api::router(p.clone());
        let main = server::service(server::Dispatch {
            p: p.clone(),
            mgmt: mgmt.clone(),
            serves_management: false,
            management_only: false,
        });
        let only = server::service(server::Dispatch {
            p: p.clone(),
            mgmt,
            serves_management: true,
            management_only: true,
        });
        (main, only)
    }

    /// Management request. `template` is the contract path (`/api/v1/apps/{id}`) used to look up the
    /// operation; `path` is the concrete URL. The response is validated against the contract.
    pub async fn api(
        &self,
        method: &str,
        template: &str,
        path: &str,
        key: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, HeaderMap, Value) {
        let (status, headers, json) = raw(
            &self.shared,
            method,
            MGMT,
            path,
            key,
            body.map(|b| ("application/json", b.to_string().into_bytes())),
        )
        .await;
        self.check_contract(method, template, status, &json);
        (status, headers, json)
    }

    pub async fn get(&self, template: &str, path: &str, key: Option<&str>) -> (StatusCode, Value) {
        let (s, _, b) = self.api("GET", template, path, key, None).await;
        (s, b)
    }
    pub async fn send(
        &self,
        method: &str,
        template: &str,
        path: &str,
        key: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let (s, _, b) = self
            .api(method, template, path, Some(key), Some(body))
            .await;
        (s, b)
    }

    pub fn check_contract(&self, method: &str, template: &str, status: StatusCode, body: &Value) {
        let op = &self.spec["paths"][template][method.to_lowercase()];
        assert!(op.is_object(), "{method} {template} is not in the contract");
        assert_eq!(
            op["x-status"], "implemented",
            "{method} {template} answered but is not marked implemented"
        );
        let code = status.as_u16().to_string();
        let documented = op["responses"].get(&code);
        if status.is_success() {
            let r = documented
                .unwrap_or_else(|| panic!("{method} {template}: status {code} is not documented"));
            let r = self.resolve(r);
            if let Some(schema) = r["content"]["application/json"].get("schema") {
                self.validate(schema, body, &format!("{method} {template} {code}"));
            }
            return;
        }
        // Every error uses the one shape; the specific statuses an operation can return are documented,
        // except the generic ones any route may produce (bad host, JSON handling, unknown route).
        self.validate(
            &json!({"$ref": "#/components/schemas/Error"}),
            body,
            &format!("{method} {template} {code} error"),
        );
        let generic = [400, 404, 405, 413, 415, 421, 503];
        assert!(
            documented.is_some() || generic.contains(&status.as_u16()),
            "{method} {template}: error status {code} ({}) is not documented",
            body["error"]["code"]
        );
        let c = body["error"]["code"].as_str().unwrap();
        assert!(
            OPENAPI.contains(&format!("`{c}`"))
                || [
                    "unknown_host",
                    "app_undeployed",
                    "app_disabled",
                    "app_unavailable",
                    "capacity",
                    "misdirected_request",
                    "not_bootstrapped",
                    "not_found",
                    "method_not_allowed"
                ]
                .contains(&c),
            "error code {c:?} is not catalogued in the contract"
        );
    }

    fn resolve(&self, v: &Value) -> Value {
        match v.get("$ref").and_then(Value::as_str) {
            Some(r) => self
                .spec
                .pointer(r.trim_start_matches('#'))
                .unwrap()
                .clone(),
            None => v.clone(),
        }
    }

    pub fn validate(&self, schema: &Value, instance: &Value, what: &str) {
        let validator = {
            let mut cache = validator_cache().lock().unwrap();
            cache
                .entry(schema.to_string())
                .or_insert_with(|| {
                    let mut root = json!({"components": self.spec["components"]});
                    if let (Some(o), Some(s)) = (root.as_object_mut(), schema.as_object()) {
                        for (k, v) in s {
                            o.insert(k.clone(), v.clone());
                        }
                    }
                    Arc::new(
                        jsonschema::validator_for(&root)
                            .unwrap_or_else(|e| panic!("{what}: bad schema: {e}")),
                    )
                })
                .clone()
        };
        let errors: Vec<String> = validator
            .iter_errors(instance)
            .map(|e| format!("{e} at {}", e.instance_path))
            .collect();
        assert!(
            errors.is_empty(),
            "{what}: response does not match the contract: {errors:?}\nbody: {instance}"
        );
    }

    /// Stop the platform (releasing the data-dir lock) and keep the data dir for a restart.
    pub fn close(self) -> tempfile::TempDir {
        let Harness { p, shared, dir, .. } = self;
        drop((p, shared));
        dir
    }

    // ---- conveniences

    pub async fn host_key(&self) -> String {
        BOOTSTRAP.to_string()
    }

    pub async fn create_app(&self, id: &str) -> Value {
        let (s, b) = self
            .send("POST", "/api/v1/apps", "/api/v1/apps", BOOTSTRAP, json!({"id": id, "superuser": {"email": "admin@example.test", "password": "correct-horse-battery"}}))
            .await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
        // Most legacy fixtures exercise lifecycle, admin grant and egress behavior
        // with the former restrictive defaults. Keep those tests explicit at the
        // app level; dedicated defaults coverage uses the raw creation API.
        self.p.db.with(|c| {
            for (name, value) in [
                ("PLATFORM_EGRESS", "off"),
                ("PLATFORM_LAN_EGRESS", "off"),
                ("PLATFORM_ADMIN_UI", "off"),
                ("PLATFORM_IDLE_TIMEOUT", "300"),
                ("PLATFORM_EXEC_TIMEOUT", "30"),
                ("PLATFORM_STORAGE_ALLOWANCE", "unlimited"),
            ] {
                c.execute(
                    "UPDATE app_variables SET value=?1 WHERE app_id=?2 AND name=?3",
                    rusqlite::params![value, id, name],
                )
                .unwrap();
            }
            c.execute(
                "DELETE FROM app_variables WHERE app_id=?1 AND name='PLATFORM_MEMORY_LIMIT'",
                [id],
            )
            .unwrap();
        });
        self.p.reload_routes().await.unwrap();
        b
    }

    pub async fn set_base_domain(&self, d: &str) {
        let (s, b) = self
            .send(
                "PATCH",
                "/api/v1/host/settings",
                "/api/v1/host/settings",
                BOOTSTRAP,
                json!({"base_domain": d}),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{b}");
    }

    /// `POST /apps/{id}/releases` with a raw ZIP body, contract-checked.
    pub async fn upload(&self, app: &str, key: &str, zip: Vec<u8>) -> (StatusCode, Value) {
        self.upload_with(app, key, zip, &[])
            .await
            .expect("an upload without extra headers")
    }

    /// D58: an upload with extra request headers (currently the optional release note).
    /// `None` when the HTTP stack refuses a header value before it can be sent.
    pub async fn upload_with(
        &self,
        app: &str,
        key: &str,
        zip: Vec<u8>,
        headers: &[(&str, &str)],
    ) -> Option<(StatusCode, Value)> {
        self.upload_as(app, key, zip, "application/zip", headers)
            .await
    }

    /// D87: an upload in an explicit wire format (`application/gzip` for a tar.gz,
    /// `application/x-tar` for a plain tar).
    pub async fn upload_typed(
        &self,
        app: &str,
        key: &str,
        body: Vec<u8>,
        content_type: &str,
    ) -> (StatusCode, Value) {
        self.upload_as(app, key, body, content_type, &[])
            .await
            .expect("an upload without extra headers")
    }

    async fn upload_as(
        &self,
        app: &str,
        key: &str,
        zip: Vec<u8>,
        content_type: &str,
        headers: &[(&str, &str)],
    ) -> Option<(StatusCode, Value)> {
        let mut b = Request::builder()
            .method("POST")
            .uri(format!("/api/v1/apps/{app}/releases"))
            .header("host", MGMT)
            .header("authorization", format!("Bearer {key}"))
            .header("content-type", content_type);
        for (name, value) in headers {
            b = b.header(
                *name,
                axum::http::HeaderValue::from_bytes(value.as_bytes()).ok()?,
            );
        }
        let resp = self
            .shared
            .clone()
            .oneshot(b.body(Body::from(zip)).unwrap())
            .await
            .unwrap();
        let (parts, body) = resp.into_parts();
        let bytes = to_bytes(body, 8 * 1024 * 1024).await.unwrap();
        let b = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
        self.check_contract("POST", "/api/v1/apps/{id}/releases", parts.status, &b);
        Some((parts.status, b))
    }

    pub async fn activate(&self, app: &str, key: &str, version: &str) -> (StatusCode, Value) {
        self.send(
            "PUT",
            "/api/v1/apps/{id}/active",
            &format!("/api/v1/apps/{app}/active"),
            key,
            json!({ "version": version }),
        )
        .await
    }

    pub async fn app_key(&self, app: &str) -> String {
        let (s, b) = self
            .send(
                "POST",
                "/api/v1/keys",
                "/api/v1/keys",
                BOOTSTRAP,
                json!({"name": format!("{app} agent"), "scope": {"type": "app", "app": app}}),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
        b["token"].as_str().unwrap().to_string()
    }
}

/// Raw request with an explicit `Host`; returns status, headers and the JSON body (or `Null`/string).
pub async fn raw(
    router: &Router,
    method: &str,
    host: &str,
    path: &str,
    key: Option<&str>,
    body: Option<(&str, Vec<u8>)>,
) -> (StatusCode, HeaderMap, Value) {
    let mut b = Request::builder().method(method).uri(path);
    if !host.is_empty() {
        b = b.header("host", host);
    }
    if let Some(k) = key {
        b = b.header("authorization", format!("Bearer {k}"));
    }
    let req = match body {
        Some((ct, bytes)) => b
            .header("content-type", ct)
            .body(Body::from(bytes))
            .unwrap(),
        None => b.body(Body::empty()).unwrap(),
    };
    let resp = router.clone().oneshot(req).await.unwrap();
    let (parts, body) = resp.into_parts();
    let bytes = to_bytes(body, 8 * 1024 * 1024).await.unwrap();
    let value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    (parts.status, parts.headers, value)
}

/// An RFC 3339 timestamp `days` from now (key expiries must be in the future and within 10 years).
pub fn in_days(days: i64) -> String {
    platform_gateway::db::fmt(platform_gateway::db::now() + time::Duration::days(days))
}

/// Diagnostic for the currently running test, written to that test's detail
/// log by `scripts/test.sh` (libtest captures it and shows it with the
/// failure section; see `docs/engineering-policy.md`). The test name is the
/// libtest thread name.
pub fn note(msg: &str) {
    let test = std::thread::current()
        .name()
        .unwrap_or("<unknown>")
        .to_string();
    eprintln!("NOTE {test}: {msg}");
}

/// Equality check whose failure prefixes the caller's source location:
/// `<file>:<line>: expected <expected>, got <actual>`. `#[track_caller]`
/// plus the explicit `Location::caller()` keep the reported line at the
/// call site, not inside this helper.
#[track_caller]
pub fn check_eq<T>(expected: &T, actual: &T)
where
    T: PartialEq + std::fmt::Debug,
{
    if expected != actual {
        let loc = std::panic::Location::caller();
        panic!("{loc}: expected {expected:?}, got {actual:?}");
    }
}

/// A release ZIP built in memory: `manifest.json` for `version` plus `files`.
pub fn release_zip(version: &str, extra_manifest: &str, files: &[(&str, &[u8])]) -> Vec<u8> {
    release_zip_with(
        zip::CompressionMethod::Deflated,
        version,
        extra_manifest,
        files,
    )
}

/// As `release_zip`, with the entry compression chosen. Stored entries keep their bytes
/// literal, which a test needs when it patches the archive in place; deflate output is not
/// byte-stable across zip releases.
pub fn release_zip_with(
    method: zip::CompressionMethod,
    version: &str,
    extra_manifest: &str,
    files: &[(&str, &[u8])],
) -> Vec<u8> {
    release_zip_for(
        method,
        platform_gateway::runtime::latest(),
        version,
        extra_manifest,
        files,
    )
}

/// D84: as `release_zip_with`, for an explicit PocketBase runtime.
pub fn release_zip_for(
    method: zip::CompressionMethod,
    pocketbase: &str,
    version: &str,
    extra_manifest: &str,
    files: &[(&str, &[u8])],
) -> Vec<u8> {
    use std::io::Write;
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let o = zip::write::SimpleFileOptions::default().compression_method(method);
    let manifest =
        format!(r#"{{"version":"{version}","pocketbase":"{pocketbase}"{extra_manifest}}}"#);
    w.start_file("manifest.json", o).unwrap();
    w.write_all(manifest.as_bytes()).unwrap();
    for (name, data) in files {
        w.start_file(*name, o).unwrap();
        w.write_all(data).unwrap();
    }
    w.finish().unwrap().into_inner()
}

/// D87: the same release tree as `release_zip`, as a tar (gzipped when asked):
/// `manifest.json` for `version` plus `files`, PocketBase 0.43.1.
pub fn release_tar(
    version: &str,
    extra_manifest: &str,
    files: &[(&str, &[u8])],
    gzipped: bool,
) -> Vec<u8> {
    let mut b = tar::Builder::new(Vec::new());
    let manifest = format!(
        r#"{{"version":"{version}","pocketbase":"{}"{extra_manifest}}}"#,
        platform_gateway::runtime::latest()
    );
    let mut add = |name: &str, data: &[u8]| {
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        b.append_data(&mut h, name, data).unwrap();
    };
    add("manifest.json", manifest.as_bytes());
    for (name, data) in files {
        add(name, data);
    }
    let bytes = b.into_inner().unwrap();
    if gzipped {
        use std::io::Write;
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(&bytes).unwrap();
        e.finish().unwrap()
    } else {
        bytes
    }
}
