//! Trusted engine adapter, compiled to wasm32-wasip1, never native to the host.
//! Only this adapter is compiled; application scripts are input data.
use rquickjs::{Context, Function, Runtime};
use std::io::{Read, Write};

#[link(wasm_import_module = "esky")]
unsafe extern "C" {
    fn increment(delta: i32) -> i32;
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
    let response = context.with(|cx| -> rquickjs::Result<String> {
        // No filesystem/module loader, node compatibility, raw sockets, or
        // host paths. Only the explicitly linked SQL capability is installed.
        let callback = Function::new(cx.clone(), |delta: i32| {
            // SAFETY: this is the fixed, typed import supplied by Esky.
            unsafe { increment(delta) }
        })?;
        cx.globals().set("eskyIncrement", callback)?;
        cx.eval::<String, _>(source.as_bytes())
    }).expect("guest script must return a string");
    assert!(response.len() <= 65_536, "response too large");
    std::io::stdout().write_all(response.as_bytes()).expect("write response");
}
