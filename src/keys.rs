//! API key material (D4): `<KEY_TOKEN_PREFIX>_` + 43 base64url characters (32 random
//! bytes). Only the SHA-256 of the token is stored; the token is shown once.

use crate::{crypto::random, naming::KEY_TOKEN_PREFIX};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use sha2::{Digest, Sha256};

pub fn new_token() -> String {
    format!("{KEY_TOKEN_PREFIX}_{}", B64.encode(random::<32>()))
}

pub fn hash(token: &str) -> String {
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// `k_` + 16 chars of `[a-z0-9]`, drawn without modulo bias.
pub fn new_key_id() -> String {
    const ALPHABET: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut id = String::from("k_");
    while id.len() < 18 {
        for b in random::<32>() {
            if b < 252 && id.len() < 18 {
                id.push(ALPHABET[(b % 36) as usize] as char);
            }
        }
    }
    id
}

pub fn valid_key_id(s: &str) -> bool {
    s.len() == 18
        && s.starts_with("k_")
        && s[2..]
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// Cheap shape check so garbage never reaches the DB.
pub fn plausible_token(t: &str) -> bool {
    t.len() <= 512 && t.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_have_the_documented_shape_and_are_unique() {
        let t = new_token();
        let (prefix, body) = t.split_once('_').unwrap();
        assert_eq!(prefix, KEY_TOKEN_PREFIX);
        assert_eq!(body.len(), 43);
        assert!(
            body.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        );
        assert_ne!(t, new_token());
    }

    #[test]
    fn hash_is_sha256_hex() {
        assert_eq!(
            hash("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn key_ids() {
        for _ in 0..50 {
            assert!(valid_key_id(&new_key_id()));
        }
        assert!(
            !valid_key_id("k_short")
                && !valid_key_id("x_aaaaaaaaaaaaaaaa")
                && !valid_key_id("k_AAAAAAAAAAAAAAAA")
        );
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum AppPermission {
    /// D85: upload immutable release bundles; never runs them.
    UploadReleases = 64,
    Deploy = 1,
    DataAccess = 2,
}

#[derive(Clone, Copy, Default, serde::Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppPermissions {
    upload_releases: bool,
    deploy: bool,
    data_access: bool,
}

impl AppPermissions {
    // An explicit empty object must survive storage as a granular key.
    pub const GRANULAR: u8 = 1 << 5;

    /// D85: what a key issued without an explicit permission set holds, and what a created
    /// app grants its creating key: the Deploy bundle, which now includes Upload Releases.
    pub const DEPLOY_BUNDLE: u8 = AppPermission::Deploy as u8 | AppPermission::UploadReleases as u8;

    pub fn bits(self) -> u8 {
        u8::from(self.upload_releases) << 6
            | u8::from(self.deploy)
            | u8::from(self.data_access) << 1
    }

    pub fn from_bits(bits: u8) -> Self {
        use AppPermission::*;
        Self {
            upload_releases: bits & UploadReleases as u8 != 0,
            deploy: bits & Deploy as u8 != 0,
            data_access: bits & DataAccess as u8 != 0,
        }
    }
}
