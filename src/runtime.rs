//! D84: the PocketBase runtime catalogue and stock binary resolution.
//!
//! The catalogue is `pocketbase.lock`, compiled in: every supported stock release, each
//! checksum-verified when the image is built and bundled read-only at
//! `<libexec>/pocketbase/<version>/pocketbase`, shared by every app on that version. Each app
//! is pinned to one exact version (`apps.pocketbase`); nothing upgrades a pin implicitly, and
//! D135 resolves custom release binaries separately under the same version pin.

use anyhow::{Context, Result, ensure};
use std::{
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::LazyLock,
};

const LOCK: &str = include_str!("../pocketbase.lock");

/// Release notes and source of a version (D62): canonical upstream, not the archived mirror.
pub const UPSTREAM: &str = "https://ganigeorgiev.com/pocketbase/pocketbase";
pub const DOCS: &str = "https://pocketbase.io/docs/";
/// D84: what existing apps ran before runtimes were pinned (the one bundled version then).
/// The pin migration gives them exactly this, never the newest.
pub const LEGACY: &str = "0.43.1";

static SUPPORTED: LazyLock<Vec<String>> = LazyLock::new(|| {
    let lock: serde_json::Value = serde_json::from_str(LOCK).expect("pocketbase.lock is JSON");
    let mut versions: Vec<String> = lock["versions"]
        .as_object()
        .expect("pocketbase.lock lists versions")
        .keys()
        .cloned()
        .collect();
    versions.sort_by_key(|v| order(v).expect("pocketbase.lock versions are x.y.z"));
    versions
});

/// `x.y.z` as a comparable key; `None` for anything else.
fn order(v: &str) -> Option<[u64; 3]> {
    let mut parts = v.split('.');
    let mut out = [0; 3];
    for slot in &mut out {
        let p = parts.next()?;
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *slot = p.parse().ok()?;
    }
    parts.next().is_none().then_some(out)
}

/// Every supported version, oldest first.
pub fn supported() -> &'static [String] {
    &SUPPORTED
}

/// The default for a new app: the newest supported version.
pub fn latest() -> &'static str {
    SUPPORTED.last().expect("the catalogue is never empty")
}

pub fn is_supported(version: &str) -> bool {
    SUPPORTED.iter().any(|v| v == version)
}

/// True when `to` is a strictly newer version than `from` (both supported).
pub fn is_upgrade(from: &str, to: &str) -> bool {
    matches!((order(from), order(to)), (Some(a), Some(b)) if b > a)
}

/// The bundled binary of one supported version, checked before every use. Fails closed: an
/// unsupported version, a missing file, a symlink, or a binary another identity could
/// rewrite is never executed.
pub fn binary(dir: &Path, version: &str) -> Result<PathBuf> {
    ensure!(
        is_supported(version),
        "PocketBase {version} is not a supported runtime of this image (D84)"
    );
    let path = dir.join(version).join("pocketbase");
    let meta = std::fs::symlink_metadata(&path)
        .with_context(|| format!("PocketBase {version} is not bundled at {}", path.display()))?;
    let mode = meta.permissions().mode();
    let owner = meta.uid();
    ensure!(
        meta.file_type().is_file() && mode & 0o111 != 0,
        "PocketBase {version} at {} is not an executable regular file",
        path.display()
    );
    ensure!(
        mode & 0o022 == 0 && (owner == 0 || owner == unsafe { libc::geteuid() }),
        "PocketBase {version} at {} is writable by another identity; refusing to run it",
        path.display()
    );
    Ok(path)
}

/// Startup: the image must bundle every catalogue version intact.
pub fn verify_all(dir: &Path) -> Result<()> {
    for v in supported() {
        binary(dir, v)?;
    }
    Ok(())
}

/// D62 references for one version.
pub fn reference(version: &str) -> serde_json::Value {
    serde_json::json!({
        "upstream": UPSTREAM,
        "release": format!("{UPSTREAM}/releases/tag/v{version}"),
        "changelog": format!("{UPSTREAM}/files/CHANGELOG.md"),
        "docs": DOCS,
        "docs_scope": "general",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogue_is_ordered_and_starts_at_the_supported_floor() {
        let v = supported();
        assert!(!v.is_empty());
        assert!(v.windows(2).all(|w| is_upgrade(&w[0], &w[1])));
        assert_eq!(latest(), v.last().unwrap());
        // D84: 0.42.0 is the oldest line the platform supports.
        assert!(v.iter().all(|x| order(x).unwrap() >= [0, 42, 0]), "{v:?}");
        // The pin migration's version stays in the catalogue (existing apps run it).
        assert!(is_supported(LEGACY));
    }

    #[test]
    fn only_exact_catalogue_versions_resolve() {
        for bad in [
            "",
            "latest",
            "v0.43.1",
            " 0.43.1",
            "0.43",
            "0.40.6",
            "../0.43.1",
            "0.43.1/x",
        ] {
            assert!(!is_supported(bad), "{bad:?}");
            assert!(binary(Path::new("/nonexistent"), bad).is_err(), "{bad:?}");
        }
        assert!(!is_upgrade("0.43.1", "0.43.1"));
        assert!(!is_upgrade("0.43.1", "0.42.3"));
        assert!(is_upgrade("0.42.3", "0.43.1"));
        assert!(is_upgrade("0.9.0", "0.10.0"));
    }

    #[test]
    fn a_writable_or_linked_binary_is_refused() {
        let dir = std::env::temp_dir().join(format!("rt-{}", std::process::id()));
        let v = latest();
        std::fs::create_dir_all(dir.join(v)).unwrap();
        let bin = dir.join(v).join("pocketbase");
        std::fs::write(&bin, b"#!/bin/true\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(binary(&dir, v).is_ok());
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o757)).unwrap();
        assert!(binary(&dir, v).is_err(), "world-writable");
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(binary(&dir, v).is_err(), "not executable");
        std::fs::remove_file(&bin).unwrap();
        std::os::unix::fs::symlink("/bin/true", &bin).unwrap();
        assert!(binary(&dir, v).is_err(), "symlink");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
