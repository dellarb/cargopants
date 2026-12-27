//! D84: the PocketBase runtime catalogue and stock binary resolution.
//!
//! The catalogue is `pocketbase.lock`, compiled in: every supported stock release and the
//! upstream SHA-256 of its zip. No binary ships in the image (D137): each is downloaded when
//! first needed into the gateway-owned cache `<data>/runtimes/<arch>/<version>/pocketbase`,
//! verified against the lock before extraction, and shared by every app on that version.
//! Nothing is ever removed from the cache. Each app is pinned to one exact version
//! (`apps.pocketbase`); nothing upgrades a pin implicitly, and D135 resolves custom release
//! binaries separately under the same version pin.

use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io::Write,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};

/// The cache directory below the data directory (kept traversable for app identities).
pub const CACHE_DIR: &str = "runtimes";
/// Upper bounds on a release zip and the binary inside it (today about 15 and 45 MiB).
const ZIP_MAX: u64 = 256 << 20;
pub const BINARY_MAX: u64 = 512 << 20;

const LOCK: &str = include_str!("../pocketbase.lock");

/// Release notes and source of a version (D62): canonical upstream, not the archived mirror.
pub const UPSTREAM: &str = "https://ganigeorgiev.com/pocketbase/pocketbase";
pub const DOCS: &str = "https://pocketbase.io/docs/";
/// D84: what existing apps ran before runtimes were pinned (the one bundled version then).
/// The pin migration gives them exactly this, never the newest.
pub const LEGACY: &str = "0.43.1";

static PINNED: LazyLock<serde_json::Value> =
    LazyLock::new(|| serde_json::from_str(LOCK).expect("pocketbase.lock is JSON"));

static SUPPORTED: LazyLock<Vec<String>> = LazyLock::new(|| {
    let mut versions: Vec<String> = PINNED["versions"]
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

/// This server's architecture as the lock and upstream name it.
pub fn arch() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "amd64"
    }
}

/// Where a release zip is downloaded from, in order: the project's mirror, then the official
/// location of the same files (D138). `{version}` and `{arch}` are to be filled in.
pub fn sources() -> Vec<String> {
    ["mirror", "url"]
        .iter()
        .map(|k| {
            PINNED[*k]
                .as_str()
                .expect("pocketbase.lock has its download locations")
                .to_string()
        })
        .collect()
}

