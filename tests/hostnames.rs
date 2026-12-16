//! D51: generated and custom hostnames, one movable primary, first-saved-wins ownership,
//! all-or-nothing routing-set changes, migration and restart. In-process against a real
//! `Platform` with the fake provisioner; the live PocketBase, TLS-proxy and worker-PID
//! evidence is `tests/e2e/test_hostnames.py`.

mod common;

use axum::http::{HeaderMap, StatusCode};
use common::*;
use serde_json::{Value, json};

const APPS: &str = "/api/v1/apps";
const HOSTS: &str = "/api/v1/apps/{id}/hostnames";
const ONE_HOST: &str = "/api/v1/apps/{id}/hostnames/{hostname}";
const PRIMARY: &str = "/api/v1/apps/{id}/primary-hostname";
const SETTINGS: &str = "/api/v1/host/settings";

fn code(b: &Value) -> &str {
    b["error"]["code"]
        .as_str()
        .unwrap_or_else(|| panic!("not an error body: {b}"))
}

fn names(app: &Value) -> Vec<(String, String, bool)> {
    app["hostnames"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| {
            (
                h["hostname"].as_str().unwrap().to_string(),
                h["kind"].as_str().unwrap().to_string(),
                h["primary"].as_bool().unwrap(),
            )
        })
        .collect()
}

impl Harness {
    async fn create(&self, body: Value) -> (StatusCode, Value) {
        self.send("POST", APPS, APPS, BOOTSTRAP, body).await
    }
    async fn add(&self, id: &str, host: &str) -> (StatusCode, Value) {
        let url = format!("/api/v1/apps/{id}/hostnames");
        self.send("POST", HOSTS, &url, BOOTSTRAP, json!({"hostname": host}))
            .await
    }
    async fn remove(&self, id: &str, host: &str) -> (StatusCode, Value) {
        let url = format!("/api/v1/apps/{id}/hostnames/{host}");
        let (s, _, b) = self
            .api("DELETE", ONE_HOST, &url, Some(BOOTSTRAP), None)
            .await;
        (s, b)
    }
    async fn primary(&self, id: &str, host: &str) -> (StatusCode, Value) {
        let url = format!("/api/v1/apps/{id}/primary-hostname");
        self.send("PUT", PRIMARY, &url, BOOTSTRAP, json!({"hostname": host}))
            .await
    }
    async fn app(&self, id: &str) -> Value {
        let url = format!("/api/v1/apps/{id}");
        self.get("/api/v1/apps/{id}", &url, Some(BOOTSTRAP)).await.1
    }
    async fn base(&self, base: Value) -> (StatusCode, Value) {
        self.send(
            "PATCH",
            SETTINGS,
            SETTINGS,
            BOOTSTRAP,
            json!({"base_domain": base}),
        )
        .await
    }
    /// The status and code the proxy gives a request for `host`.
    async fn routed(&self, host: &str) -> (StatusCode, String) {
        let (s, _, b) = raw(&self.shared, "GET", host, "/", None, None).await;
        (s, b["error"]["code"].as_str().unwrap_or("").to_string())
    }
}

const UNDEPLOYED: (StatusCode, &str) = (StatusCode::SERVICE_UNAVAILABLE, "app_undeployed");

async fn assert_routes(h: &Harness, host: &str) {
    let (s, c) = h.routed(host).await;
    assert_eq!((s, c.as_str()), UNDEPLOYED, "{host} must route to an app");
}
async fn assert_unknown(h: &Harness, host: &str) {
    let (s, c) = h.routed(host).await;
    assert_eq!(
        (s, c.as_str()),
        (StatusCode::NOT_FOUND, "unknown_host"),
        "{host} must not route"
    );
}

#[tokio::test]
async fn both_base_layouts_derive_the_generated_name() {
    // Layout 1: no app base, so the management hostname is the base.
    let h = Harness::new().await;
    let (s, a) = h.create(json!({"id": "scouts"})).await;
    assert_eq!(s, StatusCode::CREATED, "{a}");
    assert_eq!(a["hostname"], "scouts.manage.example.test");
    assert_eq!(
        names(&a),
        [(
            "scouts.manage.example.test".into(),
            "generated".into(),
            true
        )]
    );
    assert_routes(&h, "scouts.manage.example.test").await;
    // Layout 2: an explicit app base, separate from the management hostname.
    let (s, _) = h.base(json!("example.test")).await;
    assert_eq!(s, StatusCode::OK);
    let (s, b) = h.create(json!({"id": "cubs"})).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert_eq!(b["hostname"], "cubs.example.test");
    assert_routes(&h, "cubs.example.test").await;
    // The earlier app keeps its name and gains the new generated one: nothing broke.
    let a = h.app("scouts").await;
    assert_eq!(
        names(&a),
        [
            ("scouts.manage.example.test".into(), "retained".into(), true),
            ("scouts.example.test".into(), "generated".into(), false),
        ]
    );
    assert_routes(&h, "scouts.manage.example.test").await;
    assert_routes(&h, "scouts.example.test").await;
    // Names are matched case-insensitively and a trailing dot is ignored.
    assert_routes(&h, "Scouts.Example.Test.").await;
}

