//! Fixed-capability JavaScript feasibility probe, not a public app execution API.
use anyhow::{Result, ensure};
use rusqlite::{Connection, params};
use std::{io::{self, BufRead, Write}, path::Path, time::Instant};
use wasmtime::{Caller, Engine, Linker, Module, Store, StoreLimits, StoreLimitsBuilder, Trap};
use wasmtime_wasi::{WasiCtxBuilder, p1::{self, WasiP1Ctx}, p2::pipe::{MemoryInputPipe, MemoryOutputPipe}};

const COMPILED_GUEST: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/esky-js-guest.cwasm"));
use crate::sql_cap;

const FUEL: u64 = 100_000_000;
const MAX_SCRIPT: usize = 65_536;
const MAX_RESPONSE: usize = 65_536;

struct State {
    db: Connection,
    limits: StoreLimits,
    wasi: WasiP1Ctx,
    calls: u32,
}

#[derive(Debug)]
enum Outcome {
    Returned { response: String, calls: u32 },
    OutOfFuel,
    Failed(String),
}

fn invoke(
    engine: &Engine,
    module: &Module,
    linker: &Linker<State>,
    db_path: &Path,
    script: &str,
) -> Result<Outcome> {
    ensure!(script.len() <= MAX_SCRIPT, "script exceeds limit");
    let output = MemoryOutputPipe::new(MAX_RESPONSE);
    let diagnostics = MemoryOutputPipe::new(8192);
    // Closed sandbox: no preopened dirs, inherited env/args, host stdio or
    // network permissions. Only in-memory source/response streams are wired.
    let mut wasi = WasiCtxBuilder::new();
    wasi.stdin(MemoryInputPipe::new(script.as_bytes().to_vec()));
    wasi.stdout(output.clone());
    wasi.stderr(diagnostics.clone());
    let db = Connection::open(db_path)?;
    sql_cap::configure(&db)?;
    let state = State {
        db,
        limits: StoreLimitsBuilder::new()
            .memory_size(64 * 1024 * 1024)
            .memories(1)
            .instances(1)
            .build(),
        wasi: wasi.build_p1(),
        calls: 0,
    };
    let mut store = Store::new(engine, state);
    store.limiter(|s| &mut s.limits);
    store.set_fuel(FUEL)?;
    let instance = linker.instantiate(&mut store, module)?;
    let start = instance.get_typed_func::<(), ()>(&mut store, "_start")?;
    match start.call(&mut store, ()) {
        Ok(()) => Ok(Outcome::Returned {
            response: String::from_utf8(output.contents().to_vec())?,
            calls: store.data().calls,
        }),
        Err(e) if e.downcast_ref::<Trap>() == Some(&Trap::OutOfFuel) => Ok(Outcome::OutOfFuel),
        Err(e) => Ok(Outcome::Failed(format!("{e:#}; guest diagnostic: {}", String::from_utf8_lossy(&diagnostics.contents())))),
    }
}

