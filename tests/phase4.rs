//! API and lifecycle tests without PocketBase: the egress and memory settings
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
        sockets: tokio::sync::watch::channel(()).0,
        generation: rt.generation.fetch_add(1, Ordering::Relaxed) + 1,
        custom: false,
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
        egress: true,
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

/// One app's lifecycle entries (newest first), as served by the logs API.
async fn lifecycle_entries(h: &Harness, app: &str) -> Vec<Value> {
    let (_, b) = h
        .get(
            "/api/v1/apps/{id}/logs",
            &format!("/api/v1/apps/{app}/logs?source=lifecycle"),
            Some(BOOTSTRAP),
        )
        .await;
    b["entries"].as_array().unwrap().clone()
}

fn entries_named<'a>(entries: &'a [Value], event: &str) -> Vec<&'a Value> {
    entries
        .iter()
        .filter(|e| e["fields"]["event"] == event)
        .collect()
}

/// A deployed app with no release directory, so every start attempt fails at
/// launch — the reason on the failure is the initiator under test (D55).
async fn deployed_without_release(h: &Harness, id: &str) -> Arc<AppRuntime> {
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
    h.p.existing_runtime(id).unwrap()
}

#[tokio::test]
async fn cron_initiated_starts_and_the_scheduled_close_name_their_reason() {
    // D55/D36: with scheduled sleep off a kept-awake start is `cron_keep_awake`;
    // with it on a wake-window start is `cron_wake`; and a schedule-started
    // worker closes as `scheduled` (window ended, nothing running — no claim
    // that a specific job finished).
    let h = Harness::new().await;
    let awake = deployed_without_release(&h, "awake").await;
    awake.cron.lock().unwrap().discovery = Some(discovery(
        "1",
        &[("job", "* * * * *")],
        cron::Status::Scheduled,
    ));
    h.p.reconcile_once().await;
    let entries = lifecycle_entries(&h, "awake").await;
    let failed = entries_named(&entries, "app.start_failed");
    assert_eq!(failed.len(), 1, "{entries:?}");
    assert_eq!(
        failed[0]["fields"]["reason"], "cron_keep_awake",
        "{}",
        failed[0]
    );
    assert!(
        !entries_named(&entries, "app.cron_wake_failed").is_empty(),
        "{entries:?}"
    );

    // Sleep on: preseed the tracked due minute to now so the wake window is
    // open at this reconcile pass, whatever the wall-clock phase.
    let (s, _) = set_host_settings(&h, json!({"scheduled_jobs_may_sleep": true})).await;
    assert_eq!(s, StatusCode::OK);
    let woken = deployed_without_release(&h, "woken").await;
    {
        let mut c = woken.cron.lock().unwrap();
        c.discovery = Some(discovery(
            "1",
            &[("job", "* * * * *")],
            cron::Status::Scheduled,
        ));
        c.due = Some(time::OffsetDateTime::now_utc());
    }
    h.p.reconcile_once().await;
    let entries = lifecycle_entries(&h, "woken").await;
    let failed = entries_named(&entries, "app.start_failed");
    assert_eq!(failed.len(), 1, "{entries:?}");
    assert_eq!(failed[0]["fields"]["reason"], "cron_wake", "{}", failed[0]);
    assert!(
        failed[0]["message"]
            .as_str()
            .unwrap()
            .contains("(cron_wake)"),
        "{}",
        failed[0]["message"]
    );

    // The scheduled close: a running worker started for a due minute whose
    // window ended long ago, with a (rare) schedule that plans no new window
    // and nothing running, stops as `scheduled` — not on the idle timeout.
    let closer = seed_running(&h, "closer").await;
    {
        let mut c = closer.cron.lock().unwrap();
        c.discovery = Some(discovery(
            "1",
            &[("yearly", "0 0 1 1 *")],
            cron::Status::Scheduled,
        ));
        c.due = None;
        c.window_start = Some(time::OffsetDateTime::now_utc() - time::Duration::seconds(120));
        c.running = 0;
    }
    h.p.reconcile_once().await;
    assert_eq!(closer.runtime_name(), "stopped");
    assert!(closer.worker.lock().await.is_none());
    let entries = lifecycle_entries(&h, "closer").await;
    let stopped = entries_named(&entries, "app.worker_stopped");
    assert_eq!(stopped.len(), 1, "{entries:?}");
    assert_eq!(
        stopped[0]["fields"]["reason"], "scheduled",
        "{}",
        stopped[0]
    );
    assert_eq!(stopped[0]["message"], "worker stopped (scheduled)");
}