#[tokio::test]
async fn generated_and_custom_names_route_together_and_dedupe() {
    let h = Harness::new().await;
    h.base(json!("example.test")).await;
    let (s, a) = h
        .create(json!({"id": "scouts", "hostnames": ["Scouts.Example.Org", "scouts.example.test", "scouts.example.org."]}))
        .await;
    assert_eq!(s, StatusCode::CREATED, "{a}");
    assert_eq!(
        names(&a),
        [
            ("scouts.example.test".into(), "generated".into(), true),
            ("scouts.example.org".into(), "custom".into(), false)
        ],
        "an identical generated and custom name is one route"
    );
    assert_routes(&h, "scouts.example.test").await;
    assert_routes(&h, "scouts.example.org").await;
    // Adding the app's own generated name, or an existing custom one, changes nothing.
    for name in ["scouts.example.test", "scouts.example.org"] {
        let (s, b) = h.add("scouts", name).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(names(&b).len(), 2);
    }
    // Validation: a template, a wildcard, a bare label and an IP are refused.
    for bad in [
        "scouts.#",
        "*.example.org",
        "localhost",
        "1.2.3.4",
        "a b.example.org",
    ] {
        let (s, b) = h.add("scouts", bad).await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::UNPROCESSABLE_ENTITY, "invalid_hostname"),
            "{bad}"
        );
    }
    // The generated and primary names stay; a custom name can go and is then unknown.
    let (s, b) = h.remove("scouts", "scouts.example.test").await;
    assert_eq!((s, code(&b)), (StatusCode::CONFLICT, "hostname_primary"));
    let (s, b) = h.remove("scouts", "scouts.example.org").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_unknown(&h, "scouts.example.org").await;
    let (s, b) = h.remove("scouts", "scouts.example.org").await;
    assert_eq!((s, code(&b)), (StatusCode::NOT_FOUND, "hostname_not_found"));
    let (s, b) = h.add("scouts", "scouts.example.org").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    h.primary("scouts", "scouts.example.org").await;
    let (s, b) = h.remove("scouts", "scouts.example.test").await;
    assert_eq!((s, code(&b)), (StatusCode::CONFLICT, "hostname_generated"));
}

#[tokio::test]
async fn first_saved_wins_in_either_order_and_the_owner_is_named_to_the_operator() {
    let h = Harness::new().await;
    h.base(json!("example.test")).await;
    h.create(json!({"id": "other", "hostnames": ["scouts.example.test"]}))
        .await;
    // Existing claim against a new app that would derive the same name.
    let (s, b) = h.create(json!({"id": "scouts"})).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::CONFLICT, "hostname_taken"),
        "{b}"
    );
    assert!(
        b["error"]["message"]
            .as_str()
            .unwrap()
            .contains("\"other\"")
    );
    assert_eq!(
        b["error"]["details"]["conflicts"],
        json!([{"app": "scouts", "hostname": "scouts.example.test", "reason": "owned_by_app", "owner": "other"}])
    );
    assert!(
        h.p.db
            .with(|c| platform_gateway::db::get_app(c, "scouts").unwrap())
            .is_none()
    );
    assert!(!h.p.app_dir("scouts").exists(), "nothing is left behind");
    // Reverse order: the derived name exists first, a later custom claim loses.
    h.create(json!({"id": "early"})).await;
    let (s, b) = h.add("other", "early.example.test").await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::CONFLICT, "hostname_taken"),
        "{b}"
    );
    assert_eq!(b["error"]["details"]["conflicts"][0]["owner"], "early");
    // The route stayed where it was.
    assert_routes(&h, "early.example.test").await;
    let other = h.app("other").await;
    assert_eq!(names(&other).len(), 2);
    // A conflicting name inside a longer list rejects the whole creation.
    let (s, b) = h
        .create(json!({"id": "third", "hostnames": ["free.example.org", "early.example.test"]}))
        .await;
    assert_eq!((s, code(&b)), (StatusCode::CONFLICT, "hostname_taken"));
    assert_unknown(&h, "free.example.org").await;
    assert_unknown(&h, "third.example.test").await;
    // Anonymous callers learn nothing: an owned and a free name look alike, and the
    // management API refuses them.
    let owned = raw(
        &h.shared,
        "GET",
        "early.example.test",
        "/api/v1/apps",
        None,
        None,
    )
    .await;
    let free = raw(
        &h.shared,
        "GET",
        "nobody.example.test",
        "/api/v1/apps",
        None,
        None,
    )
    .await;
    assert_eq!(owned.0, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(free.0, StatusCode::NOT_FOUND);
    assert!(!free.2.to_string().contains("early"));
    let (s, _, b) = raw(
        &h.shared,
        "POST",
        MGMT,
        "/api/v1/apps/other/hostnames",
        None,
        Some((
            "application/json",
            br#"{"hostname":"x.example.org"}"#.to_vec(),
        )),
    )
    .await;
    assert_eq!((s, code(&b)), (StatusCode::UNAUTHORIZED, "unauthorized"));
    assert!(!b.to_string().contains("other"));
}

