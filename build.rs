#[path = "src/engine_config.rs"]
mod engine_config;

fn main() {
    println!("cargo:rerun-if-changed=src/engine_config.rs");
    if std::env::var_os("CARGO_FEATURE_JS_PROBE").is_none() {
        return;
    }
    let target = std::env::var("TARGET").expect("Cargo target");
    let guest = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap())
        .join("guest/target/wasm32-wasip1/release/esky-js-guest.wasm");
    println!("cargo:rerun-if-changed={}", guest.display());
    println!("cargo:rustc-env=ESKY_BUILD_TARGET={target}");
    let config = engine_config::config(&target).expect("configure AOT");
    let engine = wasmtime::Engine::new(&config).expect("AOT engine");
    let wasm = std::fs::read(&guest).expect("run bash scripts/build-js-guest.sh first");
    let compiled = engine.precompile_module(&wasm).expect("compile trusted QuickJS guest");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(out.join("esky-js-guest.cwasm"), compiled).expect("write AOT guest");
}