#[tokio::test]
async fn egress_and_memory_settings_default_off_validate_and_are_host_only() {
    let h = Harness::new().await;
    h.create_app_with_base("notes").await;
    assert_eq!(variable(&h, "notes", "PLATFORM_EGRESS").await, "off");
    // D66: LAN egress is a separate opt-in and defaults off, so an app without explicit
    // configuration keeps exactly the public-only behaviour it had.
    assert_eq!(variable(&h, "notes", "PLATFORM_LAN_EGRESS").await, "off");
    assert_eq!(
        variable(&h, "notes", "PLATFORM_MEMORY_LIMIT").await,
        "unlimited"
    );
    let akey = h.app_key("notes").await;
    for name in [
        "PLATFORM_EGRESS",
        "PLATFORM_LAN_EGRESS",
        "PLATFORM_MEMORY_LIMIT",
    ] {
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
        ("PLATFORM_LAN_EGRESS", "yes"),
        ("PLATFORM_LAN_EGRESS", "ON"),
        ("PLATFORM_LAN_EGRESS", ""),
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
        ("PLATFORM_LAN_EGRESS", "on"),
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
        ("PLATFORM_LAN_EGRESS", "off"),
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
    // D66: the LAN extension is reported separately and honestly.
    assert_eq!(
        b["capabilities"]["lan_egress"]["mode"], "opt-in-per-app",
        "{b}"
    );
    // Default: scheduled sleep is off in the host settings, so the capability
    // is the kept-awake policy, not a wake plan (D36).
    assert_eq!(b["capabilities"]["cron_wake"]["mode"], "kept-awake");
    assert_eq!(b["capabilities"]["resource_limits"]["mode"], "reactive");
}

/// D66: LAN egress is an independent per-app opt-in that only widens an existing
/// egress permission. This harness has no sandboxed worker, so the destination
/// matrix is proven by the broker's own tests (`src/egress.rs`) and the phase4 e2e
/// group; here the settings surface is pinned: per app, host only, subordinate.
#[tokio::test]
async fn lan_egress_is_per_app_opt_in_and_never_enables_egress_itself() {
    let h = Harness::new().await;
    h.create_app_with_base("lan").await;
    h.create_app_with_base("plain").await;
    assert_eq!(variable(&h, "lan", "PLATFORM_LAN_EGRESS").await, "off");
    // Granting LAN access to one app changes nothing for the other.
    let (s, b) = set_var(
        &h,
        BOOTSTRAP,
        "lan",
        "PLATFORM_LAN_EGRESS",
        json!({"value": "on"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["restart"]["outcome"], "dormant", "{b}");
    assert_eq!(variable(&h, "lan", "PLATFORM_LAN_EGRESS").await, "on");
    assert_eq!(variable(&h, "plain", "PLATFORM_LAN_EGRESS").await, "off");
    // The grant does not turn egress on: the pair still allows nothing.
    assert_eq!(variable(&h, "lan", "PLATFORM_EGRESS").await, "off");
    // An app key cannot grant itself LAN access (the setting is host-only).
    let akey = h.app_key("lan").await;
    for name in ["PLATFORM_LAN_EGRESS", "PLATFORM_EGRESS"] {
        let (s, b) = set_var(&h, &akey, "lan", name, json!({"value": "on"})).await;
        assert_eq!(
            (s, code(&b)),
            (StatusCode::FORBIDDEN, "reserved_variable"),
            "{name}"
        );
    }
    // It is a worker setting: granting or revoking it next to a running worker restarts
    // it once, which drops established connections before the new policy applies.
    let (s, b) = set_var(
        &h,
        BOOTSTRAP,
        "lan",
        "PLATFORM_EGRESS",
        json!({"value": "on"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["restart"]["outcome"], "dormant", "{b}");
    let (s, b) = set_var(
        &h,
        BOOTSTRAP,
        "lan",
        "PLATFORM_LAN_EGRESS",
        json!({"value": "off"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(variable(&h, "lan", "PLATFORM_LAN_EGRESS").await, "off");
    // Revoking ordinary egress alone overrides a stored LAN grant (the matrix row
    // `off`/`on` -> no egress): the broker never consults LAN without egress.
    let (s, _) = set_var(
        &h,
        BOOTSTRAP,
        "lan",
        "PLATFORM_LAN_EGRESS",
        json!({"value": "on"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = set_var(
        &h,
        BOOTSTRAP,
        "lan",
        "PLATFORM_EGRESS",
        json!({"value": "off"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(variable(&h, "lan", "PLATFORM_LAN_EGRESS").await, "on");
    assert_eq!(variable(&h, "lan", "PLATFORM_EGRESS").await, "off");
}

/// The opt-in branch, enabled through the host setting `scheduled_jobs_may_sleep`
/// (D36/D21). No test in this harness may rely on the wall-clock phase of a due
/// minute: plans are judged at fixed instants through `cron_plan(route, now)`, and
/// a running job is the hook's `run-*` marker file, exactly as in production.
async fn sleep_allowed_harness() -> Harness {
    let h = Harness::new().await;
    let (s, _) = set_host_settings(&h, json!({"scheduled_jobs_may_sleep": true})).await;
    assert_eq!(s, StatusCode::OK);
    h
}

/// PATCH the host settings as the host key, then reload routes, exactly as the
/// endpoint does, so the live flag mirrors the stored value.
async fn set_host_settings(h: &Harness, body: Value) -> (StatusCode, Value) {
    h.send(
        "PATCH",
        "/api/v1/host/settings",
        "/api/v1/host/settings",
        BOOTSTRAP,
        body,
    )
    .await
}

fn at(s: &str) -> time::OffsetDateTime {
    time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).unwrap()
}

fn route_of(h: &Harness, id: &str) -> Arc<AppRoute> {
    h.p.route_snapshot()
        .values()
        .find(|r| r.id == id)
        .unwrap()
        .clone()
}

#[tokio::test]
async fn a_known_schedule_is_kept_awake_by_default_and_unscheduled_apps_sleep() {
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
    // A nightly job, nowhere near due at any plausible test time: with
    // scheduled sleep off the app is kept awake anyway, so PocketBase can run
    // the job.
    h.p.record_cron(
        "jobs",
        &rt,
        discovery("1", &[("nightly", "0 3 * * *")], cron::Status::Scheduled),
    )
    .await;
    h.p.reconcile_once().await;
    assert!(rt.scheduled.load(Ordering::Acquire));
    assert_eq!(
        rt.runtime_name(),
        "running",
        "idle for 120 s with a 1 s timeout, but a known schedule keeps it awake"
    );
    // The stored mode is unchanged; the effective state says kept awake.
    let (_, b) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/jobs", Some(BOOTSTRAP))
        .await;
    assert_eq!(b["state"]["mode"], "on-demand", "{b}");
    assert_eq!(b["state"]["runtime"], "running", "{b}");
    assert_eq!(
        b["resources"]["scheduled_jobs"]["status"], "scheduled",
        "{b}"
    );
    assert!(
        b["resources"]["scheduled_jobs"]["reason"]
            .as_str()
            .unwrap_or_default()
            .contains("sleep is off"),
        "{b}"
    );
    assert_eq!(b["resources"]["next_wake_at"], Value::Null, "{b}");
    assert_eq!(variable(&h, "jobs", "PLATFORM_MODE").await, "on-demand");
    // Kept awake means never evicted for a slot, like the fallback.
    h.create_app_with_base("requester").await;
    h.p.reload_routes().await.unwrap();
    let requester = h.p.existing_runtime("requester").unwrap();
    h.p.capacity.max.store(1, Ordering::SeqCst);
    assert!(
        h.p.evict_idle(&requester).await.is_none(),
        "a kept-awake scheduled app is never evicted"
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
async fn a_schedule_started_worker_closes_at_the_end_of_its_window_not_the_idle_timeout() {
    // D36: a worker the wake window started stops at the end of that window
    // (due + hold) even though the idle timeout has not elapsed; a worker a
    // request reached keeps the ordinary idle timeout, and a job still running
    // holds the worker past the window. Instants are fixed; the worker's
    // activity is the 120 s-old `last` stamp `seed_running` leaves.
    let h = sleep_allowed_harness().await;
    let rt = seed_running(&h, "jobs").await;
    let (s, _) = set_var(
        &h,
        BOOTSTRAP,
        "jobs",
        "PLATFORM_IDLE_TIMEOUT",
        json!({"value": "300"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    h.p.record_cron(
        "jobs",
        &rt,
        discovery("1", &[("tick", "* * * * *")], cron::Status::Scheduled),
    )
    .await;
    let route = route_of(&h, "jobs");
    // Not a schedule start yet: the idle timeout governs, and it has not elapsed.
    let now = time::OffsetDateTime::now_utc();
    assert!(h.p.schedule_started_worker_may_close(&route, now).is_none());
    // The wake start at 04:29:31 records the due minute it is starting for.
    let due = at("2026-12-11T04:30:00Z");
    rt.cron.lock().unwrap().window_start = Some(due);
    // Inside the window nothing closes it on the schedule's strength...
    assert!(
        h.p.schedule_started_worker_may_close(&route, at("2026-12-11T04:30:19Z"))
            .is_none()
    );
    // ...and the plan still reports the window open, so idle stop and eviction
    // both leave it alone.
    assert_eq!(
        h.p.cron_plan(&route, at("2026-12-11T04:30:19Z")).0,
        Some(due)
    );
    assert!(h.p.cron_protected(&route, at("2026-12-11T04:30:19Z")));
    // A job still running holds it past the window.
    rt.cron.lock().unwrap().running = 1;
    assert!(
        h.p.schedule_started_worker_may_close(&route, at("2026-12-11T04:31:00Z"))
            .is_none(),
        "a running job keeps the worker up"
    );
    assert!(h.p.cron_protected(&route, at("2026-12-11T04:31:00Z")));
    // Window ended and no job running: it may close at once, long before the
    // 300 s idle timeout.
    rt.cron.lock().unwrap().running = 0;
    assert_eq!(
        h.p.schedule_started_worker_may_close(&route, at("2026-12-11T04:30:21Z")),
        Some(due)
    );
    assert!(!h.p.cron_protected(&route, at("2026-12-11T04:30:21Z")));
    // A request wakes the app, so the worker stops being a schedule start and
    // the idle timeout governs again: 120 s of activity is not 300 s.
    rt.cron.lock().unwrap().window_start = None;
    assert!(
        h.p.schedule_started_worker_may_close(&route, at("2026-12-11T04:30:21Z"))
            .is_none()
    );
    // With scheduled sleep off the worker is kept awake regardless, and the
    // plan reports no window at all.
    let (s, _) = set_host_settings(&h, json!({"scheduled_jobs_may_sleep": false})).await;
    assert_eq!(s, StatusCode::OK);
    rt.cron.lock().unwrap().window_start = Some(due);
    assert!(
        h.p.schedule_started_worker_may_close(&route, at("2026-12-11T04:30:21Z"))
            .is_none()
    );
    let (window, keep_awake, _) = h.p.cron_plan(&route, at("2026-12-11T04:30:21Z"));
    assert_eq!(window, None);
    assert!(keep_awake);
}

#[tokio::test]
async fn a_known_schedule_protects_against_eviction_before_the_next_reconcile_tick() {
    // The reported eviction bug: protection came only from the reconciler's
    // cached `scheduled` flag, so a worker whose known schedule had been
    // recorded since the last tick could be evicted as ordinary idle.
    // Eviction must judge the live policy (`cron_plan`) immediately.
    let h = Harness::new().await; // scheduled sleep off (the V1 default)
    let jobs = seed_running(&h, "jobs").await;
    let plain = seed_running(&h, "plain").await;
    // Unknown discovery is not pinned: `plain` stays an ordinary idle worker.
    h.p.record_cron(
        "plain",
        &plain,
        discovery("1", &[], cron::Status::Unknown("no report yet".into())),
    )
    .await;
    h.p.record_cron(
        "jobs",
        &jobs,
        discovery("1", &[("nightly", "0 3 * * *")], cron::Status::Scheduled),
    )
    .await;
    // Precondition: no reconcile tick has run, so the cached flag is still
    // false for the known-scheduled app. This test must not call
    // `reconcile_once` before evicting.
    assert!(
        !jobs.scheduled.load(Ordering::Acquire),
        "precondition: the tick-cached flag has not been refreshed yet"
    );
    h.create_app_with_base("requester").await;
    h.p.reload_routes().await.unwrap();
    let requester = h.p.existing_runtime("requester").unwrap();
    h.p.capacity.max.store(1, Ordering::SeqCst);
    // Ordinary selection still works: the unknown-schedule idle worker is
    // eligible and is the one evicted, not the known-scheduled worker.
    let guard =
        h.p.evict_idle(&requester)
            .await
            .expect("an ordinary idle worker is eligible");
    assert_eq!(
        plain.runtime_name(),
        "stopped",
        "ordinary idle worker evicted"
    );
    assert!(plain.worker.lock().await.is_none());
    assert_eq!(
        jobs.runtime_name(),
        "running",
        "known schedule protects before a later tick"
    );
    assert!(jobs.worker.lock().await.is_some());
    drop(guard);
    // With no eligible worker left, eviction fails normally (the caller
    // answers 503 capacity; no queue, no forced eviction) and the
    // scheduled worker is untouched. Stored mode is never rewritten.
    assert!(
        h.p.evict_idle(&requester).await.is_none(),
        "no eligible worker: normal capacity handling"
    );
    assert_eq!(jobs.runtime_name(), "running");
    assert!(jobs.worker.lock().await.is_some());
    assert_eq!(variable(&h, "jobs", "PLATFORM_MODE").await, "on-demand");
}

#[tokio::test]
async fn apps_without_a_known_schedule_sleep_normally_by_default() {
    let h = Harness::new().await;
    // Reported no jobs: normal idle sleep despite the worker being up.
    let rt = seed_running(&h, "plain").await;
    let (s, _) = set_var(
        &h,
        BOOTSTRAP,
        "plain",
        "PLATFORM_IDLE_TIMEOUT",
        json!({"value": "1"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    h.p.record_cron("plain", &rt, discovery("1", &[], cron::Status::None))
        .await;
    h.p.reconcile_once().await;
    assert!(!rt.scheduled.load(Ordering::Acquire));
    assert_eq!(
        rt.runtime_name(),
        "stopped",
        "unscheduled apps retain sleep"
    );
    // Unknown discovery (no usable report) is not pinned either: such apps
    // are documented to use explicit always-on, not held awake indefinitely.
    let rt = seed_running(&h, "mystery").await;
    let (s, _) = set_var(
        &h,
        BOOTSTRAP,
        "mystery",
        "PLATFORM_IDLE_TIMEOUT",
        json!({"value": "1"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    h.p.record_cron(
        "mystery",
        &rt,
        discovery(
            "1",
            &[],
            cron::Status::Unknown("discovery is unavailable".into()),
        ),
    )
    .await;
    h.p.reconcile_once().await;
    assert!(!rt.scheduled.load(Ordering::Acquire));
    assert_eq!(rt.runtime_name(), "stopped", "unknown is not pinned");
}

#[tokio::test]
async fn a_due_job_holds_the_worker_against_idle_stop_and_eviction() {
    // Scheduled sleep on through the host setting. Timing is deterministic:
    // the wake window is judged at fixed instants, and the running job is a
    // marker file.
    let h = sleep_allowed_harness().await;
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
    h.p.record_cron(
        "jobs",
        &rt,
        discovery("1", &[("tick", "* * * * *")], cron::Status::Scheduled),
    )
    .await;
    let route = route_of(&h, "jobs");
    // 04:29:50 is inside [due-30s, due+20s] for the 04:30 due minute;
    // 04:29:25 is in the gap after the 04:29 hold ends (:20) and before the
    // next lead begins (:30). Fixed instants, never the wall clock.
    let (window, keep_awake, _) = h.p.cron_plan(&route, at("2026-12-11T04:29:50Z"));
    assert_eq!(window, Some(at("2026-12-11T04:30:00Z")));
    assert!(!keep_awake);
    let (window, keep_awake, _) = h.p.cron_plan(&route, at("2026-12-11T04:29:25Z"));
    assert_eq!(window, None);
    assert!(!keep_awake);
    // A running job (the hook's marker in the worker tmp) holds the worker
    // against the 1 s idle timeout and against eviction.
    let report_dir = rt
        .worker
        .lock()
        .await
        .as_ref()
        .unwrap()
        .tmp
        .join(cron::REPORT_DIR);
    std::fs::create_dir_all(&report_dir).unwrap();
    std::fs::write(report_dir.join("run-test"), "{}").unwrap();
    h.p.reconcile_once().await;
    assert!(rt.scheduled.load(Ordering::Acquire));
    assert_eq!(
        rt.runtime_name(),
        "running",
        "idle for 120 s with a 1 s timeout, but a job is running"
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
    std::fs::remove_file(report_dir.join("run-test")).unwrap();
    // The reconciler re-reads markers at most once a second; clear the
    // in-memory count it already observed so this step is timing-free.
    rt.cron.lock().unwrap().running = 0;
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
async fn a_kept_awake_start_that_cannot_start_is_reported_once_and_cools_down() {
    // Default (scheduled sleep off): the kept-awake start uses the ordinary
    // wake path, so a failure is logged once and the D30 cooldown applies.
    let h = Harness::new().await;
    let rt = seed_running(&h, "jobs").await;
    rt.worker.lock().await.take();
    rt.state.store(RT_STOPPED, Ordering::Release);
    h.p.record_cron(
        "jobs",
        &rt,
        discovery("1", &[("nightly", "0 3 * * *")], cron::Status::Scheduled),
    )
    .await;
    // There is no launcher in this harness: the start is attempted and fails.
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
        "the D30 cooldown applies to kept-awake starts"
    );
}

#[tokio::test]
async fn a_wake_that_cannot_start_is_reported_once_and_cools_down() {
    // Scheduled sleep on: same start/log/cooldown path. The timed
    // window is asserted at a fixed instant above; the reconcile trigger
    // here is the fallback, which is wanted at every instant, so the test
    // never depends on the wall-clock phase of a due minute.
    let h = sleep_allowed_harness().await;
    let rt = seed_running(&h, "jobs").await;
    rt.worker.lock().await.take();
    rt.state.store(RT_STOPPED, Ordering::Release);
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
    // Scheduled sleep on through the host setting: only here is a wake planned.
    let h = sleep_allowed_harness().await;
    let rt = seed_running(&h, "jobs").await;
    let (_, b) = h
        .get(
            "/api/v1/host/status",
            "/api/v1/host/status",
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(b["capabilities"]["cron_wake"]["mode"], "best-effort");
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
    assert_eq!(
        r["scheduled_jobs"]["reason"],
        Value::Null,
        "no kept-awake reason under scheduled sleep"
    );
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
async fn the_host_setting_switches_scheduled_sleep_on_and_off_live() {
    // D36/D21: `scheduled_jobs_may_sleep` is a host setting, not a startup env
    // var. Changing it applies on the next reconcile (and to the live
    // eviction check) without a restart, and the stored mode never changes.
    let h = Harness::new().await;
    let (_, b) = h
        .get(
            "/api/v1/host/settings",
            "/api/v1/host/settings",
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(b["scheduled_jobs_may_sleep"], false, "off by default: {b}");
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
    h.p.record_cron(
        "jobs",
        &rt,
        discovery("1", &[("nightly", "0 3 * * *")], cron::Status::Scheduled),
    )
    .await;
    h.p.reconcile_once().await;
    assert_eq!(rt.runtime_name(), "running", "kept awake by default");
    let kept_awake = |b: &Value| {
        b["resources"]["scheduled_jobs"]["reason"]
            .as_str()
            .unwrap_or_default()
            .contains("sleep is off in host settings")
    };
    let (_, b) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/jobs", Some(BOOTSTRAP))
        .await;
    assert!(kept_awake(&b), "{b}");
    assert_eq!(b["resources"]["next_wake_at"], Value::Null, "{b}");

    // Switch it on: the app may sleep, a wake is planned, and protection is
    // judged live (the idle worker is no longer protected).
    let (s, b) = set_host_settings(&h, json!({"scheduled_jobs_may_sleep": true})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["scheduled_jobs_may_sleep"], true, "{b}");
    h.p.reload_routes().await.unwrap();
    assert!(h.p.scheduled_jobs_may_sleep());
    let (_, b) = h
        .get(
            "/api/v1/host/status",
            "/api/v1/host/status",
            Some(BOOTSTRAP),
        )
        .await;
    assert_eq!(b["capabilities"]["cron_wake"]["mode"], "best-effort");
    let (_, b) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/jobs", Some(BOOTSTRAP))
        .await;
    assert!(!kept_awake(&b), "the kept-awake reason is gone: {b}");
    assert!(
        b["resources"]["next_wake_at"].as_str().is_some(),
        "a wake is planned: {b}"
    );
    assert_eq!(variable(&h, "jobs", "PLATFORM_MODE").await, "on-demand");
    // Idle for 120 s with a 1 s timeout and no window due: the worker stops.
    h.p.reconcile_once().await;
    assert!(!rt.scheduled.load(Ordering::Acquire));
    assert_eq!(rt.runtime_name(), "stopped");

    // Switch it back off: the known schedule pins the app again.
    let (s, _) = set_host_settings(&h, json!({"scheduled_jobs_may_sleep": false})).await;
    assert_eq!(s, StatusCode::OK);
    h.p.reload_routes().await.unwrap();
    assert!(!h.p.scheduled_jobs_may_sleep());
    h.p.reconcile_once().await;
    assert!(rt.scheduled.load(Ordering::Acquire));
    let (_, b) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/jobs", Some(BOOTSTRAP))
        .await;
    assert!(kept_awake(&b), "{b}");
    assert_eq!(b["resources"]["next_wake_at"], Value::Null, "{b}");
    // Only a JSON boolean is accepted.
    let (s, b) = set_host_settings(&h, json!({"scheduled_jobs_may_sleep": "yes"})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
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
    // GET reports the cached sample even after files change.
    let before = h.p.stored_storage("full").unwrap();
    let (_, cached) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/full", Some(BOOTSTRAP))
        .await;
    assert_eq!(cached["resources"]["storage_bytes"]["data"], before.data);
    assert!(before.data < (2 << 20));
    h.p.refresh_storage("full").await.unwrap();
    // The updated measurement is visible without re-arming enforcement.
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
    h.p.refresh_storage("idlefull").await.unwrap();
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
        platform_gateway::egress::Policy {
            port: 20000,
            egress: true,
            lan: false,
            identity: None,
            relay: None,
        },
        Arc::new(platform_gateway::egress::Net {
            resolvers: Vec::new(),
            local: Vec::new(),
        }),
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
        platform_gateway::egress::Policy {
            port: 20000,
            egress: true,
            lan: false,
            identity: None,
            relay: None,
        },
        Arc::new(platform_gateway::egress::Net {
            resolvers: Vec::new(),
            local: Vec::new(),
        }),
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

#[tokio::test]
async fn the_wake_monitor_reports_late_and_missed_readiness_and_changes_nothing() {
    // D40: report-only. The monitor classifies each due minute from the live
    // ready stamp and logs at most one entry per due minute; it never starts,
    // stops or pins a worker, never rewrites PLATFORM_MODE or the discovery.
    let h = Harness::new().await; // scheduled sleep off (the V1 default)
    let rt = seed_running(&h, "jobs").await;
    h.p.record_cron(
        "jobs",
        &rt,
        discovery("1", &[("tick", "* * * * *")], cron::Status::Scheduled),
    )
    .await;
    // Every minute is due; judged at a fixed instant so the first pass arms
    // the tracked due minute deterministically (04:30:00Z).
    let now = at("2026-12-11T04:30:10Z");

    // Not ready and still inside the hold: pending, nothing logged.
    h.p.cron_monitor_once(now);
    let rec = rt.cron.lock().unwrap().wake.clone().expect("a record");
    assert_eq!(rec.outcome, cron::WakeOutcome::Pending, "{rec:?}");
    assert_eq!(rec.due, at("2026-12-11T04:30:00Z"), "{rec:?}");
    assert_eq!(rec.version, "1");
    assert!(
        !events(&h, "jobs")
            .await
            .iter()
            .any(|e| e == "app.cron_wake_late" || e == "app.cron_wake_missed"),
        "a pending due minute is not reported"
    );

    // Ready after the due minute: one late entry, with a negative lead.
    rt.cron.lock().unwrap().ready = Some(cron::ReadyStamp {
        generation: 1,
        version: "1".into(),
        at: at("2026-12-11T04:30:05Z"),
    });
    h.p.cron_monitor_once(at("2026-12-11T04:30:15Z"));
    let rec = rt.cron.lock().unwrap().wake.clone().expect("a record");
    assert_eq!(rec.outcome, cron::WakeOutcome::Late, "{rec:?}");
    assert_eq!(rec.lead_seconds(), Some(-5));
    // Repeated passes keep the same record and log it only once.
    h.p.cron_monitor_once(at("2026-12-11T04:30:20Z"));
    let (_, body) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/jobs", Some(BOOTSTRAP))
        .await;
    assert_eq!(
        body["resources"]["scheduled_jobs"]["last_wake"]["outcome"], "late",
        "{body}"
    );
    assert_eq!(
        body["resources"]["scheduled_jobs"]["last_wake"]["lead_seconds"], -5,
        "{body}"
    );
    assert_eq!(
        body["resources"]["scheduled_jobs"]["last_wake"]["execution"], "unobserved",
        "readiness is never reported as completion: {body}"
    );
    let ev = events(&h, "jobs").await;
    assert_eq!(
        ev.iter().filter(|e| *e == "app.cron_wake_late").count(),
        1,
        "{ev:?}"
    );
    assert!(!ev.contains(&"app.cron_wake_missed".to_string()), "{ev:?}");

    // The monitor changed nothing: the worker is still the seeded one, the
    // mode is unchanged and the discovery is unchanged.
    assert_eq!(rt.runtime_name(), "running");
    assert!(rt.worker.lock().await.is_some());
    assert_eq!(variable(&h, "jobs", "PLATFORM_MODE").await, "on-demand");
    let stored = h.p.db.with(|c| platform_gateway::db::all_cron(c).unwrap());
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].1.status, cron::Status::Scheduled);
}

#[tokio::test]
async fn the_wake_monitor_marks_a_due_minute_missed_only_after_the_hold() {
    let h = Harness::new().await;
    let rt = seed_running(&h, "jobs").await;
    h.p.record_cron(
        "jobs",
        &rt,
        discovery("1", &[("tick", "* * * * *")], cron::Status::Scheduled),
    )
    .await;
    // A dead generation's stamp is cleared by the exit/stop paths, so no
    // stamp means the worker is not ready; it stays pending inside the hold.
    rt.cron.lock().unwrap().ready = None;
    h.p.cron_monitor_once(at("2026-12-11T04:30:10Z"));
    assert!(
        !events(&h, "jobs")
            .await
            .contains(&"app.cron_wake_missed".to_string())
    );
    h.p.cron_monitor_once(at("2026-12-11T04:30:25Z"));
    let ev = events(&h, "jobs").await;
    assert_eq!(
        ev.iter().filter(|e| *e == "app.cron_wake_missed").count(),
        1,
        "{ev:?}"
    );
    let rec = rt.cron.lock().unwrap().wake.clone().expect("a record");
    assert_eq!(rec.outcome, cron::WakeOutcome::Missed, "{rec:?}");
    assert_eq!(rec.ready_at, None);
    // Still report-only: same worker, mode and discovery.
    assert_eq!(rt.runtime_name(), "running");
    assert_eq!(variable(&h, "jobs", "PLATFORM_MODE").await, "on-demand");
}

#[tokio::test]
async fn the_wake_monitor_is_silent_when_the_worker_was_ready_before_due() {
    let h = Harness::new().await;
    let rt = seed_running(&h, "jobs").await;
    h.p.record_cron(
        "jobs",
        &rt,
        discovery("1", &[("tick", "* * * * *")], cron::Status::Scheduled),
    )
    .await;
    rt.cron.lock().unwrap().ready = Some(cron::ReadyStamp {
        generation: 1,
        version: "1".into(),
        at: at("2026-12-11T04:29:30Z"),
    });
    h.p.cron_monitor_once(at("2026-12-11T04:30:01Z"));
    let rec = rt.cron.lock().unwrap().wake.clone().expect("a record");
    assert_eq!(rec.outcome, cron::WakeOutcome::ReadyBeforeDue, "{rec:?}");
    assert_eq!(rec.lead_seconds(), Some(30));
    let ev = events(&h, "jobs").await;
    assert!(
        !ev.iter()
            .any(|e| e == "app.cron_wake_late" || e == "app.cron_wake_missed"),
        "a ready worker is not reported: {ev:?}"
    );
    // Non-scheduled discovery is not due-tracked at all.
    let other = seed_running(&h, "plain").await;
    h.p.record_cron("plain", &other, discovery("1", &[], cron::Status::None))
        .await;
    h.p.cron_monitor_once(at("2026-12-11T04:30:02Z"));
    assert!(other.cron.lock().unwrap().wake.is_none());
    let (_, body) = h
        .get("/api/v1/apps/{id}", "/api/v1/apps/plain", Some(BOOTSTRAP))
        .await;
    assert_eq!(
        body["resources"]["scheduled_jobs"]["last_wake"],
        Value::Null,
        "{body}"
    );
}

#[tokio::test]
async fn the_wake_monitor_rearms_a_pending_due_when_the_schedule_changes() {
    // D40: a first-discovered yearly schedule tracked 2027-01-01; once the
    // discovery says every minute, the next pass re-arms to the current due.
    let h = Harness::new().await;
    let rt = seed_running(&h, "jobs").await;
    h.p.record_cron(
        "jobs",
        &rt,
        discovery("1", &[("tick", "* * * * *")], cron::Status::Scheduled),
    )
    .await;
    rt.cron.lock().unwrap().wake = Some(cron::WakeRecord::new(
        "1".into(),
        at("2027-01-01T00:00:00Z"),
    ));
    rt.cron.lock().unwrap().ready = Some(cron::ReadyStamp {
        generation: 1,
        version: "1".into(),
        at: at("2026-12-11T04:29:30Z"),
    });
    h.p.cron_monitor_once(at("2026-12-11T04:30:05Z"));
    let rec = rt.cron.lock().unwrap().wake.clone().expect("a record");
    assert_eq!(rec.due, at("2026-12-11T04:30:00Z"), "{rec:?}");
    assert_eq!(rec.outcome, cron::WakeOutcome::ReadyBeforeDue, "{rec:?}");
    assert_eq!(rec.lead_seconds(), Some(30));
}

#[tokio::test]
async fn the_wake_monitor_lead_for_a_long_lived_worker_is_its_age_at_each_due() {
    // D40: lead_seconds = due - live stamp. A worker ready long before any
    // wake was needed reports its age at each due minute; every settled due
    // is re-armed promptly after due+hold, so minute N+2 uses its own due
    // against the same stamp (lead(N+2) == lead(N) + 120) and never lags.
    let h = Harness::new().await;
    let rt = seed_running(&h, "jobs").await;
    h.p.record_cron(
        "jobs",
        &rt,
        discovery("1", &[("tick", "* * * * *")], cron::Status::Scheduled),
    )
    .await;
    let t0 = at("2026-12-11T00:00:00Z");
    rt.cron.lock().unwrap().ready = Some(cron::ReadyStamp {
        generation: 1,
        version: "1".into(),
        at: t0,
    });
    let mut leads = Vec::new();
    for due in ["04:30:00Z", "04:31:00Z", "04:32:00Z"] {
        let d = at(&format!("2026-12-11T{due}"));
        h.p.cron_monitor_once(d + time::Duration::seconds(1));
        let rec = rt.cron.lock().unwrap().wake.clone().expect("a record");
        assert_eq!(rec.due, d, "{rec:?}");
        assert_eq!(rec.outcome, cron::WakeOutcome::ReadyBeforeDue, "{rec:?}");
        assert_eq!(rec.lead_seconds(), Some((d - t0).whole_seconds()));
        leads.push(rec.lead_seconds().unwrap());
        // Past due+hold: re-armed to the next minute, not held on the old one.
        h.p.cron_monitor_once(d + time::Duration::seconds(30));
        let next = rt.cron.lock().unwrap().wake.clone().expect("a record");
        assert_eq!(next.due, d + time::Duration::minutes(1), "{next:?}");
    }
    assert_eq!(leads[2] - leads[0], 120, "{leads:?}");
}

impl Harness {
    async fn create_app_with_base(&self, id: &str) {
        self.set_base_domain("apps.test").await;
        self.create_app(id).await;
    }
}