#[tokio::test]
async fn the_management_hostname_is_reserved() {
    let h = Harness::new().await;
    // An app whose generated name would be the management hostname is refused.
    h.base(json!("example.test")).await;
    let (s, b) = h.create(json!({"id": "manage"})).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::CONFLICT, "hostname_taken"),
        "{b}"
    );
    assert_eq!(
        b["error"]["details"]["conflicts"][0]["reason"],
        "management_host"
    );
    h.create(json!({"id": "alpha"})).await;
    let (s, b) = h.add("alpha", MGMT).await;
    assert_eq!((s, code(&b)), (StatusCode::CONFLICT, "hostname_taken"));
    let (s, b) = h.create(json!({"id": "beta", "hostnames": [MGMT]})).await;
    assert_eq!((s, code(&b)), (StatusCode::CONFLICT, "hostname_taken"));
    // The management API still answers on its own host only.
    assert_eq!(
        h.get("/api/v1/info", "/api/v1/info", None).await.0,
        StatusCode::OK
    );
    assert_unknown(&h, "beta.example.test").await;
}

#[tokio::test]
async fn hostname_input_limit_applies_before_deduplication() {
    let h = Harness::new().await;
    let (s, b) = h
        .create(json!({"id":"alpha","hostnames":vec!["same.test"; 17]}))
        .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNPROCESSABLE_ENTITY, "validation_failed")
    );
    let (s, b) = h
        .create(json!({"id":"alpha","hostnames":vec!["same.test"; 16]}))
        .await;
    assert_eq!(s, StatusCode::CREATED);
    assert_eq!(names(&b).len(), 2);
}

#[tokio::test]
async fn base_moves_count_distinct_names_and_background_work_counts_apps() {
    let h = Harness::new().await;
    h.base(json!("one.test")).await;
    let names: Vec<_> = (0..15).map(|i| format!("alpha.alias{i}.test")).collect();
    let (s, body) = h.create(json!({"id":"alpha", "hostnames": names})).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    h.create(json!({"id":"beta"})).await;
    let (s, b) = h.base(json!("two.test")).await;
    assert_eq!((s, code(&b)), (StatusCode::CONFLICT, "hostname_conflict"));
    assert_eq!(
        b["error"]["details"]["conflicts"][0]["reason"],
        "hostname_limit"
    );
    assert_unknown(&h, "beta.two.test").await;
    assert_routes(&h, "alpha.one.test").await;
    // An existing alias fits even at the limit. Beta retains its old name.
    assert_eq!(h.base(json!("alias0.test")).await.0, StatusCode::OK);
    let routes = h.p.route_snapshot();
    assert_eq!(routes.len(), 18);
    let mut ids: Vec<_> = platform_gateway::platform::app_routes(&routes)
        .map(|r| r.id.as_str())
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, ["alpha", "beta"]);
}

#[tokio::test]
async fn a_conflicting_base_change_keeps_every_current_route() {
    let h = Harness::new().await;
    h.base(json!("one.test")).await;
    h.create(json!({"id": "alpha"})).await;
    h.create(json!({"id": "beta", "hostnames": ["alpha.two.test"]}))
        .await;
    let before = (h.app("alpha").await, h.app("beta").await);
    // `alpha.two.test` already belongs to beta: the whole change is refused.
    let (s, b) = h.base(json!("two.test")).await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::CONFLICT, "hostname_conflict"),
        "{b}"
    );
    assert_eq!(
        b["error"]["details"]["conflicts"],
        json!([{"app": "alpha", "hostname": "alpha.two.test", "reason": "owned_by_app", "owner": "beta"}])
    );
    assert_eq!((h.app("alpha").await, h.app("beta").await), before);
    let (_, st) = h.get(SETTINGS, SETTINGS, Some(BOOTSTRAP)).await;
    assert_eq!(st["base_domain"], "one.test");
    assert_routes(&h, "alpha.one.test").await;
    assert_routes(&h, "beta.one.test").await;
    assert_unknown(&h, "beta.two.test").await;
    // Removing the obstacle lets the same change through, retaining every old name.
    assert_eq!(h.remove("beta", "alpha.two.test").await.0, StatusCode::OK);
    assert_eq!(h.base(json!("two.test")).await.0, StatusCode::OK);
    for host in [
        "alpha.one.test",
        "alpha.two.test",
        "beta.one.test",
        "beta.two.test",
    ] {
        assert_routes(&h, host).await;
    }
    // Retained names are cleaned up on request, once they are not primary.
    let (s, b) = h.remove("alpha", "alpha.one.test").await;
    assert_eq!((s, code(&b)), (StatusCode::CONFLICT, "hostname_primary"));
    assert_eq!(h.primary("alpha", "alpha.two.test").await.0, StatusCode::OK);
    assert_eq!(h.remove("alpha", "alpha.one.test").await.0, StatusCode::OK);
    assert_unknown(&h, "alpha.one.test").await;
}

