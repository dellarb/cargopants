//! Phase 4 API and lifecycle tests without PocketBase: the egress and memory settings
//! (D35, D37), the scheduled-job wake plan and its eviction/idle protection (D36), and the
//! reactive memory and storage terminations (D37). Workers here are `sleep` processes; the
//! real launcher, broker and PocketBase hook run in the container e2e group `phase4`.

mod common;
use axum::http::StatusCode;
use common::*;
use platform_gateway::{cron, platform::*};
use serde_json::{Value, json};
use std::{
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};

fn code(b: &Value) -> &str {
    b["error"]["code"]
        .as_str()
        .unwrap_or_else(|| panic!("not an error body: {b}"))
}

async fn set_var(
    h: &Harness,
    key: &str,
    app: &str,
    name: &str,
    value: Value,
) -> (StatusCode, Value) {
    let url = format!("/api/v1/apps/{app}/variables");
    h.send(
        "PATCH",
        "/api/v1/apps/{id}/variables",
        &url,
        key,
        json!({"variables": {name: value}}),
    )
    .await
}

async fn variable(h: &Harness, app: &str, name: &str) -> Value {
    let (_, b) = h
        .get(
            "/api/v1/apps/{id}/variables",
            &format!("/api/v1/apps/{app}/variables"),
            Some(BOOTSTRAP),
        )
        .await;
    b["variables"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["name"] == name)
        .unwrap()["value"]
        .clone()
}

/// A deployed on-demand app whose worker is a `sleep` process.
async fn seed_running(h: &Harness, id: &str) -> Arc<AppRuntime> {
    seed_running_broker(h, id, None).await
}

async fn seed_running_broker(
    h: &Harness,
    id: &str,
    broker: Option<platform_gateway::egress::BrokerHandle>,
) -> Arc<AppRuntime> {
    h.create_app_with_base(id).await;
    let a = id.to_string();
    h.p.db.with(move |c| {
        c.execute(
            "UPDATE apps SET lifecycle='deployed', active_version='1', health='ok' WHERE id=?1",
            rusqlite::params![a],
        )
        .unwrap()
    });
    h.p.reload_routes().await.unwrap();
    let rt = h.p.existing_runtime(id).unwrap();
    *rt.worker.lock().await = Some(Worker {
        generation: rt.generation.fetch_add(1, Ordering::Relaxed) + 1,
        started: Instant::now(),
        version: "1".into(),
        tmp: h.p.app_dir(id).join("tmp").join("worker"),
        memory_limit: None,
        broker,
        child: tokio::process::Command::new("sleep")
            .arg("60")
            .kill_on_drop(true)
            .spawn()
            .unwrap(),
        tail: Default::default(),
        capacity: h.p.capacity.try_acquire().expect("a free slot"),
    });
    rt.state.store(RT_RUNNING, Ordering::Release);
    *rt.started.lock().unwrap() = Some(Instant::now());
    *rt.last.lock().unwrap() = Instant::now() - Duration::from_secs(120);
    rt
}

fn discovery(version: &str, jobs: &[(&str, &str)], status: cron::Status) -> cron::Discovery {
    cron::Discovery {
        version: version.into(),
        jobs: jobs
            .iter()
            .map(|(id, e)| cron::Job {
                id: (*id).into(),
                expression: (*e).into(),
            })
            .collect(),
        status,
    }
}