pub fn runtime_probe(dir: &Path, delta: i32) -> Result<()> {
    ensure!(delta == 1 || delta == 10, "fixed probe delta required");
    let db_path = init_db(dir)?;
    let (engine, module, linker) = load_engine()?;

    let script = format!(
        r#"globalThis.calls = (globalThis.calls || 0) + 1;
           const n = eskyIncrement({delta});
           JSON.stringify({{status:200,counter:n,guest_calls:globalThis.calls}});"#
    );
    for invocation in 1..=2 {
        let started = Instant::now();
        let outcome = invoke(&engine, &module, &linker, &db_path, &script)?;
        let expected = format!(r#"{{"status":200,"counter":{},"guest_calls":1}}"#, invocation * delta);
        ensure!(matches!(&outcome, Outcome::Returned {response, calls: 1} if response == &expected),
                "unexpected JS response: {outcome:?}");
        println!("js_invocation={invocation} elapsed_us={} response={expected}", started.elapsed().as_micros());
        if invocation == 1 {
            let runaway = invoke(&engine, &module, &linker, &db_path, "while (true) {}")?;
            ensure!(matches!(runaway, Outcome::OutOfFuel), "JS runaway not stopped by Wasmtime: {runaway:?}");
            println!("js_runaway=out_of_fuel");

            let denied = invoke(&engine, &module, &linker, &db_path,
                r#"JSON.stringify([typeof require,typeof process,typeof fetch,typeof std,typeof os,typeof eskyReadOtherApp]);"#)?;
            ensure!(matches!(&denied, Outcome::Returned { response, calls: 0 }
                if response == r#"["undefined","undefined","undefined","undefined","undefined","undefined"]"#),
                "unexpected JS capabilities: {denied:?}");
            println!("js_ungranted_globals=absent");

            let memory = invoke(&engine, &module, &linker, &db_path,
                r#"try { new ArrayBuffer(80 * 1024 * 1024); "unexpected-success"; } catch (e) { "allocation-denied"; }"#)?;
            match memory {
                Outcome::Returned { response, calls: 0 } if response == "allocation-denied" => {},
                Outcome::Failed(reason) => println!("js_memory_failure={reason}"),
                other => anyhow::bail!("oversized JS allocation was not rejected: {other:?}"),
            }
            println!("js_memory=denied");

            let outcome = invoke(&engine, &module, &linker, &db_path, include_str!("../fixtures/sql-probe.js"))?;
            ensure!(matches!(&outcome, Outcome::Returned { response, .. } if response == "sql-probe-passed"),
                "SQL JavaScript probe failed: {outcome:?}");
            println!("js_sql_security=passed");
        }
    }
    Ok(())
}

fn init_db(dir: &Path) -> Result<std::path::PathBuf> {
    let db_path = dir.join("app.db");
    let db = Connection::open(&db_path)?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS counter (id INTEGER PRIMARY KEY, n INTEGER NOT NULL);
                      INSERT OR IGNORE INTO counter VALUES (1, 0);
                      CREATE TABLE IF NOT EXISTS tasks (name TEXT UNIQUE);
                      CREATE TABLE IF NOT EXISTS esky_private (secret TEXT);")?;
    drop(db);

    Ok(db_path)
}

fn load_engine() -> Result<(Engine, Module, Linker<State>)> {
    let load_start = Instant::now();
    let engine = Engine::new(&crate::engine_config::config(env!("ESKY_BUILD_TARGET"))?)?;
    // SAFETY: the AOT artifact is generated from our trusted guest by build.rs
    // with the exact Wasmtime version and matching engine configuration.
    // It is embedded in this executable, never loaded from app data or disk.
    let module = unsafe { Module::deserialize(&engine, COMPILED_GUEST) }?;
    let mut linker = Linker::<State>::new(&engine);
    p1::add_to_linker_sync(&mut linker, |state| &mut state.wasi)?;
    linker.func_wrap(
        "esky", "increment",
        |mut caller: Caller<'_, State>, delta: i32| -> wasmtime::Result<i32> {
            // Only a fixed parameterised SQL operation on this process's DB.
            // No guest-supplied table names, paths, SQL or raw DB handles.
            let state = caller.data_mut();
            if !(-100..=100).contains(&delta) || state.calls >= 16 {
                return Err(wasmtime::Error::msg("increment capability limit"));
            }
            state.calls += 1;
            state.db.query_row(
                "UPDATE counter SET n = n + ?1 WHERE id = 1 RETURNING n",
                params![delta], |row| row.get(0),
            ).map_err(wasmtime::Error::new)
        },
    )?;
    linker.func_wrap("esky", "db_call",
        |mut caller: Caller<'_, State>, ptr: i32, len: i32, out: i32, cap: i32| -> wasmtime::Result<i32> {
            let invalid = || wasmtime::Error::msg("invalid SQL capability buffer");
            let ptr = usize::try_from(ptr).map_err(|_| invalid())?;
            let len = usize::try_from(len).map_err(|_| invalid())?;
            let out = usize::try_from(out).map_err(|_| invalid())?;
            if len > sql_cap::MAX_BYTES || cap != sql_cap::MAX_BYTES as i32 {
                return Err(invalid());
            }
            let memory = caller.get_export("memory").and_then(|e| e.into_memory()).ok_or_else(invalid)?;
            let size = memory.data_size(&caller);
            if ptr.checked_add(len).is_none_or(|n| n > size)
                || out.checked_add(sql_cap::MAX_BYTES).is_none_or(|n| n > size) {
                return Err(invalid());
            }
            let mut request = vec![0;len];
            memory.read(&caller,ptr,&mut request).map_err(wasmtime::Error::new)?;
            let state = caller.data_mut();
            if state.calls >= 16 { return Err(wasmtime::Error::msg("SQL capability call limit")); }
            state.calls += 1;
            let result = sql_cap::call(&mut state.db,&request)
                .map_err(|_| wasmtime::Error::msg("SQL host failure"))?;
            memory.write(&mut caller,out,&result).map_err(wasmtime::Error::new)?;
            Ok(result.len() as i32)
        })?;
    println!("engine_load_us={} guest_aot_bytes={}", load_start.elapsed().as_micros(), COMPILED_GUEST.len());

    Ok((engine, module, linker))
}

/// Synthetic benchmark-only protocol. No app-supplied code or network socket.
/// Stays alive between requests so the external driver can sample actual idle RSS.
pub fn benchmark_worker(dir: &Path) -> Result<()> {
    let db_path = init_db(dir)?;
    let (engine, module, linker) = load_engine()?;
    println!("ready");
    io::stdout().flush()?;
    for line in io::stdin().lock().lines() {
        match line?.as_str() {
            "invoke" => {
                let outcome = invoke(&engine, &module, &linker, &db_path,
                    r#"JSON.stringify({counter:eskyIncrement(1)});"#)?;
                match outcome {
                    Outcome::Returned { response, calls: 1 } => println!("response={response}"),
                    other => anyhow::bail!("benchmark invocation failed: {other:?}"),
                }
                io::stdout().flush()?;
            }
            "exit" => return Ok(()),
            _ => anyhow::bail!("invalid benchmark command"),
        }
    }
    Ok(())
}