/// The cached binary of one supported version, checked before every use. Fails closed: an
/// unsupported version, a missing file, a symlink, or a binary another identity could
/// rewrite is never executed.
pub fn binary(dir: &Path, version: &str) -> Result<PathBuf> {
    ensure!(
        is_supported(version),
        "PocketBase {version} is not a supported runtime of this image (D84)"
    );
    let path = dir.join(version).join("pocketbase");
    let meta = std::fs::symlink_metadata(&path)
        .with_context(|| format!("PocketBase {version} is not cached at {}", path.display()))?;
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

/// The cached binary, downloaded first when it is missing (D137). Concurrent callers share one
/// download, and it runs on its own task so a dropped request does not abandon it.
pub async fn ensure_cached(dir: &Path, urls: &[String], version: &str) -> Result<PathBuf> {
    ensure!(
        is_supported(version),
        "PocketBase {version} is not a supported runtime of this image (D84)"
    );
    if let Ok(path) = binary(dir, version) {
        return Ok(path);
    }
    let digest = PINNED["versions"][version][arch()]
        .as_str()
        .with_context(|| format!("no pinned checksum for PocketBase {version} on {}", arch()))?;
    let urls = urls
        .iter()
        .map(String::as_str)
        .map(|u| u.replace("{version}", version).replace("{arch}", arch()))
        .collect();
    fetch(dir.to_owned(), urls, version.to_owned(), digest.to_owned()).await
}

async fn fetch(
    dir: PathBuf,
    urls: Vec<String>,
    version: String,
    digest: String,
) -> Result<PathBuf> {
    /// Per cache entry: the lock of its one download, holding when and why the last one failed.
    type Attempt = Arc<tokio::sync::Mutex<Option<(Instant, String)>>>;
    static LOCKS: LazyLock<Mutex<HashMap<PathBuf, Attempt>>> = LazyLock::new(Default::default);
    let asked = Instant::now();
    let lock = LOCKS
        .lock()
        .expect("download locks")
        .entry(dir.join(&version))
        .or_default()
        .clone();
    tokio::spawn(async move {
        let mut failed = lock.lock_owned().await;
        if let Ok(path) = binary(&dir, &version) {
            return Ok(path);
        }
        // A download that failed while this caller waited for it is this caller's answer:
        // queued requests never repeat it against upstream.
        if let Some((at, why)) = failed.as_ref()
            && *at >= asked
        {
            anyhow::bail!("{why}");
        }
        let zip = dir.join(format!(".{version}.zip.part"));
        let part = dir.join(format!(".{version}.bin.part"));
        // Each location is held to the same pinned checksum; the next is tried only when one
        // fails.
        let mut why = Vec::new();
        let mut installed = None;
        for url in &urls {
            eprintln!("PocketBase {version}: downloading {url}");
            let result = install(&dir, url, &version, &digest, &zip, &part).await;
            let _ = std::fs::remove_file(&zip);
            let _ = std::fs::remove_file(&part);
            match result {
                Ok(path) => {
                    eprintln!("PocketBase {version}: checksum verified and cached");
                    installed = Some(path);
                    break;
                }
                Err(e) => {
                    eprintln!("PocketBase {version}: download failed: {e:#}");
                    why.push(format!("{e:#}"));
                }
            }
        }
        let result = installed.with_context(|| {
            format!(
                "PocketBase {version} could not be downloaded: {}",
                why.join("; ")
            )
        });
        *failed = result
            .as_ref()
            .err()
            .map(|e| (Instant::now(), format!("{e:#}")));
        result
    })
    .await
    .context("PocketBase download task")?
}

/// A directory app identities may pass through but not write.
fn open_dir(path: &Path, mode: u32) -> Result<()> {
    std::fs::create_dir_all(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
    Ok(())
}

async fn install(
    dir: &Path,
    url: &str,
    version: &str,
    digest: &str,
    zip: &Path,
    part: &Path,
) -> Result<PathBuf> {
    open_dir(dir.parent().context("cache directory")?, 0o711)?;
    open_dir(dir, 0o711)?;
    let mut response = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        // A stalled location must not keep the next one waiting for the whole limit.
        .read_timeout(Duration::from_secs(30))
        .timeout(Duration::from_secs(300))
        .build()?
        .get(url)
        .send()
        .await?
        .error_for_status()?;
    let mut file = std::fs::File::create(zip)?;
    let (mut hash, mut size) = (Sha256::new(), 0u64);
    while let Some(chunk) = response.chunk().await? {
        size += chunk.len() as u64;
        ensure!(size <= ZIP_MAX, "the download is larger than any release");
        hash.update(&chunk);
        file.write_all(&chunk)?;
    }
    drop(file);
    let actual: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    ensure!(
        actual == digest,
        "SHA-256 mismatch for {url}: got {actual}, pinned {digest}"
    );
    let (zip, part, target) = (zip.to_owned(), part.to_owned(), dir.join(version));
    tokio::task::spawn_blocking(move || -> Result<()> {
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&zip)?)?;
        let mut entry = archive.by_name("pocketbase")?;
        let mut out = std::fs::File::create(&part)?;
        let written = std::io::copy(
            &mut std::io::Read::take(&mut entry, BINARY_MAX + 1),
            &mut out,
        )?;
        ensure!(written <= BINARY_MAX, "the binary in the zip is too large");
        out.set_permissions(std::fs::Permissions::from_mode(0o755))?;
        out.sync_all()?;
        drop(out);
        open_dir(&target, 0o755)?;
        std::fs::rename(&part, target.join("pocketbase"))?;
        std::fs::File::open(&target)?.sync_all()?;
        Ok(())
    })
    .await??;
    binary(dir, version)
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
        // D148: 0.41.1 is the oldest runtime the security floor supports; 0.42.3, 0.43.1 and
        // 0.43.3 stay, and the lines withdrawn for older toolchain findings are not offered.
        assert!(v.iter().all(|x| order(x).unwrap() >= [0, 41, 1]), "{v:?}");
        for gone in ["0.39.11", "0.40.6", "0.43.2"] {
            assert!(!is_supported(gone), "{gone}");
        }
        // Each listed release has both architecture pins and nothing else in the lock.
        assert!(
            PINNED.get("archives").is_none(),
            "no archived fallback location"
        );
        for x in v {
            assert!(PINNED["versions"][x]["amd64"].is_string(), "{x}");
            assert!(PINNED["versions"][x]["arm64"].is_string(), "{x}");
        }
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
            "0.41",
            "0.39.7",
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

    /// A loopback server answering every request with `status` and `body`, counting them.
    async fn serve(status: u16, body: Vec<u8>) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/pb.zip", listener.local_addr().unwrap());
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = hits.clone();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let _ = s.read(&mut [0; 4096]).await;
                let head = format!(
                    "HTTP/1.1 {status} x\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(head.as_bytes()).await;
                let _ = s.write_all(&body).await;
            }
        });
        (url, hits)
    }

    fn release_zip() -> (Vec<u8>, String) {
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        w.start_file("pocketbase", zip::write::SimpleFileOptions::default())
            .unwrap();
        w.write_all(b"#!/bin/true\n").unwrap();
        let zip = w.finish().unwrap().into_inner();
        let digest = Sha256::digest(&zip)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        (zip, digest)
    }

    fn entries(dir: &Path) -> usize {
        std::fs::read_dir(dir).map(|d| d.count()).unwrap_or(0)
    }

    #[tokio::test]
    async fn concurrent_requests_download_once_and_the_cache_is_reused_offline() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("runtimes").join(arch());
        let (zip, digest) = release_zip();
        let (url, hits) = serve(200, zip).await;
        let v = latest().to_string();
        let get = |url: &str| fetch(dir.clone(), vec![url.into()], v.clone(), digest.clone());
        let (a, b, c) = tokio::join!(get(&url), get(&url), get(&url));
        let path = a.unwrap();
        assert_eq!((b.unwrap(), c.unwrap()), (path.clone(), path.clone()));
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(std::fs::read(&path).unwrap(), b"#!/bin/true\n");
        assert_eq!(entries(&dir), 1, "no temporary file stays");
        // Nothing listens here: a cached runtime needs no network.
        let offline = ensure_cached(&dir, &["http://127.0.0.1:1/x".into()], &v).await;
        assert_eq!(offline.unwrap(), path);
    }

    #[tokio::test]
    async fn a_bad_checksum_or_failed_download_installs_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("runtimes").join(arch());
        let v = latest();
        let (zip, _) = release_zip();
        // The real pinned digest against other bytes.
        let (url, _) = serve(200, zip.clone()).await;
        let e = ensure_cached(&dir, std::slice::from_ref(&url), v)
            .await
            .unwrap_err();
        assert!(format!("{e:#}").contains("SHA-256 mismatch"), "{e:#}");
        let (url, hits) = serve(404, Vec::new()).await;
        let urls = [url];
        let (a, b, c) = tokio::join!(
            ensure_cached(&dir, &urls, v),
            ensure_cached(&dir, &urls, v),
            ensure_cached(&dir, &urls, v)
        );
        assert!(a.is_err() && b.is_err() && c.is_err());
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        // A later request tries again.
        assert!(ensure_cached(&dir, &urls, v).await.is_err());
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(
            ensure_cached(&dir, &["http://127.0.0.1:1/x".into()], v)
                .await
                .is_err()
        );
        assert!(binary(&dir, v).is_err());
        assert_eq!(entries(&dir), 0);
    }

    #[tokio::test]
    async fn upstream_is_used_only_when_the_mirror_fails_and_is_held_to_the_same_checksum() {
        use std::sync::atomic::Ordering::SeqCst;
        let (zip, digest) = release_zip();
        let mut altered = zip.clone();
        altered.push(0);
        let v = latest().to_string();
        // (mirror status, mirror body, upstream body, installs, upstream requests)
        for (status, mirror, upstream, ok, asked) in [
            (200, zip.clone(), zip.clone(), true, 0),
            (404, Vec::new(), zip.clone(), true, 1),
            (200, altered.clone(), zip.clone(), true, 1),
            (404, Vec::new(), altered.clone(), false, 1),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path().join("runtimes").join(arch());
            let (first, _) = serve(status, mirror).await;
            let (second, hits) = serve(200, upstream).await;
            let got = fetch(dir.clone(), vec![first, second], v.clone(), digest.clone()).await;
            assert_eq!((got.is_ok(), hits.load(SeqCst)), (ok, asked), "{got:?}");
            assert_eq!(entries(&dir), usize::from(ok), "nothing unverified stays");
        }
    }

    #[test]
    fn the_mirror_is_tried_first_and_upstream_second() {
        let s = sources();
        assert_eq!(s.len(), 2);
        assert!(s[0].starts_with("https://github.com/"), "{s:?}");
        assert!(s[1].starts_with("https://ganigeorgiev.com/"), "{s:?}");
    }

    /// D148: a version withdrawn from the catalogue is refused before any download is tried.
    #[tokio::test]
    async fn a_withdrawn_version_is_refused_before_any_download() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("runtimes").join(arch());
        let (zip, _) = release_zip();
        let (url, hits) = serve(200, zip).await;
        for gone in ["0.39.11", "0.40.6", "0.43.2"] {
            assert!(!is_supported(gone), "{gone}");
            let e = ensure_cached(&dir, std::slice::from_ref(&url), gone)
                .await
                .unwrap_err();
            assert!(
                format!("{e:#}").contains("not a supported runtime"),
                "{e:#}"
            );
        }
        assert_eq!(
            hits.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "no request"
        );
        assert_eq!(entries(&dir), 0);
    }

    /// D148: 0.41.1 is the floor and 0.43.3 the default; every listed version has both
    /// architecture pins and the real download paths are proven by `scripts/fetch-pocketbase.sh`.
    #[test]
    fn the_floor_and_the_current_line_are_the_whole_catalogue() {
        assert_eq!(supported(), ["0.41.1", "0.42.3", "0.43.1", "0.43.3"]);
        assert_eq!(latest(), "0.43.3");
        assert!(is_supported(LEGACY));
        for v in supported() {
            for arch in ["amd64", "arm64"] {
                let digest = PINNED["versions"][v][arch].as_str().unwrap();
                assert_eq!(digest.len(), 64, "{v} {arch}");
            }
        }
        assert!(sources()[0].starts_with("https://github.com/"));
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