#[tokio::test]
async fn concurrent_claims_have_one_winner() {
    let h = std::sync::Arc::new(Harness::new().await);
    h.base(json!("example.test")).await;
    let ids = ["aaa", "bbb", "ccc", "ddd", "eee", "fff"];
    for id in ids {
        h.create(json!({"id": id})).await;
    }
    let tasks: Vec<_> = ids
        .iter()
        .map(|id| {
            let (h, id) = (h.clone(), id.to_string());
            tokio::spawn(async move { h.add(&id, "contested.example.org").await })
        })
        .collect();
    let mut wins = Vec::new();
    for (id, t) in ids.iter().zip(tasks) {
        let (s, b) = t.await.unwrap();
        match s {
            StatusCode::OK => wins.push(*id),
            StatusCode::CONFLICT => assert_eq!(code(&b), "hostname_taken"),
            other => panic!("unexpected {other}: {b}"),
        }
    }
    assert_eq!(wins.len(), 1, "{wins:?}");
    assert_routes(&h, "contested.example.org").await;
    let mut owners = 0;
    for id in ids {
        owners += names(&h.app(id).await)
            .iter()
            .filter(|(n, _, _)| n == "contested.example.org")
            .count();
    }
    assert_eq!(owners, 1);
    // The same race at creation time: one app is created, the rest are refused whole.
    let tasks: Vec<_> = ["ggg", "hhh", "iii", "jjj"]
        .iter()
        .map(|id| {
            let (h, id) = (h.clone(), id.to_string());
            tokio::spawn(async move {
                h.create(json!({"id": id, "hostnames": ["race.example.org"]}))
                    .await
            })
        })
        .collect();
    let mut created = 0;
    for t in tasks {
        let (s, b) = t.await.unwrap();
        match s {
            StatusCode::CREATED => created += 1,
            StatusCode::CONFLICT => assert_eq!(code(&b), "hostname_taken"),
            other => panic!("unexpected {other}: {b}"),
        }
    }
    assert_eq!(created, 1);
}

#[tokio::test]
async fn primary_moves_atomically_and_alone() {
    let h = Harness::new().await;
    h.base(json!("example.test")).await;
    h.create(json!({"id": "alpha", "hostnames": ["alpha.example.org"]}))
        .await;
    h.create(json!({"id": "beta"})).await;
    let runtime =
        h.p.existing_runtime("alpha")
            .map(|r| std::sync::Arc::as_ptr(&r) as usize);
    let (s, b) = h.primary("alpha", "alpha.example.org").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["hostname"], "alpha.example.org");
    assert_eq!(
        names(&b),
        [
            ("alpha.example.org".into(), "custom".into(), true),
            ("alpha.example.test".into(), "generated".into(), false)
        ]
    );
    // Both names still route, nothing redirected; the worker runtime is the same object.
    assert_routes(&h, "alpha.example.org").await;
    assert_routes(&h, "alpha.example.test").await;
    assert_eq!(
        h.p.existing_runtime("alpha")
            .map(|r| std::sync::Arc::as_ptr(&r) as usize),
        runtime
    );
    // Unknown names and another app's names are the same 404; nothing changed.
    for name in ["nope.example.org", "beta.example.test"] {
        let (s, b) = h.primary("alpha", name).await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::NOT_FOUND, "hostname_not_found"),
            "{name}"
        );
        assert!(!b.to_string().contains("beta") || name == "beta.example.test");
    }
    assert_eq!(h.app("alpha").await["hostname"], "alpha.example.org");
    // Back again.
    assert_eq!(
        h.primary("alpha", "alpha.example.test").await.0,
        StatusCode::OK
    );
    assert_eq!(h.app("alpha").await["hostname"], "alpha.example.test");
    // D92: an app key with Deploy on the app promotes the external name and back, but
    // the generated name is off-limits to it.
    let key = h.app_key("alpha").await;
    let (s, b) = h.primary_as(&key, "alpha", "alpha.example.org").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["hostname"], "alpha.example.org");
    let (s, b) = h.primary_as(&key, "alpha", "alpha.example.test").await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::FORBIDDEN, "forbidden_scope"),
        "{b}"
    );
    assert_eq!(h.app("alpha").await["hostname"], "alpha.example.org");
    // The external primary removed by this key hands the primary back to the generated
    // name, which keeps routing.
    let (s, b) = h.remove_as(&key, "alpha", "alpha.example.org").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["hostname"], "alpha.example.test");
    assert_eq!(
        names(&b),
        [("alpha.example.test".into(), "generated".into(), true)]
    );
}