async fn events(h: &Harness, app: &str) -> Vec<String> {
    let (_, b) = h
        .get(
            "/api/v1/apps/{id}/logs",
            &format!("/api/v1/apps/{app}/logs?source=lifecycle"),
            Some(BOOTSTRAP),
        )
        .await;
    b["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["fields"]["event"].as_str().map(String::from))
        .collect()
}

#[tokio::test]
async fn egress_and_memory_settings_default_off_validate_and_are_host_only() {
    let h = Harness::new().await;
    h.create_app_with_base("notes").await;
    assert_eq!(variable(&h, "notes", "PLATFORM_EGRESS").await, "off");
    assert_eq!(
        variable(&h, "notes", "PLATFORM_MEMORY_LIMIT").await,
        "unlimited"
    );
    let akey = h.app_key("notes").await;
    for name in ["PLATFORM_EGRESS", "PLATFORM_MEMORY_LIMIT"] {
        let (s, b) = set_var(&h, &akey, "notes", name, json!({"value": "on"})).await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::FORBIDDEN, "reserved_variable"),
            "{name}"
        );
    }
    for (name, bad) in [
        ("PLATFORM_EGRESS", "yes"),
        ("PLATFORM_EGRESS", "ON"),
        ("PLATFORM_EGRESS", ""),
        ("PLATFORM_MEMORY_LIMIT", "67108863"),
        ("PLATFORM_MEMORY_LIMIT", "+67108864"),
        ("PLATFORM_MEMORY_LIMIT", "1099511627777"),
        ("PLATFORM_MEMORY_LIMIT", "64MiB"),
    ] {
        let (s, b) = set_var(&h, BOOTSTRAP, "notes", name, json!({"value": bad})).await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::UNPROCESSABLE_ENTITY, "validation_failed"),
            "{name}={bad}"
        );
    }
    let (s, b) = set_var(
        &h,
        BOOTSTRAP,
        "notes",
        "PLATFORM_EGRESS",
        json!({"value": "on", "secret": true}),
    )
    .await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::UNPROCESSABLE_ENTITY, "validation_failed")
    );
    for (name, good) in [
        ("PLATFORM_EGRESS", "on"),
        ("PLATFORM_MEMORY_LIMIT", "67108864"),
    ] {
        let (s, b) = set_var(&h, BOOTSTRAP, "notes", name, json!({"value": good})).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        // A dormant app stays dormant even though these are worker settings.
        assert_eq!(b["restart"]["outcome"], "dormant", "{name}");
        assert_eq!(variable(&h, "notes", name).await, good);
    }
    let (_, b) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/notes", Some(BOOTSTRAP))
        .await;
    assert_eq!(b["resources"]["memory_limit_bytes"], 67108864);
    // Deleting resets to the default.
    for (name, default) in [
        ("PLATFORM_EGRESS", "off"),
        ("PLATFORM_MEMORY_LIMIT", "unlimited"),
    ] {
        let (s, _) = set_var(&h, BOOTSTRAP, "notes", name, Value::Null).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(variable(&h, "notes", name).await, default);
    }
    // The capability matrix is served with honest modes.
    let (_, b) = h
        .get(
            "/api/v1/host/status",
            "/api/v1/host/status",
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(b["capabilities"]["egress"]["mode"], "public-only");
    assert_eq!(b["capabilities"]["cron_wake"]["mode"], "supported");
    assert_eq!(b["capabilities"]["resource_limits"]["mode"], "reactive");
}

