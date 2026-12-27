//! D135. One immutable, non-executable artifact per custom release. Only the
//! gateway can materialize a launch copy, under the app's operation lock.
use crate::{
    platform::{Platform, checked_dir},
    release::Manifest,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

pub const FILE: &str = "pb_runtime/pocketbase";
pub const ARCHIVED: &str = "release/pb_runtime/pocketbase";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    kind: String,
    architecture: String,
    pub sha256: String,
}
pub fn declared(s: &str) -> bool {
    serde_json::from_str::<Manifest>(s).is_ok_and(|m| m.runtime.is_some())
}

impl Platform {
    /// The server gate: the environment opt-in and per-app identities.
    pub fn custom_gate(&self) -> bool {
        self.isolation.identities && self.cfg.custom_runtime
    }

    /// The gate and the host switch, read live.
    pub fn custom_available(&self) -> bool {
        self.custom_gate()
            && self
                .db
                .with(|c| crate::db::host_allows_custom_runtimes(c).unwrap_or(false))
    }

    /// Effective policy for one app, read live so a change applies to the next check.
    /// An unreadable policy refuses.
    pub fn custom_allowed(&self, uuid: &str) -> bool {
        self.custom_gate()
            && self
                .db
                .with(|c| crate::db::custom_runtime_enabled(c, uuid).unwrap_or(false))
    }

    /// Stop the app's custom worker if the policy no longer allows it. Call after the
    /// change is committed. Every launch and provisioning holds the operation lock or
    /// the worker slot, so holding both waits them out; later ones see the new policy.
    pub async fn stop_disallowed_custom(&self, id: &str) -> Result<(), crate::error::ApiError> {
        let app = self.app_row(id).await?;
        let rt = self.runtime_for(id, app.port);
        let _op = rt.op_lock.lock().await;
        let mut slot = rt.worker.lock().await;
        if slot.as_ref().is_some_and(|w| w.custom) && !self.custom_allowed(&app.app_uuid) {
            self.drain(&rt).await;
            if let Some(w) = slot.take() {
                drop(self.stop_worker(&rt, w, "custom_runtime_disabled").await);
            }
        }
        Ok(())
    }
}

// Go 1.18+ inline build info. Read only the two length-delimited strings
// following the 32-byte header in the writable load segment.
fn go_string<'a>(src: &mut &'a [u8]) -> Option<&'a [u8]> {
    let mut len = 0usize;
    for shift in [0, 7, 14, 21, 28] {
        let (&byte, rest) = src.split_first()?;
        *src = rest;
        len |= usize::from(byte & 127) << shift;
        if byte < 128 {
            let (value, rest) = src.split_at_checked(len)?;
            *src = rest;
            return Some(value);
        }
    }
    None
}
fn go_module(data: &[u8]) -> Option<&str> {
    let magic = b"\xff Go buildinf:";
    let pos = (0..data.len().min(65536))
        .step_by(16)
        .find(|&i| data[i..].starts_with(magic))?;
    let header = data.get(pos..pos + 32)?;
    if header[14..16] != [8, 2] {
        return None;
    }
    let mut rest = &data[pos + 32..];
    go_string(&mut rest)?;
    let modules = go_string(&mut rest)?;
    std::str::from_utf8(modules.get(16..modules.len().checked_sub(16)?)?).ok()
}

/// Why the build information does not match, in words the packager can act on.
fn check_module(text: &str, version: &str) -> Result<()> {
    let mut found = false;
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let mut fields = line.split('\t');
        if matches!(fields.next(), Some("mod" | "dep"))
            && matches!(
                fields.next(),
                Some("ganigeorgiev.com/pocketbase/pocketbase" | "github.com/pocketbase/pocketbase")
            )
        {
            ensure!(!found, "the runtime lists the PocketBase module twice");
            ensure!(
                !lines.peek().is_some_and(|l| l.starts_with("=>\t")),
                "the runtime replaces the PocketBase module; build with the upstream module"
            );
            let built = fields.next().and_then(|v| v.strip_prefix('v'));
            ensure!(
                built == Some(version),
                "the runtime was built with PocketBase {}, but the manifest declares {version}",
                built.unwrap_or("of an unknown version")
            );
            found = true;
        }
    }
    ensure!(found, "the runtime does not include the PocketBase module");
    ensure!(
        text.lines().any(|l| l == "build\tGOOS=linux"),
        "the runtime was not built with GOOS=linux"
    );
    Ok(())
}

