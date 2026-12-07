//! Keep the build-time compiler and runtime loader configuration identical.
pub fn config(target: &str) -> wasmtime::Result<wasmtime::Config> {
    let mut config = wasmtime::Config::new();
    // Explicit target disables automatic use of builder CPU extensions.
    // The artifact must run on baseline hardware for the target architecture.
    config.target(target)?;
    config.consume_fuel(true);
    Ok(config)
}
