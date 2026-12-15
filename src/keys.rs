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

/// D60: the most apps one multi-app key may name. A bounded, explicit list keeps the
/// credential reviewable and the scope response small; there is no wildcard.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum AppPermission {
    /// D85: upload immutable release bundles; never runs them.
    UploadReleases = 64,
    Deploy = 1,
    ReadRecords = 2,
    EditRecords = 4,
    ManageUsers = 8,
    AdministerApp = 16,
}

#[derive(Clone, Copy, Default, serde::Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppPermissions {
    upload_releases: bool,
    deploy: bool,
    read_records: bool,
    edit_records: bool,
    manage_users: bool,
    administer_app: bool,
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
            | u8::from(self.read_records) << 1
            | u8::from(self.edit_records) << 2
            | u8::from(self.manage_users) << 3
            | u8::from(self.administer_app) << 4
    }

    /// D69: Administer this app is the full per-app grant. It holds every ordinary grant on
    /// the app, so enforcement and discovery both read this expansion; the stored bits stay
    /// exactly what the issuer chose, and the other four switches never imply Administer.
    pub fn effective_bits(bits: u8) -> u8 {
        const ALL: u8 = AppPermission::UploadReleases as u8
            | AppPermission::Deploy as u8
            | AppPermission::ReadRecords as u8
            | AppPermission::EditRecords as u8
            | AppPermission::ManageUsers as u8
            | AppPermission::AdministerApp as u8;
        if bits & AppPermission::AdministerApp as u8 != 0 {
            bits | ALL
        } else {
            bits
        }
    }

    pub fn from_bits(bits: u8) -> Self {
        use AppPermission::*;
        Self {
            upload_releases: bits & UploadReleases as u8 != 0,
            deploy: bits & Deploy as u8 != 0,
            read_records: bits & ReadRecords as u8 != 0,
            edit_records: bits & EditRecords as u8 != 0,
            manage_users: bits & ManageUsers as u8 != 0,
            administer_app: bits & AdministerApp as u8 != 0,
        }
    }
}