#[tokio::test]
async fn names_survive_restart_and_deletion_frees_them() {
    let h = Harness::new().await;
    h.base(json!("example.test")).await;
    h.create(json!({"id": "alpha", "hostnames": ["alpha.example.org"]}))
        .await;
    h.primary("alpha", "alpha.example.org").await;
    let dir = h.close();
    let again = start(
        dir.path(),
        &[],
        std::sync::Arc::new(FakeProvisioner::default()),
    )
    .await
    .unwrap();
    let router = Harness::shared_router(&again);
    for host in ["alpha.example.org", "alpha.example.test"] {
        let (s, _, b) = raw(&router, "GET", host, "/", None, None).await;
        assert_eq!(
            (s, b["error"]["code"].as_str()),
            (StatusCode::SERVICE_UNAVAILABLE, Some("app_undeployed"))
        );
    }
    let (_, _, b) = raw(
        &router,
        "GET",
        MGMT,
        "/api/v1/apps/alpha",
        Some(BOOTSTRAP),
        None,
    )
    .await;
    assert_eq!(b["hostname"], "alpha.example.org");
    // Deleting the app releases every name.
    let (s, _, b) = raw(
        &router,
        "DELETE",
        MGMT,
        "/api/v1/apps/alpha?confirm=alpha",
        Some(BOOTSTRAP),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let left: i64 = again
        .db
        .run(|c| c.query_row("SELECT COUNT(*) FROM app_hostnames", [], |r| r.get(0)))
        .await
        .unwrap();
    assert_eq!(left, 0);
}

#[tokio::test]
async fn management_host_change_moves_generated_names_without_dropping_old_ones() {
    // With no app base, the management hostname is the base: moving it at restart
    // derives new generated names and keeps the old ones as retained routes.
    let h = Harness::new().await;
    h.create(json!({"id": "alpha"})).await;
    let dir = h.close();
    let mut pairs = env(dir.path(), &[]);
    pairs.retain(|(k, _)| !k.ends_with("MANAGEMENT_HOST"));
    pairs.push((
        platform_gateway::naming::env_name("MANAGEMENT_HOST"),
        "admin.example.test".into(),
    ));
    let cfg = platform_gateway::config::Config::from_pairs(&pairs).unwrap();
    let again = platform_gateway::startup::build(
        cfg,
        paths(dir.path()),
        std::sync::Arc::new(FakeProvisioner::default()),
    )
    .await
    .unwrap();
    let router = Harness::shared_router(&again);
    let (_, _, b) = raw(
        &router,
        "GET",
        "admin.example.test",
        "/api/v1/apps/alpha",
        Some(BOOTSTRAP),
        None,
    )
    .await;
    assert_eq!(
        names(&b),
        [
            ("alpha.manage.example.test".into(), "retained".into(), true),
            ("alpha.admin.example.test".into(), "generated".into(), false)
        ]
    );
}

#[tokio::test]
async fn the_published_public_url_follows_the_primary_and_cannot_be_set_by_an_app() {
    // D72: every start publishes `https://<primary>`; a primary change is seen by the next
    // start, a custom primary is published as is, and no stored variable can stand in for it.
    let h = Harness::new().await;
    let name = platform_gateway::naming::public_url_env();
    let (s, a) = h
        .create(json!({"id": "scouts", "hostnames": ["Members.Example.Org"]}))
        .await;
    assert_eq!(s, StatusCode::CREATED, "{a}");
    // (a) a new app's primary is its generated name.
    assert_eq!(
        h.p.public_url("scouts").await.unwrap(),
        "https://scouts.manage.example.test"
    );
    // (d) a custom primary is published as the custom name (lowercase, no port or slash);
    // (c) the very next start sees it, nothing restarted by the change itself.
    let (s, b) = h.primary("scouts", "members.example.org").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(
        h.p.public_url("scouts").await.unwrap(),
        "https://members.example.org"
    );
    // Secondary and generated names are not published; moving back publishes the generated one.
    let (s, b) = h.primary("scouts", "scouts.manage.example.test").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(
        h.p.public_url("scouts").await.unwrap(),
        "https://scouts.manage.example.test"
    );
    // (b) the variables API refuses the name (reserved), for app and host keys alike.
    let url = "/api/v1/apps/scouts/variables";
    let t = "/api/v1/apps/{id}/variables";
    let (s, b) = h
        .send(
            "PATCH",
            t,
            url,
            BOOTSTRAP,
            json!({"variables": {name.clone(): {"value": "https://evil.test"}}}),
        )
        .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNPROCESSABLE_ENTITY, "reserved_variable"),
        "{b}"
    );
    let (s, _) = h
        .send(
            "PATCH",
            t,
            url,
            BOOTSTRAP,
            json!({"variables": {name.to_ascii_lowercase(): {"value": "x"}}}),
        )
        .await;
    assert!(s.is_client_error(), "a lowercase spelling is refused too");
    // The list shows it, read-only, with the URL the next start publishes; ordinary rows are not.
    let (_, l) = h.get(t, url, Some(BOOTSTRAP)).await;
    let row = l["variables"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["name"] == name.as_str())
        .unwrap_or_else(|| panic!("{l}"));
    assert_eq!(row["value"], "https://scouts.manage.example.test");
    assert_eq!(
        (row["read_only"].clone(), row["reserved"].clone()),
        (json!(true), json!(true))
    );
    assert!(
        l["variables"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|v| v["read_only"] == true)
            .count()
            == 1
    );
    // A row an older version (or a restored backup) might hold never reaches a worker, in any spelling.
    for spelling in [name.clone(), name.to_ascii_lowercase()] {
        h.p.db.with(|c| {
            c.execute(
                "INSERT INTO app_variables(app_id,name,value,secret,updated_at) \
                 VALUES('scouts',?1,'https://evil.test',0,'t')",
                [&spelling],
            )
            .unwrap()
        });
    }
    let (env, _) = h.p.worker_env("scouts").await.unwrap();
    assert!(
        !env.iter().any(|(k, _)| k.eq_ignore_ascii_case(&name)),
        "a stored value must not reach the worker: {env:?}"
    );
    assert_eq!(
        h.p.public_url("scouts").await.unwrap(),
        "https://scouts.manage.example.test"
    );
}

