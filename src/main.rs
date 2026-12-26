//! Gateway entry point: `gateway` serves; `gateway names` prints the naming constants
//! (`KEY=value`) for packaging scripts and the test harness; `gateway healthcheck`
//! probes the management listener for the production Compose healthcheck.

use anyhow::{Context, Result};
use axum::serve::Listener;
use platform_gateway::{config::Config, naming, native_logs, server, startup};
use std::sync::Arc;
use tokio::sync::watch;

fn set_process_title() {
    let name = std::ffi::CString::new(naming::PROCESS_TITLE).expect("no NUL");
    unsafe { libc::prctl(libc::PR_SET_NAME, name.as_ptr() as libc::c_ulong, 0, 0, 0) };
}

/// Returns the memory of large freed buffers (uploads, backups) to the system. By default glibc
/// raises these thresholds after the first large buffer, keeps later ones on its heaps and can
/// hold tens of megabytes while idle. 1 MiB keeps proxied response chunks on the heap: a lower
/// value costs CPU on large downloads. Workers are separate programs and are not affected.
fn return_freed_memory() {
    const THRESHOLD: libc::c_int = 1024 * 1024;
    unsafe {
        libc::mallopt(libc::M_MMAP_THRESHOLD, THRESHOLD);
        libc::mallopt(libc::M_TRIM_THRESHOLD, THRESHOLD);
    }
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("names") => {
            print!("{}", naming::render_names());
            return Ok(());
        }
        Some("--version") => {
            println!("{} {}", naming::PRODUCT_NAME, env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Some("healthcheck") => {
            if args.len() != 1 {
                anyhow::bail!("usage: gateway healthcheck");
            }
            // The Compose healthcheck execs as the container user (root, so
            // the serve path can bootstrap); drop to the runtime pair first
            // so even this probe process is non-root for its HTTP request.
            if let Err(e) = platform_gateway::bootstrap::drop_root_for_probe() {
                eprintln!("healthcheck: {e}");
                std::process::exit(1);
            }
            match platform_gateway::healthcheck::run_from_env() {
                Ok(()) => return Ok(()),
                Err(e) => {
                    eprintln!("healthcheck: {e}");
                    std::process::exit(1);
                }
            }
        }
        // D82: the child of a PocketBase log read. Only the launcher starts it, as an app identity.
        Some("native-log-read") => std::process::exit(native_logs::child_main(&args[1..])),
        Some(other) => anyhow::bail!(
            "unknown argument {other:?}; run without arguments to serve, or `gateway healthcheck` to probe"
        ),
        None => {}
    }
    set_process_title();
    return_freed_memory();
    let cfg = Config::from_env()?;
    // Before any listener binds or worker can launch: initialize a fresh
    // empty data directory if needed, then drop root (when started as root)
    // and verify the supervisor capabilities. Capability sets are per thread,
    // so create the Tokio runtime only after the drop.
    platform_gateway::bootstrap::prepare_for_serve(&cfg.data_dir)?;
    serve(cfg)
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn serve(cfg: Config) -> Result<()> {
    let paths = startup::default_paths(&cfg.data_dir)?;
    let p = startup::build(cfg, paths, startup::production_provisioner()).await?;
    if p.cfg.cookie_secure {
        eprintln!(
            "note: {} is true: dashboard cookies are Secure-only and need HTTPS in front of the listener",
            platform_gateway::config::var_name("COOKIE_SECURE")
        );
    }
    let (mgmt, _) = startup::management_router(&p);
    let separate = p.cfg.management_listen;
    let main_app = server::service(server::Dispatch {
        p: p.clone(),
        mgmt: mgmt.clone(),
        serves_management: separate.is_none(),
        management_only: false,
    });
    let main_listener = server::bind(p.cfg.listen)
        .await
        .context("binding the main listener")?;
    let management = match separate {
        Some(addr) => {
            let l = server::bind(addr)
                .await
                .context("binding the management listener")?;
            let app = server::service(server::Dispatch {
                p: p.clone(),
                mgmt,
                serves_management: true,
                management_only: true,
            });
            Some((l, app))
        }
        None => None,
    };
    // D139: after both listeners are bound, so the address in the banner already answers.
    let first_run_key = startup::first_run_key(&p)?;
    println!("gateway_ready={}", main_listener.local_addr()?);
    if let Some(token) = first_run_key {
        eprintln!("{}", startup::first_run_banner(&p.cfg, &token));
    }
    if let Some((l, _)) = &management {
        println!("management_ready={}", l.local_addr()?);
    }
    p.hostlog.event(
        platform_gateway::hostlog::STARTED,
        platform_gateway::logs::Level::Info,
        format!(
            "{} {} started",
            platform_gateway::naming::PRODUCT_NAME,
            env!("CARGO_PKG_VERSION")
        ),
        serde_json::json!({
            "version": env!("CARGO_PKG_VERSION"),
            "isolation": p.isolation.describe(),
            "listen": p.cfg.listen.to_string(),
        }),
    );
    let (stop_tx, stop_rx) = watch::channel(false);
    let reconcile = tokio::spawn(p.clone().reconcile_loop());
    // D40: report-only wake monitor alongside the reconciler; aborted with it below.
    let cron_monitor = tokio::spawn(p.clone().cron_monitor_loop());
    // D41: notification delivery consumer; queued items are dropped on
    // shutdown (no persistent queue). Aborted with the loops below.
    let notify_consumer = p.start_notifications();
    // D59: opt-in scheduled backups, beside the reconciler and the wake monitor.
    let backup_scheduler = tokio::spawn(p.clone().backup_loop());
    let signal_p = p.clone();
    tokio::spawn(async move {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM handler");
        tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = term.recv() => {} }
        signal_p.hostlog.event(
            platform_gateway::hostlog::STOPPING,
            platform_gateway::logs::Level::Info,
            "shutdown signal received: stopping workers",
            serde_json::json!({}),
        );
        // Stopping workers ends their SSE streams, which lets graceful shutdown finish.
        signal_p.shutdown_workers().await;
        signal_p.hostlog.event(
            platform_gateway::hostlog::STOPPED,
            platform_gateway::logs::Level::Info,
            "workers stopped",
            serde_json::json!({}),
        );
        signal_p.hostlog.flush();
        let _ = stop_tx.send(true);
        tokio::time::sleep(std::time::Duration::from_secs(10)).await;
        std::process::exit(0);
    });
    let wait = |mut rx: watch::Receiver<bool>| async move {
        let _ = rx.wait_for(|v| *v).await;
    };
    let main_server = axum::serve(
        main_listener,
        main_app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(wait(stop_rx.clone()));
    match management {
        Some((l, app)) => {
            let mgmt_server = axum::serve(
                l,
                app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .with_graceful_shutdown(wait(stop_rx));
            tokio::try_join!(main_server, mgmt_server)?;
        }
        None => main_server.await?,
    }
    reconcile.abort();
    cron_monitor.abort();
    backup_scheduler.abort();
    if let Some(task) = notify_consumer {
        task.abort();
    }
    let _: Arc<_> = p;
    Ok(())
}
