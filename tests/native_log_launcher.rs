//! D82: the launcher's `native-log` mode, built from the very source the image builds.
//!
//! These run the gateway's native-log query as this process's own identity — the app identity
//! here is whoever runs the tests — so the real `launcher/launcher.c` is what is exercised.
//! Hosts without libseccomp or SQLite headers (the CI Rust image has neither) cannot build
//! the launcher: these tests then return early without asserting, and the e2e test
//! `tests/e2e/test_phase4.py` covers the same path for real in the container.

use std::path::{Path, PathBuf};

use platform_gateway::{native_logs, platform::Paths};

/// Build the launcher once per test binary; `None` when this host cannot.
fn launcher() -> Option<PathBuf> {
    static BUILT: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    BUILT
        .get_or_init(|| {
            let out =
                std::env::temp_dir().join(format!("native-log-launcher-{}", std::process::id()));
            std::fs::create_dir_all(&out).ok()?;
            let exe = out.join("launcher");
            let status = std::process::Command::new("cc")
                .args([
                    "-O1",
                    "-Wall",
                    "-Wextra",
                    "-Werror",
                    "-DPUBLIC_URL_ENV=\"TEST_PUBLIC_URL\"",
                    concat!(env!("CARGO_MANIFEST_DIR"), "/launcher/launcher.c"),
                    "-lseccomp",
                    "-lsqlite3",
                    "-o",
                ])
                .arg(&exe)
                .status()
                .ok()?;
            status.success().then_some(exe)
        })
        .clone()
}

fn reader(dir: &Path) -> Option<native_logs::Reader> {
    let paths = Paths {
        data: dir.to_path_buf(),
        apps: dir.to_path_buf(),
        pocketbase: PathBuf::from("/nonexistent"),
        launcher: launcher()?,
        provision_hooks: PathBuf::from("/nonexistent"),
        provision_migrations: PathBuf::from("/nonexistent"),
        cron_hooks: PathBuf::from("/nonexistent"),
    };
    let me = unsafe { libc::geteuid() };
    native_logs::Reader::new(Some(me), dir, paths, false)
}

fn table(dir: &Path) -> rusqlite::Connection {
    let c = rusqlite::Connection::open(dir.join("auxiliary.db")).unwrap();
    c.execute_batch(
        "CREATE TABLE `_logs` (`id` TEXT PRIMARY KEY, `level` INTEGER NOT NULL DEFAULT 0,
         `message` TEXT NOT NULL DEFAULT '', `data` JSON NOT NULL DEFAULT '{}',
         `created` TEXT NOT NULL);",
    )
    .unwrap();
    c
}

fn put(c: &rusqlite::Connection, id: &str, level: i64, message: &str, data: &str, created: &str) {
    c.execute(
        "INSERT INTO _logs VALUES (?1, ?2, ?3, ?4, ?5)",
        rusqlite::params![id, level, message, data, created],
    )
    .unwrap();
}

/// Every row exactly once, newest first, with the filters applied by the launcher's statement.
#[test]
fn rows_filters_paging_and_the_retention_probe_run_through_the_launcher() {
    let d = tempfile::tempdir().unwrap();
    let Some(reader) = reader(d.path()) else {
        return;
    };
    let c = table(d.path());
    for i in 0..5 {
        put(
            &c,
            &format!("r{i}"),
            if i % 2 == 0 { 0 } else { 8 },
            &format!("m{i}"),
            "{\"k\":1}",
            &format!("2026-12-13 19:00:0{i}.000Z"),
        );
    }
    drop(c);

    let mut q = native_logs::Query {
        limit: 2,
        ..Default::default()
    };
    let page = native_logs::query(&reader, &q, &[]).unwrap();
    let seen: Vec<String> = page.entries.iter().map(|e| e.message.clone()).collect();
    assert_eq!(seen, ["m4", "m3"]);
    assert_eq!(page.oldest.as_deref(), Some("2026-12-13T19:00:00Z"));
    let mut all = seen;
    let mut cursor = page.next;
    while let Some(cur) = cursor {
        q.before = native_logs::decode_cursor(&cur);
        let page = native_logs::query(&reader, &q, &[]).unwrap();
        all.extend(page.entries.iter().map(|e| e.message.clone()));
        cursor = page.next;
    }
    assert_eq!(all, ["m4", "m3", "m2", "m1", "m0"]);

    // `level` is "at least"; `since` inclusive, `until` exclusive.
    let page = native_logs::query(
        &reader,
        &native_logs::Query {
            level: Some(platform_gateway::logs::Level::Warn),
            limit: 10,
            ..Default::default()
        },
        &[],
    )
    .unwrap();
    assert_eq!(page.entries.len(), 2);
    let page = native_logs::query(
        &reader,
        &native_logs::Query {
            since: Some("2026-12-13 19:00:01.000Z".into()),
            until: Some("2026-12-13 19:00:03.000Z".into()),
            limit: 10,
            ..Default::default()
        },
        &[],
    )
    .unwrap();
    let got: Vec<String> = page.entries.iter().map(|e| e.message.clone()).collect();
    assert_eq!(got, ["m2", "m1"]);
}