/// D88: an unrouted host answers 404 by default; two host settings turn it into a fixed 302,
/// one for names under the app base and one for any other host. Live, no path, no query.
#[tokio::test]
async fn unrouted_hosts_can_redirect_to_a_fixed_url() {
    let h = Harness::new().await;
    let (s, b) = h.base(json!("apps.test")).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["unknown_app_redirect_url"], Value::Null);
    assert_eq!(b["unknown_host_redirect_url"], Value::Null);
    let (s, _) = h.create(json!({"id": "scouts"})).await;
    assert_eq!(s, StatusCode::CREATED);
    let location = |hh: HeaderMap| hh.get("location").map(|v| v.to_str().unwrap().to_string());

    // Default: both kinds are the generic 404.
    assert_unknown(&h, "ghost.apps.test").await;
    assert_unknown(&h, "other.example.org").await;

    let (s, b) = h
        .send(
            "PATCH",
            SETTINGS,
            SETTINGS,
            BOOTSTRAP,
            json!({"unknown_app_redirect_url": "https://welcome.example.org/hello?x=1"}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(
        b["unknown_app_redirect_url"],
        "https://welcome.example.org/hello?x=1"
    );
    // Only the app-base kind redirects; the other still 404s; the path and query are not carried.
    let (s, hh, _) = raw(&h.shared, "GET", "ghost.apps.test", "/a/b?c=d", None, None).await;
    assert_eq!(s, StatusCode::FOUND);
    assert_eq!(
        location(hh.clone()).as_deref(),
        Some("https://welcome.example.org/hello?x=1")
    );
    assert_eq!(hh.get("cache-control").unwrap(), "no-store");
    assert_unknown(&h, "other.example.org").await;
    // The base domain itself and a lookalike suffix are not "under" the base.
    assert_unknown(&h, "apps.test").await;
    assert_unknown(&h, "evilapps.test").await;
    // A configured app still routes.
    assert_routes(&h, "scouts.apps.test").await;

    let (s, _) = h
        .send(
            "PATCH",
            SETTINGS,
            SETTINGS,
            BOOTSTRAP,
            json!({"unknown_host_redirect_url": "http://elsewhere.example.org"}),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let (s, hh, _) = raw(&h.shared, "GET", "other.example.org", "/", None, None).await;
    assert_eq!(
        (s, location(hh).as_deref()),
        (StatusCode::FOUND, Some("http://elsewhere.example.org"))
    );
    let (s, hh, _) = raw(&h.shared, "GET", "ghost.apps.test", "/", None, None).await;
    assert_eq!(
        (s, location(hh).as_deref()),
        (
            StatusCode::FOUND,
            Some("https://welcome.example.org/hello?x=1")
        )
    );

    // A base move re-aims the classification live.
    let (s, _) = h.base(json!("moved.test")).await;
    assert_eq!(s, StatusCode::OK);
    let (_, hh, _) = raw(&h.shared, "GET", "ghost.apps.test", "/", None, None).await;
    assert_eq!(
        location(hh).as_deref(),
        Some("http://elsewhere.example.org")
    );
    let (_, hh, _) = raw(&h.shared, "GET", "ghost.moved.test", "/", None, None).await;
    assert_eq!(
        location(hh).as_deref(),
        Some("https://welcome.example.org/hello?x=1")
    );

    // Validation: a fixed absolute http(s) URL or null.
    for bad in [
        json!("ftp://x.test"),
        json!("//x.test"),
        json!("https://"),
        json!("https://u:p@x.test"),
        json!("https://x.test/a b"),
        json!("javascript:alert(1)"),
        json!(format!("https://x.test/{}", "a".repeat(2100))),
    ] {
        let (s, b) = h
            .send(
                "PATCH",
                SETTINGS,
                SETTINGS,
                BOOTSTRAP,
                json!({"unknown_host_redirect_url": bad}),
            )
            .await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::UNPROCESSABLE_ENTITY, "validation_failed"),
            "{bad}: {b}"
        );
    }
    let (s, _) = h
        .send(
            "PATCH",
            SETTINGS,
            SETTINGS,
            BOOTSTRAP,
            json!({"unknown_host_redirect_url": 5}),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // Null restores the 404.
    let (s, b) = h
        .send(
            "PATCH",
            SETTINGS,
            SETTINGS,
            BOOTSTRAP,
            json!({"unknown_app_redirect_url": null, "unknown_host_redirect_url": null}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_unknown(&h, "ghost.moved.test").await;
    assert_unknown(&h, "other.example.org").await;
}

// ---------------------------------------------------------------- D92: scoped keys

impl Harness {
    async fn scoped_key(&self, scope: Value) -> String {
        let (s, b) = self
            .send(
                "POST",
                "/api/v1/keys",
                "/api/v1/keys",
                BOOTSTRAP,
                json!({"name": "scoped", "scope": scope}),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
        b["token"].as_str().unwrap().to_string()
    }
    async fn add_as(&self, key: &str, id: &str, host: &str) -> (StatusCode, Value) {
        let url = format!("/api/v1/apps/{id}/hostnames");
        self.send("POST", HOSTS, &url, key, json!({"hostname": host}))
            .await
    }
    async fn remove_as(&self, key: &str, id: &str, host: &str) -> (StatusCode, Value) {
        let url = format!("/api/v1/apps/{id}/hostnames/{host}");
        let (s, _, b) = self.api("DELETE", ONE_HOST, &url, Some(key), None).await;
        (s, b)
    }
    async fn primary_as(&self, key: &str, id: &str, host: &str) -> (StatusCode, Value) {
        let url = format!("/api/v1/apps/{id}/primary-hostname");
        self.send("PUT", PRIMARY, &url, key, json!({"hostname": host}))
            .await
    }
}

/// D92: a Create-enabled app-set key adds, promotes and removes external custom hostnames on
/// the app it created; the generated name always routes and becomes primary when the primary
/// external name is removed. The app base and its subdomains, a non-Deploy key and another
/// app's key are refused. Host keys keep every right they had.
#[tokio::test]
async fn deploy_keys_manage_external_hostnames_but_never_the_app_base_range() {
    let h = Harness::new().await;
    h.base(json!("example.test")).await;
    h.create(json!({"id": "other", "hostnames": ["inside.example.test"]}))
        .await;
    // A Create-enabled key with one slot and no existing apps: Deploy bundle on what it creates.
    let creator = h
        .scoped_key(json!({"type": "apps", "apps": [],
            "app_management": {"create_apps": true, "max_apps": 1}}))
        .await;
    let (s, b) = h
        .send(
            "POST",
            APPS,
            APPS,
            &creator,
            json!({"id": "shop", "mode": "on-demand"}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let generated = "shop.example.test";
    assert_routes(&h, generated).await;

    // Add an external name; the generated name keeps routing and stays primary.
    let (s, b) = h.add_as(&creator, "shop", "Shop.External.Org.").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(
        names(&b),
        [
            (generated.into(), "generated".into(), true),
            ("shop.external.org".into(), "custom".into(), false),
        ]
    );
    assert_routes(&h, "shop.external.org").await;
    // The generated name, the base apex and any subdomain of the base are refused; a
    // lookalike suffix is an ordinary external name.
    for host in [
        generated,
        "example.test",
        "anything.example.test",
        "deep.sub.example.test",
    ] {
        let (s, b) = h.add_as(&creator, "shop", host).await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::FORBIDDEN, "forbidden_scope"),
            "{host}: {b}"
        );
    }
    for host in ["notexample.test", "x.example.test.evil.org"] {
        let (s, b) = h.add_as(&creator, "shop", host).await;
        assert_eq!(s, StatusCode::OK, "{host}: {b}");
        assert_eq!(h.remove_as(&creator, "shop", host).await.0, StatusCode::OK);
    }
    // Promote the external name; both route, nothing restarted or redirected.
    let (s, b) = h.primary_as(&creator, "shop", "shop.external.org").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["hostname"], "shop.external.org");
    assert_routes(&h, generated).await;
    assert_routes(&h, "shop.external.org").await;
    // The generated name and any name in the base range cannot be made primary by a scope key.
    for host in [generated, "example.test", "x.example.test"] {
        let (s, b) = h.primary_as(&creator, "shop", host).await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::FORBIDDEN, "forbidden_scope"),
            "{host}: {b}"
        );
    }
    // Removing the primary external name resets primary to the generated name, atomically.
    let (s, b) = h.remove_as(&creator, "shop", "shop.external.org").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["hostname"], generated);
    assert_eq!(names(&b), [(generated.into(), "generated".into(), true)]);
    assert_routes(&h, generated).await;
    assert_unknown(&h, "shop.external.org").await;
    // The generated name can never be deleted by a scoped caller.
    let (s, b) = h.remove_as(&creator, "shop", generated).await;
    assert_eq!((s, code(&b)), (StatusCode::FORBIDDEN, "forbidden_scope"));
    assert_routes(&h, generated).await;

    // An existing alias inside the base range (another app's, or a host-added name) is
    // off-limits to scoped callers; the host key keeps every right, including the
    // existing refusal to remove a primary.
    let (s, b) = h.add_as(&creator, "shop", "shared.example.test").await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::FORBIDDEN, "forbidden_scope"),
        "{b}"
    );
    let (s, b) = h.add_as(BOOTSTRAP, "shop", "shared.example.test").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = h.remove_as(&creator, "shop", "shared.example.test").await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::FORBIDDEN, "forbidden_scope"),
        "{b}"
    );
    let (s, b) = h.primary_as(&creator, "shop", "shared.example.test").await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::FORBIDDEN, "forbidden_scope"),
        "{b}"
    );
    let (s, b) = h.add_as(&creator, "shop", "inside.example.test").await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::FORBIDDEN, "forbidden_scope"),
        "another app's alias in the base range is refused too: {b}"
    );
    let (s, _) = h.remove_as(BOOTSTRAP, "shop", "shared.example.test").await;
    assert_eq!(s, StatusCode::OK, "host keeps the right");
    // The host can still add a base-range name and remove the primary after resetting it.
    let (s, b) = h.add_as(BOOTSTRAP, "shop", "hostsown.example.test").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = h
        .primary_as(BOOTSTRAP, "shop", "hostsown.example.test")
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = h
        .remove_as(BOOTSTRAP, "shop", "hostsown.example.test")
        .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::CONFLICT, "hostname_primary"),
        "host still resets a primary first: {b}"
    );

    // An app key without Deploy on the app (Upload Releases only) is refused everywhere.
    let upload_only = h
        .scoped_key(json!({"type": "apps", "apps": [
            {"app": "shop", "permissions": {"upload_releases": true, "deploy": false}}]}))
        .await;
    let (s, b) = h.add_as(&upload_only, "shop", "ext.example.org").await;
    assert_eq!((s, code(&b)), (StatusCode::FORBIDDEN, "forbidden_scope"));
    let (s, b) = h.primary_as(&upload_only, "shop", generated).await;
    assert_eq!((s, code(&b)), (StatusCode::FORBIDDEN, "forbidden_scope"));
    let (s, b) = h
        .remove_as(&upload_only, "shop", "hostsown.example.test")
        .await;
    assert_eq!((s, code(&b)), (StatusCode::FORBIDDEN, "forbidden_scope"));

    // A Deploy key scoped to another app cannot reach shop at all; its own app is fine.
    let other = h.app_key("other").await;
    for (s, b) in [
        h.add_as(&other, "shop", "ext.example.org").await,
        h.primary_as(&other, "shop", generated).await,
        h.remove_as(&other, "shop", "hostsown.example.test").await,
    ] {
        assert_eq!(
            (s, code(&b)),
            (StatusCode::NOT_FOUND, "app_not_found"),
            "{b}"
        );
    }
    let (s, b) = h.add_as(&other, "other", "outside.example.org").await;
    assert_eq!(s, StatusCode::OK, "its own app is fine: {b}");
    let (s, b) = h.remove_as(&other, "other", "inside.example.test").await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::FORBIDDEN, "forbidden_scope"),
        "its own app, but a base-range name: {b}"
    );
}
