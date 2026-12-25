//! Secret-variable encryption (D12): XChaCha20-Poly1305, random 24-byte nonce,
//! AAD = `app_id || 0x00 || name`. A non-empty operator-supplied key wins; otherwise
//! the key persisted in the data dir is loaded, or generated exactly once on a
//! genuinely fresh install. Existing key material is never regenerated or
//! overwritten, and a wrong or missing key fails the start before anything is read,
//! written or rewritten (see docs/reference/credentials.md).

use anyhow::{Result, bail, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
use std::{fs::OpenOptions, io::Write, os::unix::fs::OpenOptionsExt, path::Path};

pub struct Crypto {
    cipher: XChaCha20Poly1305,
}

const CHECK_PLAINTEXT: &[u8] = b"platform-key-check-v1";
const CHECK_AAD: &[u8] = b"key-check";

pub fn random<const N: usize>() -> [u8; N] {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf).expect("OS random source");
    buf
}

/// `N` random bytes as lowercase hex (`2 * N` characters).
pub fn random_hex<const N: usize>() -> String {
    random::<N>().iter().map(|b| format!("{b:02x}")).collect()
}

pub fn parse_key(text: &str) -> Result<[u8; 32]> {
    let raw = B64
        .decode(text.trim().trim_end_matches('='))
        .map_err(|_| anyhow::anyhow!("not base64url"))?;
    raw.try_into()
        .map_err(|_| anyhow::anyhow!("must decode to exactly 32 bytes"))
}

pub fn aad(app_id: &str, name: &str) -> Vec<u8> {
    let mut a = Vec::with_capacity(app_id.len() + name.len() + 1);
    a.extend_from_slice(app_id.as_bytes());
    a.push(0);
    a.extend_from_slice(name.as_bytes());
    a
}

impl Crypto {
    pub fn new(key: &[u8; 32]) -> Crypto {
        Crypto {
            cipher: XChaCha20Poly1305::new(key.into()),
        }
    }

    /// `nonce || ciphertext+tag`.
    pub fn seal(&self, plaintext: &[u8], aad: &[u8]) -> Vec<u8> {
        let nonce: [u8; 24] = random();
        let mut out = nonce.to_vec();
        out.extend(
            self.cipher
                .encrypt(
                    XNonce::from_slice(&nonce),
                    Payload {
                        msg: plaintext,
                        aad,
                    },
                )
                .expect("XChaCha20-Poly1305 encryption cannot fail for in-memory input"),
        );
        out
    }

    pub fn open(&self, sealed: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
        ensure!(sealed.len() >= 24 + 16, "sealed value too short");
        let (nonce, ct) = sealed.split_at(24);
        self.cipher
            .decrypt(XNonce::from_slice(nonce), Payload { msg: ct, aad })
            .map_err(|_| anyhow::anyhow!("decryption failed"))
    }

    /// Value stored in the DB to detect a wrong key before anything is read or written.
    pub fn check_value(&self) -> Vec<u8> {
        self.seal(CHECK_PLAINTEXT, CHECK_AAD)
    }

    pub fn verify_check_value(&self, stored: &[u8]) -> bool {
        self.open(stored, CHECK_AAD)
            .is_ok_and(|p| p == CHECK_PLAINTEXT)
    }
}

/// Where the key came from; decides what a missing key means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySource {
    Env,
    File,
}

impl KeySource {
    /// How the key is named in operator-facing messages, never its value.
    pub fn describe(&self, file: &Path) -> String {
        match self {
            KeySource::Env => format!("the {} value", crate::config::var_name("ENCRYPTION_KEY")),
            KeySource::File => format!("the {} file", file.display()),
        }
    }
}

/// Resolve the key. `secrets_exist` is true when the DB holds a key check value or any
/// encrypted value: then a missing key file is a hard error and nothing is generated.
/// A supplied key is authoritative and is never written anywhere.
pub fn load_or_create_key(
    env_key: Option<[u8; 32]>,
    file: &Path,
    secrets_exist: bool,
) -> Result<([u8; 32], KeySource)> {
    if let Some(k) = env_key {
        return Ok((k, KeySource::Env));
    }
    match std::fs::read_to_string(file) {
        Ok(text) => {
            let k = parse_key(&text).map_err(|e| {
                anyhow::anyhow!(
                    "{} holds a malformed key ({e}); it must be 32 bytes of base64url text. \
                     Restore the file from your private backup or supply the key through the \
                     operator variable. Nothing was changed.",
                    file.display()
                )
            })?;
            Ok((k, KeySource::File))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if secrets_exist {
                bail!(
                    "the encryption key is missing ({}) but the platform DB holds encrypted \
                     values. Restore that file from your private backup, or supply the matching \
                     key through {}. Nothing was changed: no key was generated and no data was \
                     rewritten.",
                    file.display(),
                    crate::config::var_name("ENCRYPTION_KEY")
                );
            }
            let key: [u8; 32] = random();
            write_new_key(file, &key)?;
            Ok((key, KeySource::File))
        }
        Err(e) => Err(e.into()),
    }
}