#[tokio::test]
async fn a_due_job_holds_the_worker_against_idle_stop_and_eviction() {
    let h = Harness::new().await;
    let rt = seed_running(&h, "jobs").await;
    let (s, _) = set_var(
        &h,
        BOOTSTRAP,
        "jobs",
        "PLATFORM_IDLE_TIMEOUT",
        json!({"value": "1"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    // Every minute is due, so the app is always inside a wake window.
    h.p.record_cron(
        "jobs",
        &rt,
        discovery("1", &[("tick", "* * * * *")], cron::Status::Scheduled),
    )
    .await;
    h.p.reconcile_once().await;
    assert!(rt.scheduled.load(Ordering::Acquire));
    assert_eq!(
        rt.runtime_name(),
        "running",
        "idle for 120 s with a 1 s timeout, but a job is due"
    );
    h.create_app_with_base("requester").await;
    h.p.reload_routes().await.unwrap();
    let requester = h.p.existing_runtime("requester").unwrap();
    h.p.capacity.max.store(1, Ordering::SeqCst);
    assert!(
        h.p.evict_idle(&requester).await.is_none(),
        "a scheduled app is never evicted"
    );
    // A schedule of another release does not count: the idle worker is stopped.
    h.p.record_cron(
        "jobs",
        &rt,
        discovery("0.9", &[("tick", "* * * * *")], cron::Status::Scheduled),
    )
    .await;
    h.p.reconcile_once().await;
    assert!(!rt.scheduled.load(Ordering::Acquire));
    assert_eq!(rt.runtime_name(), "stopped");
    // The schedule is durable.
    let stored = h.p.db.with(|c| platform_gateway::db::all_cron(c).unwrap());
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].1.version, "0.9");
}

#[tokio::test]
async fn a_wake_that_cannot_start_is_reported_once_and_cools_down() {
    let h = Harness::new().await;
    let rt = seed_running(&h, "jobs").await;
    rt.worker.lock().await.take();
    rt.state.store(RT_STOPPED, Ordering::Release);
    h.p.record_cron(
        "jobs",
        &rt,
        discovery("1", &[("tick", "* * * * *")], cron::Status::Scheduled),
    )
    .await;
    // There is no launcher in this harness: the wake is attempted and fails.
    h.p.reconcile_once().await;
    h.p.reconcile_once().await;
    let ev = events(&h, "jobs").await;
    assert_eq!(
        ev.iter().filter(|e| *e == "app.cron_wake_failed").count(),
        1,
        "{ev:?}"
    );
    assert!(ev.contains(&"app.start_failed".to_string()), "{ev:?}");
    assert!(
        rt.cooldown.lock().unwrap().remaining().is_some(),
        "the D30 cooldown applies to wakes"
    );
}

#[tokio::test]
async fn next_wake_is_reported_and_the_fallback_keeps_the_app_up() {
    let h = Harness::new().await;
    let rt = seed_running(&h, "jobs").await;
    let (_, b) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/jobs", Some(BOOTSTRAP))
        .await;
    assert_eq!(b["resources"]["scheduled_jobs"]["status"], "unknown");
    assert_eq!(b["resources"]["next_wake_at"], Value::Null);
    h.p.record_cron(
        "jobs",
        &rt,
        discovery("1", &[("nightly", "0 3 * * *")], cron::Status::Scheduled),
    )
    .await;
    let (_, b) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/jobs", Some(BOOTSTRAP))
        .await;
    let r = &b["resources"];
    assert_eq!(r["scheduled_jobs"]["status"], "scheduled");
    assert_eq!(r["scheduled_jobs"]["jobs"][0]["id"], "nightly");
    let wake = r["next_wake_at"].as_str().expect("a planned wake");
    assert!(
        wake.ends_with("T02:59:30Z"),
        "30 s before 03:00 UTC: {wake}"
    );
    h.p.record_cron(
        "jobs",
        &rt,
        discovery(
            "1",
            &[("nightly", "0 3 * * *")],
            cron::Status::Fallback("registered later".into()),
        ),
    )
    .await;
    let (_, b) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/jobs", Some(BOOTSTRAP))
        .await;
    assert_eq!(
        b["resources"]["scheduled_jobs"]["status"],
        "always-on-fallback"
    );
    assert_eq!(b["resources"]["next_wake_at"], Value::Null);
    h.p.reconcile_once().await;
    assert!(
        rt.scheduled.load(Ordering::Acquire),
        "kept up like always-on"
    );
    assert_eq!(rt.runtime_name(), "running");
}

#[tokio::test]
async fn memory_and_storage_breaches_terminate_a_running_worker_behind_the_cooldown() {
    let h = Harness::new().await;
    let rt = seed_running(&h, "hungry").await;
    // Below the API minimum on purpose: a `sleep` process has a few MiB of RSS.
    h.p.db.with(|c| {
        c.execute(
            "INSERT INTO app_variables (app_id, name, value, secret, updated_at) VALUES ('hungry', 'PLATFORM_MEMORY_LIMIT', '4096', 0, '2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap()
    });
    h.p.reload_routes().await.unwrap();
    h.p.sample_resources(0).await;
    assert!(rt.worker.lock().await.is_none(), "terminated");
    assert_eq!(rt.runtime_name(), "stopped");
    assert!(rt.cooldown.lock().unwrap().remaining().is_some());
    let ev = events(&h, "hungry").await;
    assert!(
        ev.contains(&"app.resource_limit_exceeded".to_string()),
        "{ev:?}"
    );
    assert!(ev.contains(&"app.cooldown_started".to_string()), "{ev:?}");
    // A dormant app over its storage allowance is only flagged; a running one is stopped.
    let rt = seed_running(&h, "full").await;
    let (s, _) = set_var(
        &h,
        BOOTSTRAP,
        "full",
        "PLATFORM_STORAGE_ALLOWANCE",
        json!({"value": "1048576"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    std::fs::write(
        h.p.app_dir("full").join("pb_data").join("big"),
        vec![0u8; 2 << 20],
    )
    .unwrap();
    // Storage is sampled on staggered ticks: (tick + id length) divisible by 4.
    h.p.sample_resources(0).await;
    assert!(rt.worker.lock().await.is_none(), "terminated for storage");
    let ev = events(&h, "full").await;
    assert!(
        ev.contains(&"app.resource_limit_exceeded".to_string()),
        "{ev:?}"
    );
    assert!(rt.cooldown.lock().unwrap().remaining().is_some());
}

#[tokio::test]
async fn display_and_upload_refreshes_do_not_defer_storage_enforcement() {
    let h = Harness::new().await;
    let rt = seed_running(&h, "full").await;
    let (s, _) = set_var(
        &h,
        BOOTSTRAP,
        "full",
        "PLATFORM_STORAGE_ALLOWANCE",
        json!({"value": "1048576"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    std::fs::write(
        h.p.app_dir("full").join("pb_data").join("big"),
        vec![0u8; 2 << 20],
    )
    .unwrap();
    // Display refresh (GET one app): live storage is reported and the app is
    // flagged, but nothing is terminated and enforcement is not re-armed.
    let (s, b) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/full", Some(BOOTSTRAP))
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["resources"]["storage_over_allowance"], true, "{b}");
    assert!(
        b["resources"]["storage_bytes"]["data"].as_u64().unwrap() >= (2 << 20),
        "{b}"
    );
    assert!(
        rt.worker.lock().await.is_some(),
        "display refresh must not terminate"
    );
    // Upload preflight: refused over the allowance, and also only an
    // observation -- it must not re-arm enforcement either.
    assert!(h.p.check_allowance("full", 1).await.is_err());
    assert!(rt.worker.lock().await.is_some());
    // The sampler is still due on its independent timer (tick 0 staggers
    // "full", length 4): the running worker is terminated behind the cooldown.
    h.p.sample_resources(0).await;
    assert!(
        rt.worker.lock().await.is_none(),
        "enforcement must not be deferred by display/upload refreshes"
    );
    assert_eq!(rt.runtime_name(), "stopped");
    assert!(rt.cooldown.lock().unwrap().remaining().is_some());
    let ev = events(&h, "full").await;
    assert!(
        ev.contains(&"app.resource_limit_exceeded".to_string()),
        "{ev:?}"
    );
    // A dormant app over its allowance is only flagged: no termination, no
    // cooldown, so its owner can still wake it to clean up. (Length 8 also
    // staggers on tick 0.)
    h.create_app_with_base("idlefull").await;
    let (s, _) = set_var(
        &h,
        BOOTSTRAP,
        "idlefull",
        "PLATFORM_STORAGE_ALLOWANCE",
        json!({"value": "1048576"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    std::fs::write(
        h.p.app_dir("idlefull").join("pb_data").join("big"),
        vec![0u8; 2 << 20],
    )
    .unwrap();
    let idle_rt = h.p.existing_runtime("idlefull").unwrap();
    let (_, b) = h
        .get(
            "/api/v1/apps/{id}",
            "/api/v1/apps/idlefull",
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(b["resources"]["storage_over_allowance"], true, "{b}");
    h.p.sample_resources(0).await;
    assert!(
        idle_rt.cooldown.lock().unwrap().remaining().is_none(),
        "dormant app must not be put in cooldown"
    );
    let (_, b) = h
        .get(
            "/api/v1/apps/{id}",
            "/api/v1/apps/idlefull",
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(b["resources"]["storage_over_allowance"], true, "{b}");
    let ev = events(&h, "idlefull").await;
    assert!(
        ev.contains(&"app.storage_allowance_exceeded".to_string()),
        "{ev:?}"
    );
    assert!(
        !ev.contains(&"app.resource_limit_exceeded".to_string()),
        "{ev:?}"
    );
}

#[tokio::test]
async fn a_broker_exit_after_readiness_degrades_health_without_restarting() {
    use platform_gateway::egress::spawn_broker;
    use std::{os::unix::net::UnixStream, time::Instant};
    let h = Harness::new().await;
    // Healthy synthetic broker: a socketpair stands in for the seccomp listener.
    let (listener, _peer) = UnixStream::pair().unwrap();
    let healthy = spawn_broker(
        "brokerok".into(),
        listener.into(),
        Arc::new(Vec::new()),
        Box::new(|_, _| {}),
    )
    .unwrap();
    healthy.wait_ready(Duration::from_secs(2)).unwrap();
    seed_running_broker(&h, "brokerok", Some(healthy)).await;
    h.p.reconcile_once().await;
    let (_, b) = h
        .get(
            "/api/v1/apps/{id}",
            "/api/v1/apps/brokerok",
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(b["state"]["health"], "ok", "{b}");

    // The broker thread exits after readiness (its listener is gone): the app is
    // served as degraded, the worker is kept, and the exit is logged once.
    let (listener, peer) = UnixStream::pair().unwrap();
    let handle = spawn_broker(
        "brokerdead".into(),
        listener.into(),
        Arc::new(Vec::new()),
        Box::new(|_, _| {}),
    )
    .unwrap();
    handle.wait_ready(Duration::from_secs(2)).unwrap();
    let rt = seed_running_broker(&h, "brokerdead", Some(handle.clone())).await;
    let generation = rt.worker.lock().await.as_ref().unwrap().generation;
    drop(peer);
    let deadline = Instant::now() + Duration::from_secs(3);
    while handle.failure_reason().is_none() {
        assert!(Instant::now() < deadline, "broker thread did not exit");
        std::thread::sleep(Duration::from_millis(5));
    }
    h.p.reconcile_once().await;
    h.p.reconcile_once().await;
    let w = rt.worker.lock().await;
    let w = w.as_ref().expect("worker kept, not restarted");
    assert_eq!(w.generation, generation);
    assert_eq!(rt.runtime_name(), "running");
    let (_, b) = h
        .get(
            "/api/v1/apps/{id}",
            "/api/v1/apps/brokerdead",
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(b["state"]["health"], "degraded", "{b}");
    assert_eq!(b["state"]["runtime"], "running", "{b}");
    let ev = events(&h, "brokerdead").await;
    assert_eq!(
        ev.iter()
            .filter(|e| *e == "app.egress_broker_failed")
            .count(),
        1,
        "{ev:?}"
    );
    assert!(
        !ev.contains(&"app.start_failed".to_string()),
        "no restart, no cooldown start failure: {ev:?}"
    );
    assert!(rt.cooldown.lock().unwrap().remaining().is_none());
}

impl Harness {
    async fn create_app_with_base(&self, id: &str) {
        self.set_base_domain("apps.test").await;
        self.create_app(id).await;
    }
}
