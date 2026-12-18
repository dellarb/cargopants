// Exposes the pinned rxing release to the worker as `RXING_VERSION`, read from this crate's
// Cargo.lock (the review lock: rxing.lock records the same version and a unit test in
// src/extensions/mod.rs keeps them equal).
use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=Cargo.lock");
    let lock = std::fs::read_to_string(
        Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("Cargo.lock"),
    )
    .unwrap_or_default();
    let version = lock
        .split("[[package]]")
        .find(|b| b.contains("name = \"rxing\""))
        .and_then(|b| {
            b.lines()
                .find_map(|l| l.trim().strip_prefix("version = \"")?.strip_suffix('"'))
        })
        .unwrap_or("0.0.0");
    println!("cargo:rustc-env=RXING_VERSION={version}");
}