fn validate(bytes: &[u8], a: &Artifact, version: &str) -> Result<()> {
    let (arch, machine) = match std::env::consts::ARCH {
        "x86_64" => ("amd64", 62),
        "aarch64" => ("arm64", 183),
        _ => anyhow::bail!("unsupported host architecture"),
    };
    ensure!(
        a.kind == "custom" && a.architecture == arch,
        "expected a custom Linux {arch} runtime"
    );
    ensure!(
        format!("{:x}", Sha256::digest(bytes)) == a.sha256,
        "custom runtime digest mismatch"
    );
    ensure!(
        bytes.len() >= 64
            && bytes.starts_with(b"\x7fELF\x02\x01\x01")
            && matches!(bytes[7], 0 | 3)
            && bytes[16..20] == [2, 0, machine, 0],
        "expected a static Linux {arch} ELF executable (build with CGO_ENABLED=0 GOOS=linux GOARCH={arch})"
    );
    let word = |s: &[u8]| u64::from_le_bytes(s[..8].try_into().unwrap());
    let entry = word(&bytes[24..]);
    let offset = word(&bytes[32..]) as usize;
    let count = u16::from_le_bytes([bytes[56], bytes[57]]) as usize;
    ensure!(
        bytes[54..56] == [56, 0] && count <= 1024,
        "invalid program headers"
    );
    let table = bytes
        .get(offset..)
        .and_then(|s| s.get(..count * 56))
        .context("truncated program headers")?;
    let mut executable = false;
    let mut module = None;
    for p in table.chunks_exact(56) {
        let kind = u32::from_le_bytes(p[..4].try_into()?);
        ensure!(
            !matches!(kind, 2 | 3),
            "dynamic runtimes are unsupported (build with CGO_ENABLED=0)"
        );
        if kind != 1 {
            continue;
        }
        let len = word(&p[32..]);
        let segment = bytes
            .get(word(&p[8..]) as usize..)
            .and_then(|s| s.get(..len as usize))
            .context("invalid load segment")?;
        ensure!(len <= word(&p[40..]), "invalid load size");
        if p[4] & 1 != 0 && entry.checked_sub(word(&p[16..])).is_some_and(|v| v < len) {
            executable = true;
        }
        if p[4] & 3 == 2 {
            module = module.or_else(|| go_module(segment));
        }
    }
    ensure!(executable, "the runtime has no executable entry point");
    check_module(
        module.context("the runtime has no Go build information")?,
        version,
    )
}

fn read(root: &Path, m: &Manifest) -> Result<Vec<u8>> {
    checked_dir(&root.join("pb_runtime"))?;
    let f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(root.join(FILE))?;
    let meta = f.metadata()?;
    let limit = crate::release::LIMITS.file_bytes;
    ensure!(
        meta.is_file()
            && meta.uid() == unsafe { libc::geteuid() }
            && meta.mode() & 0o7777 == 0o400
            && meta.len() <= limit,
        "unsafe custom runtime file"
    );
    let mut bytes = Vec::new();
    f.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 == meta.len(), "runtime size changed");
    validate(
        &bytes,
        m.runtime.as_ref().context("missing runtime declaration")?,
        &m.pocketbase,
    )?;
    Ok(bytes)
}
pub fn validate_tree(root: &Path, m: &Manifest) -> Result<()> {
    if m.runtime.is_some() {
        read(root, m)?;
    } else {
        ensure!(
            !root.join("pb_runtime").try_exists()?,
            "unexpected runtime directory"
        );
    }
    Ok(())
}

