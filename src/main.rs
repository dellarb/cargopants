//! M1 feasibility harness. Fixed fixtures only; not an application runtime.
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, params};
use std::{
    env, fs,
    path::Path,
    process::{Command, Stdio},
};
use wasmtime::{Caller, Config, Engine, Linker, Module, Store, StoreLimits, StoreLimitsBuilder};

#[cfg(feature = "js-probe")]
mod js_probe;
#[cfg(feature = "js-probe")]
mod sql_cap;
#[cfg(feature = "js-probe")]
mod engine_config;

const FUEL: u64 = 100_000;
const GUEST: &str = r#"(module
  (import "esky" "increment" (func $increment (param i64) (result i64)))
  (memory 1 1)
  (global $calls (mut i32) (i32.const 0))
  (func (export "invoke") (param $delta i64) (result i64 i32)
    global.get $calls
    i32.const 1
    i32.add
    global.set $calls
    local.get $delta
    call $increment
    global.get $calls)
  (func (export "runaway")
    (loop $forever br $forever))
)"#;

struct GuestState {
    db: Connection,
    limits: StoreLimits,
}

fn instantiate(
    engine: &Engine,
    module: &Module,
    linker: &Linker<GuestState>,
    db_path: &Path,
) -> Result<(Store<GuestState>, wasmtime::Instance)> {
    let db = Connection::open(db_path)?;
    let mut store = Store::new(
        engine,
        GuestState {
            db,
            limits: StoreLimitsBuilder::new()
                .memory_size(64 * 1024 * 1024)
                .memories(1)
                .instances(1)
                .build(),
        },
    );
    store.limiter(|state| &mut state.limits);
    store.set_fuel(FUEL)?;
    // No WASI or arbitrary filesystem/network imports.
    let instance = linker.instantiate(&mut store, module)?;
    Ok((store, instance))
}

fn runtime_probe(dir: &Path, delta: i64) -> Result<()> {
    let db_path = dir.join("app.db");
    let db = Connection::open(&db_path)?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS counter (id INTEGER PRIMARY KEY, n INTEGER NOT NULL);
         INSERT OR IGNORE INTO counter VALUES (1, 0);",
    )?;
    drop(db);

    let mut config = Config::new();
    config.consume_fuel(true);
    let engine = Engine::new(&config)?;
    let module = Module::new(&engine, GUEST)?;
    let mut linker = Linker::<GuestState>::new(&engine);
    // Fixed typed operation, not the future general SQL capability.
    linker.func_wrap(
        "esky",
        "increment",
        |caller: Caller<'_, GuestState>, delta: i64| -> wasmtime::Result<i64> {
            let n = caller.data().db.query_row(
                "UPDATE counter SET n = n + ?1 WHERE id = 1 RETURNING n",
                params![delta],
                |row| row.get(0),
            ).map_err(wasmtime::Error::new)?;
            Ok(n)
        },
    )?;

    for invocation in 1..=2 {
        let (mut store, instance) = instantiate(&engine, &module, &linker, &db_path)?;
        let invoke = instance.get_typed_func::<i64, (i64, i32)>(&mut store, "invoke")?;
        let (n, calls) = invoke.call(&mut store, delta)?;
        ensure!(calls == 1, "guest globals persisted");
        ensure!(n == invocation * delta, "unexpected database state");
        println!("invocation={invocation} counter={n} guest_calls={calls}");
        // Explicitly drop the guest state before the next invocation.
        drop(store);

        if invocation == 1 {
            let (mut store, instance) = instantiate(&engine, &module, &linker, &db_path)?;
            let runaway = instance.get_typed_func::<(), ()>(&mut store, "runaway")?;
            let error = runaway.call(&mut store, ()).expect_err("runaway must trap");
            ensure!(
                error.downcast_ref::<wasmtime::Trap>() == Some(&wasmtime::Trap::OutOfFuel),
                "unexpected guest trap: {error:#}"
            );
            println!("runaway=out_of_fuel");
        }
    }
    Ok(())
}

fn supervisor_probe(root: &Path, runtime_cmd: &str, marker: &str) -> Result<()> {
    // Require a fresh directory: never touch an existing application database.
    fs::create_dir(root).context("probe directory must not already exist")?;
    let exe = env::current_exe()?;
    let mut children = Vec::new();
    for (name, delta) in [("alpha", "1"), ("beta", "10")] {
        let dir = root.join(name);
        let child = (|| -> Result<_> {
            fs::create_dir(&dir)?;
            Ok(Command::new(&exe)
                .arg(runtime_cmd)
                .arg(&dir)
                .arg(delta)
                .stdout(Stdio::piped())
                .spawn()?)
        })();
        match child {
            Ok(child) => children.push((name, child)),
            Err(error) => {
                for (_, mut child) in children {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                return Err(error);
            }
        }
    }

    let mut failed = false;
    for (name, child) in children {
        match child.wait_with_output() {
            Ok(output) => {
                println!("app={name}\n{}", String::from_utf8_lossy(&output.stdout));
                failed |= !output.status.success();
            }
            Err(error) => {
                eprintln!("app={name} wait error: {error}");
                failed = true;
            }
        }
    }
    ensure!(!failed, "one or more runtime probes failed");
    for (name, expected) in [("alpha", 2_i64), ("beta", 20_i64)] {
        let db = Connection::open(root.join(name).join("app.db"))?;
        let n: i64 = db.query_row("SELECT n FROM counter WHERE id=1", [], |r| r.get(0))?;
        ensure!(n == expected, "incorrect persisted counter for {name}");
    }
    println!("{marker}");
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().collect();
    match args.get(1).and_then(|arg| arg.to_str()) {
        Some("probe") if args.len() == 3 => supervisor_probe(Path::new(&args[2]), "runtime-probe", "fixed_fixture_probe=passed"),
        #[cfg(feature = "js-probe")]
        Some("js-probe") if args.len() == 3 => supervisor_probe(Path::new(&args[2]), "js-runtime-probe", "javascript_probe=passed"),
        #[cfg(feature = "js-probe")]
        Some("js-benchmark-worker") if args.len() == 3 => js_probe::benchmark_worker(Path::new(&args[2])),
        #[cfg(feature = "js-probe")]
        Some("js-runtime-probe") if args.len() == 4 => {
            let delta: i32 = args[3].to_str().context("invalid delta")?.parse()?;
            js_probe::runtime_probe(Path::new(&args[2]), delta)
        }
        Some("runtime-probe") if args.len() == 4 => {
            let delta: i64 = args[3].to_str().context("invalid delta")?.parse()?;
            runtime_probe(Path::new(&args[2]), delta)
        }
        _ => bail!("usage: esky probe <new-directory> (or js-probe with feature enabled)"),
    }
}
