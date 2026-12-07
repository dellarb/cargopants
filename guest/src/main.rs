//! Trusted engine adapter, compiled to wasm32-wasip1, never native to the host.
//! Only this adapter is compiled; application scripts are input data.
use rquickjs::{CatchResultExt, Context, Function, Runtime};
use std::io::{Read, Write};

#[link(wasm_import_module = "esky")]
unsafe extern "C" {
    fn increment(delta: i32) -> i32;
    fn db_call(ptr: *const u8, len: i32, out: *mut u8, cap: i32) -> i32;
}

fn main() {
    let mut source = String::new();
    std::io::stdin()
        .take(65_537)
        .read_to_string(&mut source)
        .expect("read JS input");
    assert!(source.len() <= 65_536, "script too large");

    let runtime = Runtime::new().expect("QuickJS runtime");
    // Wasmtime independently caps total linear memory at 64 MiB.
    runtime.set_memory_limit(32 * 1024 * 1024);
    let context = Context::full(&runtime).expect("QuickJS context");
    let response = context.with(|cx| -> Result<String, String> {
        let result = (|| -> rquickjs::Result<String> {
        // No filesystem/module loader, node compatibility, raw sockets, or
        // host paths. Only the explicitly linked SQL capability is installed.
        let callback = Function::new(cx.clone(), |delta: i32| {
            // SAFETY: this is the fixed, typed import supplied by Esky.
            unsafe { increment(delta) }
        })?;
        cx.globals().set("eskyIncrement", callback)?;
        let db_callback = Function::new(cx.clone(), |request: String| -> String {
            if request.len() > 65_536 {
                return r#"{"ok":false,"error":"SQL request too large"}"#.to_owned();
            }
            let mut response = vec![0_u8;65_536];
            // SAFETY: pointers refer to live, bounded guest allocations; host
            // validates all offsets before accessing linear memory.
            let n = unsafe { db_call(request.as_ptr(),request.len() as i32,response.as_mut_ptr(),response.len() as i32) };
            assert!((0..=65_536).contains(&n),"invalid SQL capability response");
            response.truncate(n as usize);
            String::from_utf8(response).expect("valid host JSON")
        })?;
        cx.globals().set("__eskyDbCall",db_callback)?;
        cx.eval::<(), _>(r#"
            (() => {
                const call = globalThis.__eskyDbCall;
                const stringify = JSON.stringify, parse = JSON.parse;
                delete globalThis.__eskyDbCall;
                const run = ops => {
                    const result = parse(call(stringify(ops)));
                    if (!result.ok) throw new Error(result.error);
                    return result.results;
                };
                const db = Object.freeze({
                    query: (sql, params = []) => run([{kind:"query",sql,params}])[0],
                    execute: (sql, params = []) => run([{kind:"execute",sql,params}])[0],
                    transaction: ops => run(ops)
                });
                Object.defineProperty(globalThis,"esky",{value:Object.freeze({db}),writable:false,configurable:false});
            })();
        "#)?;
        cx.eval::<String, _>(source.as_bytes())
        })();
        result.catch(&cx).map_err(|err| err.to_string())
    });
    let response = match response {
        Ok(value) => value,
        Err(message) => {
            // Diagnostics stay inside the host's bounded in-memory stderr.
            // Never forward untrusted guest exception text to production logs.
            let end = message.char_indices().nth(1024).map_or(message.len(), |(i,_)| i);
            eprintln!("guest exception: {}", &message[..end]);
            std::process::exit(1);
        }
    };
    assert!(response.len() <= 65_536, "response too large");
    std::io::stdout().write_all(response.as_bytes()).expect("write response");
}