pub struct Binary(pub PathBuf, pub bool);
impl Drop for Binary {
    fn drop(&mut self) {
        if self.1 {
            let _ = fs::remove_file(&self.0);
        }
    }
}
pub fn materialize(root: &Path, tmp: &Path, m: &Manifest) -> Result<Binary> {
    let bytes = read(root, m)?;
    let path = checked_dir(tmp)?.join(format!(
        "staging-launch-{}",
        crate::crypto::random_hex::<12>()
    ));
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    let binary = Binary(path, true);
    f.write_all(&bytes)?;
    f.set_permissions(fs::Permissions::from_mode(0o555))?;
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(binary.0.as_os_str().as_bytes())?;
    // Check the actual mount before launching the sandbox, including noexec.
    ensure!(
        unsafe { libc::access(name.as_ptr(), libc::X_OK) } == 0,
        "the app data mount must allow custom runtime execution"
    );
    Ok(binary)
}

pub async fn round_trip(p: &Platform, port: u16, email: &str, password: &str) -> Result<()> {
    use serde_json::{Value, json};
    async fn call(req: reqwest::RequestBuilder) -> Result<Value> {
        let mut response = req.send().await?;
        ensure!(
            response.status().is_success(),
            "PocketBase probe request failed"
        );
        let mut data = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            ensure!(
                data.len() + chunk.len() <= 65536,
                "oversized probe response"
            );
            data.extend_from_slice(&chunk);
        }
        Ok(serde_json::from_slice(&data)?)
    }
    let base = format!("http://127.0.0.1:{port}/api/collections");
    let auth = call(
        p.client
            .post(format!("{base}/_superusers/auth-with-password"))
            .json(&json!({"identity":email,"password":password})),
    )
    .await?;
    let token = auth["token"].as_str().context("missing PocketBase token")?;
    call(p.client.post(&base).bearer_auth(token).json(
        &json!({"name":"runtimeprobe","type":"base","fields":[{"name":"message","type":"text"}]}),
    ))
    .await?;
    let records = format!("{base}/runtimeprobe/records");
    let message = crate::crypto::random_hex::<16>();
    let record = call(
        p.client
            .post(&records)
            .bearer_auth(token)
            .json(&json!({"message":message})),
    )
    .await?;
    let id = record["id"].as_str().context("missing probe record")?;
    ensure!(
        !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric()),
        "invalid probe record"
    );
    let stored = call(p.client.get(format!("{records}/{id}")).bearer_auth(token)).await?;
    ensure!(
        stored["message"] == message,
        "PocketBase probe record mismatch"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(lines: &str) -> Vec<u8> {
        let mut blob = b"\xff Go buildinf:\x08\x02".to_vec();
        blob.resize(32, 0);
        let text = format!("{lines}\nbuild\tGOOS=linux\n");
        assert!(text.len() + 32 < 128);
        blob.extend([1, b'v', (text.len() + 32) as u8]);
        blob.extend([0; 16]);
        blob.extend(text.as_bytes());
        blob.extend([0; 16]);
        blob
    }

    #[test]
    fn custom_module_requires_exact_unreplaced_dependency() {
        let dep = "dep\tganigeorgiev.com/pocketbase/pocketbase\tv0.43.1\th1:abc";
        let check = |blob: &[u8], version| {
            check_module(go_module(blob).context("no build information")?, version)
        };
        let why = |lines: &str, version| check(&info(lines), version).unwrap_err().to_string();
        let valid = info(dep);
        assert!(check(&valid, "0.43.1").is_ok());
        assert!(why(dep, "0.42.0").contains("built with PocketBase 0.43.1"));
        assert!(why(&format!("{dep}\n=>\t./fork"), "0.43.1").contains("replaces"));
        assert!(why("dep\texample.com/random\tv0.43.1", "0.43.1").contains("does not include"));
        for len in 0..valid.len() {
            assert!(check(&valid[..len], "0.43.1").is_err());
        }
    }
}