/// A database this host cannot open is a failure, never an empty or widened page.
#[test]
fn a_refused_database_fails_closed() {
    let d = tempfile::tempdir().unwrap();
    let Some(reader) = reader(d.path()) else {
        return;
    };
    let q = native_logs::Query {
        limit: 10,
        ..Default::default()
    };
    // A symlink to another app's log is refused by the launcher's own no-follow check.
    let other = tempfile::tempdir().unwrap();
    drop(table(other.path()));
    std::os::unix::fs::symlink(
        other.path().join("auxiliary.db"),
        d.path().join("auxiliary.db"),
    )
    .unwrap();
    assert!(native_logs::query(&reader, &q, &[]).is_err());
    // And a host that cannot run the launcher reports the read as unavailable.
    assert!(
        native_logs::Reader::new(
            Some(unsafe { libc::geteuid() }),
            d.path(),
            Paths {
                data: d.path().to_path_buf(),
                apps: d.path().to_path_buf(),
                pocketbase: PathBuf::from("/nonexistent"),
                launcher: PathBuf::from("/nonexistent/launcher"),
                provision_hooks: PathBuf::from("/nonexistent"),
                provision_migrations: PathBuf::from("/nonexistent"),
                cron_hooks: PathBuf::from("/nonexistent"),
            },
            false
        )
        .and_then(|r| native_logs::query(&r, &q, &[]).err())
        .is_some()
    );
    // An app with no identity yet has no reader at all.
    assert!(
        native_logs::Reader::new(
            None,
            d.path(),
            Paths {
                data: d.path().to_path_buf(),
                apps: d.path().to_path_buf(),
                pocketbase: PathBuf::from("/nonexistent"),
                launcher: PathBuf::from("/nonexistent/launcher"),
                provision_hooks: PathBuf::from("/nonexistent"),
                provision_migrations: PathBuf::from("/nonexistent"),
                cron_hooks: PathBuf::from("/nonexistent"),
            },
            false
        )
        .is_none()
    );
    // An identity outside the app range is refused the same way.
    let me = unsafe { libc::geteuid() };
    if !platform_gateway::isolation::is_app_id(me) {
        assert!(
            native_logs::Reader::new(
                Some(me),
                d.path(),
                Paths {
                    data: d.path().to_path_buf(),
                    apps: d.path().to_path_buf(),
                    pocketbase: PathBuf::from("/nonexistent"),
                    launcher: PathBuf::from("/nonexistent/launcher"),
                    provision_hooks: PathBuf::from("/nonexistent"),
                    provision_migrations: PathBuf::from("/nonexistent"),
                    cron_hooks: PathBuf::from("/nonexistent"),
                },
                false
            )
            .is_none()
        );
    }
}

/// The regression: opening a WAL database creates `-wal`/`-shm` owned by whoever opened it. A
/// gateway-owned pair left by a read of a dormant app made the app's next write fail with
/// SQLITE_CANTOPEN. The read runs as the app, so the side files are the app's own, and a write
/// afterwards succeeds.
#[test]
fn a_read_leaves_only_app_owned_side_files_and_the_next_write_succeeds() {
    let d = tempfile::tempdir().unwrap();
    let Some(reader) = reader(d.path()) else {
        return;
    };
    let db = d.path().join("auxiliary.db");
    {
        let c = rusqlite::Connection::open(&db).unwrap();
        c.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;")
            .unwrap();
        c.execute_batch(
            "CREATE TABLE `_logs` (`id` TEXT, `level` INTEGER, `message` TEXT, `data` JSON,
             `created` TEXT);
             INSERT INTO _logs VALUES ('a', 0, 'kept', '{}', '2026-12-13 19:00:01.000Z');",
        )
        .unwrap();
    }
    let page = native_logs::query(
        &reader,
        &native_logs::Query {
            limit: 10,
            ..Default::default()
        },
        &[],
    )
    .unwrap();
    assert_eq!(page.entries.len(), 1);
    use std::os::unix::fs::MetadataExt;
    let (uid, gid) = (unsafe { libc::geteuid() }, unsafe { libc::getegid() });
    for side in ["", "-wal", "-shm"] {
        if let Ok(m) = std::fs::symlink_metadata(d.path().join(format!("auxiliary.db{side}"))) {
            assert_eq!((m.uid(), m.gid()), (uid, gid), "auxiliary.db{side}");
        }
    }
    let after = rusqlite::Connection::open(&db).unwrap();
    after
        .execute(
            "INSERT INTO _logs VALUES ('b', 0, 'after', '{}', '2026-12-13 19:00:02.000Z')",
            [],
        )
        .unwrap();
}
