//! Dashboard session material and the CSRF/Origin rules (D10).
//!
//! A session token is 32 random bytes; only its hash is stored (`db::sessions`). The
//! CSRF token is derived from the session token with a domain-separated hash, so it
//! needs no storage, survives a page reload (the dashboard reads it back from
//! `GET /api/v1/info` while the HttpOnly cookie proves the session) and is useless
//! without the cookie. Nothing here reads a forwarding header: whether the browser
//! used HTTPS is answered by the `COOKIE_SECURE` setting, never by the proxy.

use crate::{
    crypto::random,
    naming::{
        ADMIN_GRANT_COOKIE_INSECURE, ADMIN_GRANT_COOKIE_SECURE, SESSION_COOKIE_INSECURE,
        SESSION_COOKIE_SECURE,
    },
};
use axum::http::{HeaderMap, header};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use sha2::{Digest, Sha256};

/// Absolute lifetime; never extended (D10).
pub const ABSOLUTE_LIFETIME_SECONDS: i64 = 7 * 24 * 3600;
/// Idle timeout (D10).
pub const IDLE_TIMEOUT_SECONDS: i64 = 24 * 3600;
/// Activity is saved at most this often, to avoid a disk write per request (D10).
pub const TOUCH_INTERVAL_SECONDS: i64 = 60;

const TOKEN_LEN: usize = 43; // 32 bytes, base64url without padding

pub fn new_token() -> String {
    B64.encode(random::<32>())
}

pub fn new_id() -> String {
    format!("s_{}", B64.encode(random::<9>()))
}

pub fn plausible_token(t: &str) -> bool {
    t.len() == TOKEN_LEN
        && t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn hash(token: &str) -> String {
    crate::keys::hash(token)
}

/// The CSRF token that belongs to a session token.
pub fn csrf_token(session_token: &str) -> String {
    let mut h = Sha256::new();
    h.update(b"csrf\0");
    h.update(session_token.as_bytes());
    B64.encode(h.finalize())
}

pub fn ct_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub fn cookie_name(secure: bool) -> &'static str {
    if secure {
        SESSION_COOKIE_SECURE
    } else {
        SESSION_COOKIE_INSECURE
    }
}

fn attributes(secure: bool) -> &'static str {
    if secure {
        "; HttpOnly; SameSite=Strict; Path=/; Secure"
    } else {
        "; HttpOnly; SameSite=Strict; Path=/"
    }
}

/// `Set-Cookie` value for a new session. No `Domain`: the cookie is host-only.
pub fn set_cookie(token: &str, secure: bool) -> String {
    format!(
        "{}={token}{}; Max-Age={ABSOLUTE_LIFETIME_SECONDS}",
        cookie_name(secure),
        attributes(secure)
    )
}

pub fn clear_cookie(secure: bool) -> String {
    format!("{}={}; Max-Age=0", cookie_name(secure), attributes(secure))
}

/// The session token from the `Cookie` header(s), if the platform's cookie is present.
pub fn token_from_cookies(headers: &HeaderMap, secure: bool) -> Option<String> {
    let name = cookie_name(secure);
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.trim().to_string())
}

// ------------------------------------------------------------ native-admin grants (D76)

/// How long an exchange code can be redeemed.
pub const GRANT_CODE_SECONDS: i64 = 60;
/// How long a grant lasts after the exchange (never past its session).
pub const GRANT_LIFETIME_SECONDS: i64 = 30 * 60;
/// Gateway path (on an app hostname) that redeems a code. It sits inside `/_`, which the
/// gateway already reserves for the native admin (D29), so no ordinary app path is taken.
pub const GRANT_PATH_PREFIX: &str = "/_/grant/";

pub fn new_grant_id() -> String {
    format!("g_{}", B64.encode(random::<9>()))
}

pub fn grant_cookie_name(secure: bool) -> &'static str {
    if secure {
        ADMIN_GRANT_COOKIE_SECURE
    } else {
        ADMIN_GRANT_COOKIE_INSECURE
    }
}

/// `Set-Cookie` for a redeemed grant. Host-only (no `Domain`), `HttpOnly`. `SameSite=Lax`,
/// not `Strict`: the exchange is a top-level navigation that starts on the management host
/// and ends on the app host through a redirect, and a browser withholds `Strict` cookies
/// from every request of a cross-site navigation chain. The cookie only opens the gate in
/// front of PocketBase's own sign-in, which a cross-site page cannot use.
pub fn grant_set_cookie(token: &str, secure: bool, max_age: i64) -> String {
    format!(
        "{}={token}; HttpOnly; SameSite=Lax; Path=/; Max-Age={max_age}{}",
        grant_cookie_name(secure),
        if secure { "; Secure" } else { "" }
    )
}

/// The grant token from the `Cookie` header(s), if present and well-formed.
pub fn grant_from_cookies(headers: &HeaderMap, secure: bool) -> Option<String> {
    let name = grant_cookie_name(secure);
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.trim().to_string())
        .filter(|t| plausible_token(t))
}

/// Removes the grant cookie from the `Cookie` header(s) so that it never reaches an app;
/// every other cookie is kept exactly.
pub fn strip_grant_cookies(headers: &mut HeaderMap) {
    let platform = [ADMIN_GRANT_COOKIE_SECURE, ADMIN_GRANT_COOKIE_INSECURE];
    let kept: Vec<String> = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .map(str::trim)
        .filter(|pair| !pair.is_empty())
        .filter(|pair| {
            let name = pair.split_once('=').map_or(*pair, |(k, _)| k);
            !platform.contains(&name)
        })
        .map(str::to_string)
        .collect();
    let had = headers.contains_key(header::COOKIE);
    headers.remove(header::COOKIE);
    if had
        && !kept.is_empty()
        && let Ok(v) = kept.join("; ").parse()
    {
        headers.insert(header::COOKIE, v);
    }
}