/// Publish a freshly generated key atomically: write and fsync a mode-0600 temporary
/// file in the same directory, then link it into place as `file`. `link` never replaces
/// an existing file, so a concurrent or interrupted start cannot overwrite key material;
/// a crash leaves at most an unreferenced temporary file, never a truncated key.
fn write_new_key(file: &Path, key: &[u8; 32]) -> Result<()> {
    let dir = file.parent().unwrap_or_else(|| Path::new("."));
    let tmp = dir.join(format!(
        ".{}.new-{}",
        file.file_name().and_then(|n| n.to_str()).unwrap_or("key"),
        B64.encode(random::<12>())
    ));
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    let written = f
        .write_all(B64.encode(key).as_bytes())
        .and_then(|()| f.write_all(b"\n"))
        .and_then(|()| f.sync_all());
    drop(f);
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(anyhow::anyhow!("writing {}: {e}", tmp.display()));
    }
    let linked = std::fs::hard_link(&tmp, file);
    let _ = std::fs::remove_file(&tmp);
    linked.map_err(|e| {
        anyhow::anyhow!(
            "publishing the generated encryption key as {}: {e}. Nothing was overwritten.",
            file.display()
        )
    })?;
    // Make the new directory entry durable; not every filesystem accepts fsync on a
    // directory, so a failure here is not fatal once the key itself is on disk.
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_open_round_trip_and_aad_binding() {
        let c = Crypto::new(&random());
        let sealed = c.seal(b"hunter2", &aad("notes", "SMTP_PASSWORD"));
        assert_eq!(
            c.open(&sealed, &aad("notes", "SMTP_PASSWORD")).unwrap(),
            b"hunter2"
        );
        assert!(
            c.open(&sealed, &aad("other", "SMTP_PASSWORD")).is_err(),
            "bound to app"
        );
        assert!(
            c.open(&sealed, &aad("notes", "OTHER")).is_err(),
            "bound to name"
        );
        let mut tampered = sealed.clone();
        *tampered.last_mut().unwrap() ^= 1;
        assert!(c.open(&tampered, &aad("notes", "SMTP_PASSWORD")).is_err());
        assert!(
            !sealed.windows(7).any(|w| w == b"hunter2"),
            "ciphertext hides plaintext"
        );
    }

    #[test]
    fn nonces_are_random() {
        let c = Crypto::new(&random());
        assert_ne!(c.seal(b"x", b"a"), c.seal(b"x", b"a"));
    }

    #[test]
    fn check_value_detects_a_different_key() {
        let a = Crypto::new(&random());
        let b = Crypto::new(&random());
        let stored = a.check_value();
        assert!(a.verify_check_value(&stored));
        assert!(!b.verify_check_value(&stored));
    }

    #[test]
    fn key_parsing() {
        let k: [u8; 32] = random();
        assert_eq!(parse_key(&B64.encode(k)).unwrap(), k);
        assert!(parse_key("short").is_err());
        assert!(parse_key(&B64.encode([0u8; 31])).is_err());
    }

    #[test]
    fn key_file_is_created_once_and_never_regenerated_over_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("platform.key");
        let (k1, source) = load_or_create_key(None, &f, false).unwrap();
        assert_eq!(source, KeySource::File);
        let (k2, _) = load_or_create_key(None, &f, true).unwrap();
        assert_eq!(k1, k2);
        let mode =
            std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&f).unwrap().permissions());
        assert_eq!(mode & 0o777, 0o600);
        // Atomic publication leaves no temporary file behind.
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .filter(|n| n.to_string_lossy().contains(".new-"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        let missing = dir.path().join("nope.key");
        let err = load_or_create_key(None, &missing, true)
            .unwrap_err()
            .to_string();
        assert!(err.contains("missing"), "{err}");
        assert!(err.contains("Nothing was changed"), "{err}");
        assert!(!missing.exists(), "nothing generated when secrets exist");
    }

    #[test]
    fn a_supplied_key_is_authoritative_and_never_written() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("platform.key");
        let supplied: [u8; 32] = random();
        let (k, source) = load_or_create_key(Some(supplied), &f, false).unwrap();
        assert_eq!((k, source), (supplied, KeySource::Env));
        assert!(!f.exists(), "the supplied key is not persisted");
        // A key file that exists stays untouched, even when its content cannot be parsed.
        std::fs::write(&f, "not a key").unwrap();
        assert_eq!(
            load_or_create_key(Some(supplied), &f, false).unwrap().0,
            supplied
        );
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "not a key");
        let err = load_or_create_key(None, &f, false).unwrap_err().to_string();
        assert!(err.contains("malformed"), "{err}");
        assert_eq!(
            std::fs::read_to_string(&f).unwrap(),
            "not a key",
            "a malformed key file is never overwritten"
        );
    }
}