/// D10: an `Origin` that is present must be the management origin. Scheme: HTTPS when
/// the cookie is `Secure` (what the browser used behind the TLS proxy), either scheme
/// in plain-HTTP testing mode. The port is not compared: cookies are not port-scoped,
/// and the public port is the proxy's business, not the platform's.
pub fn origin_ok(origin: &str, management_host: &str, secure: bool) -> bool {
    let Some((scheme, authority)) = origin.split_once("://") else {
        return false;
    };
    let scheme_ok = match scheme.to_ascii_lowercase().as_str() {
        "https" => true,
        "http" => !secure,
        _ => false,
    };
    if !scheme_ok || authority.contains(['/', '@', '?', '#', '\\']) {
        return false;
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    if let Some(p) = port
        && (p.is_empty() || p.len() > 5 || !p.bytes().all(|b| b.is_ascii_digit()))
    {
        return false;
    }
    host.trim_end_matches('.')
        .eq_ignore_ascii_case(management_host)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_and_csrf_derivation() {
        let t = new_token();
        assert!(plausible_token(&t));
        assert!(!plausible_token("short") && !plausible_token(&format!("{t}x")));
        let c = csrf_token(&t);
        assert_eq!(c, csrf_token(&t));
        assert_ne!(c, t);
        assert_ne!(c, hash(&t));
        assert_ne!(c, csrf_token(&new_token()));
        assert!(ct_eq(&c, &csrf_token(&t)) && !ct_eq(&c, "x"));
    }

    #[test]
    fn cookie_flags_follow_the_secure_setting() {
        let on = set_cookie("tok", true);
        assert!(on.starts_with("__Host-"), "{on}");
        for flag in ["HttpOnly", "SameSite=Strict", "Path=/", "Secure"] {
            assert!(on.contains(flag), "{on}");
        }
        assert!(!on.contains("Domain"));
        let off = set_cookie("tok", false);
        assert!(
            !off.starts_with("__Host-") && !off.contains("Secure"),
            "{off}"
        );
        assert!(clear_cookie(true).contains("Max-Age=0") && clear_cookie(true).contains("Secure"));
    }

    #[test]
    fn cookie_parsing_picks_only_the_platform_cookie() {
        let mut h = HeaderMap::new();
        h.append(
            header::COOKIE,
            format!("a=1; {}=other", cookie_name(false))
                .parse()
                .unwrap(),
        );
        h.append(
            header::COOKIE,
            format!("{}=abc; z=2", cookie_name(true)).parse().unwrap(),
        );
        assert_eq!(token_from_cookies(&h, true).as_deref(), Some("abc"));
        assert_eq!(token_from_cookies(&h, false).as_deref(), Some("other"));
        assert_eq!(token_from_cookies(&HeaderMap::new(), true), None);
    }

    #[test]
    fn origin_rule() {
        let m = "manage.example.test";
        assert!(origin_ok("https://manage.example.test", m, true));
        assert!(origin_ok("https://MANAGE.example.test:8443", m, true));
        assert!(!origin_ok("http://manage.example.test", m, true));
        assert!(origin_ok("http://manage.example.test:8080", m, false));
        for bad in [
            "null",
            "",
            "https://evil.example",
            "https://manage.example.test.evil.example",
            "https://manage.example.test@evil.example",
            "https://manage.example.test/",
            "https://manage.example.test:",
            "https://manage.example.test:80a",
            "ftp://manage.example.test",
            "https://other.example.test",
        ] {
            assert!(!origin_ok(bad, m, false), "{bad:?}");
        }
    }
    #[test]
    fn grant_cookie_is_host_only_lax_and_stripped_alone() {
        let t = new_token();
        let on = grant_set_cookie(&t, true, 99);
        assert!(on.starts_with("__Host-"), "{on}");
        for flag in ["HttpOnly", "SameSite=Lax", "Path=/", "Secure", "Max-Age=99"] {
            assert!(on.contains(flag), "{on}");
        }
        assert!(!on.contains("Domain") && !on.contains("Strict"));
        let off = grant_set_cookie(&t, false, 5);
        assert!(
            !off.starts_with("__Host-") && !off.contains("Secure"),
            "{off}"
        );

        let mut h = HeaderMap::new();
        h.append(
            header::COOKIE,
            format!("a=1; {}={t}; b=2", grant_cookie_name(true))
                .parse()
                .unwrap(),
        );
        h.append(
            header::COOKIE,
            format!("{}=x; c=3", grant_cookie_name(false))
                .parse()
                .unwrap(),
        );
        assert_eq!(grant_from_cookies(&h, true).as_deref(), Some(t.as_str()));
        assert_eq!(grant_from_cookies(&h, false), None);
        strip_grant_cookies(&mut h);
        let all: Vec<_> = h.get_all(header::COOKIE).iter().collect();
        assert_eq!(all, ["a=1; b=2; c=3"]);
        let mut only = HeaderMap::new();
        only.insert(
            header::COOKIE,
            format!("{}={t}", grant_cookie_name(false)).parse().unwrap(),
        );
        strip_grant_cookies(&mut only);
        assert!(!only.contains_key(header::COOKIE));
        // A malformed grant value is never a candidate.
        let mut bad = HeaderMap::new();
        bad.insert(
            header::COOKIE,
            format!("{}=short", grant_cookie_name(true))
                .parse()
                .unwrap(),
        );
        assert_eq!(grant_from_cookies(&bad, true), None);
    }
}
