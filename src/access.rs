//! Client address and native-dashboard policy (D28, D29; invariants I12, I13).
//!
//! The proxy supplies the peer address, the forwarding chain, the request path and
//! authorization headers for the native batch check.

use crate::config::Cidr;
use axum::http::{HeaderMap, header};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use std::net::IpAddr;

/// IPv4-mapped IPv6 (`::ffff:a.b.c.d`) is the same host as the IPv4 address.
pub fn normalise_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
        v4 => v4,
    }
}

fn mask_v4(prefix: u8) -> u32 {
    if prefix == 0 {
        0
    } else {
        u32::MAX << (32 - u32::from(prefix))
    }
}
fn mask_v6(prefix: u8) -> u128 {
    if prefix == 0 {
        0
    } else {
        u128::MAX << (128 - u32::from(prefix))
    }
}

pub fn cidr_contains(c: &Cidr, ip: IpAddr) -> bool {
    match (c.addr, normalise_ip(ip)) {
        (IpAddr::V4(a), IpAddr::V4(b)) => {
            let m = mask_v4(c.prefix);
            u32::from(a) & m == u32::from(b) & m
        }
        (IpAddr::V6(a), IpAddr::V6(b)) => {
            let m = mask_v6(c.prefix);
            u128::from(a) & m == u128::from(b) & m
        }
        _ => false,
    }
}

pub fn in_any(list: &[Cidr], ip: IpAddr) -> bool {
    list.iter().any(|c| cidr_contains(c, ip))
}

/// D28: the client address of one request. `peer` is the TCP peer (`None` when the
/// transport could not tell: unknown). `forwarded` holds every `X-Forwarded-For` header
/// line. Only a trusted peer's `X-Forwarded-For` is read; the chain is walked from the
/// right and the first untrusted address is the client. `None` means unknown, which
/// never matches an allow-list.
pub fn client_ip(peer: Option<IpAddr>, trusted: &[Cidr], forwarded: &[&str]) -> Option<IpAddr> {
    let peer = normalise_ip(peer?);
    if trusted.is_empty() || !in_any(trusted, peer) {
        return Some(peer);
    }
    let mut chain = Vec::new();
    for line in forwarded {
        for entry in line.split(',') {
            let entry = entry.trim();
            // A plain address only: no port, no brackets, no `unknown`, no obfuscated token.
            chain.push(normalise_ip(entry.parse::<IpAddr>().ok()?));
        }
    }
    for ip in chain.iter().rev() {
        if !in_any(trusted, *ip) {
            return Some(*ip);
        }
    }
    // Every hop is trusted (or there is no header): the leftmost, else the peer itself.
    Some(chain.first().copied().unwrap_or(peer))
}

/// D43: how a worker learns the client address of a request the gateway forwards to it.
/// The gateway sets this header on every forwarded app request, from the address it resolved
/// for that request only, so a worker can never inherit a stale value from an earlier request
/// on the same connection. The name is owned by the gateway (D43): forwarding headers from the
/// caller under it are dropped, and no app variable can set it.
pub const WORKER_ADDRESS_HEADER: &str = "Remote-Address";

/// The same name in the canonical lowercase spelling a header map stores.
pub const WORKER_ADDRESS_HEADER_LOWER: &str = "remote-address";

/// D43: names an app variable may never take. PocketBase's own trusted-proxy setting and the
/// channel selector the launcher guards are refused by the ordinary name rule (they contain
/// lowercase letters), so this is the one reachable spelling the API must refuse explicitly.
pub fn is_worker_channel_name(name: &str) -> bool {
    name.eq_ignore_ascii_case(WORKER_ADDRESS_HEADER)
}

/// D43: the value the gateway states as a resolved client address, and nothing else. The
/// gateway emits exactly this form (see `worker_address_value`); this parser is the check that
/// the two sides agree, and refuses anything that is not one plain address.
///
/// No port and no IPv6 brackets: PocketBase's own trusted-proxy parser reads a bare address
/// (`2001:db8::1` is ambiguous with a host:port pair), and a port would add nothing the gateway
/// could vouch for.
pub fn worker_address(value: &str) -> Option<String> {
    if value.is_empty() || value.len() > 64 || value.chars().any(char::is_control) {
        return None;
    }
    let ip = value.parse::<IpAddr>().ok();
    ip.map(|ip| normalise_ip(ip).to_string())
}

/// D43: the header value the gateway sets for a client address it knows.
/// `None` (unknown address) sets no header: the worker then falls back to its own peer,
/// which is the gateway, and no stale claim survives.
pub fn worker_address_value(client: Option<IpAddr>) -> Option<String> {
    client.map(|ip| normalise_ip(ip).to_string())
}

/// `PLATFORM_ADMIN_UI` (D29).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum AdminUi {
    #[default]
    Off,
    On,
    Allow(Vec<Cidr>),
}

pub const MAX_ADMIN_UI_ENTRIES: usize = 32;

impl AdminUi {
    pub fn parse(value: &str) -> Result<AdminUi, String> {
        let v = value.trim();
        match v {
            "off" => return Ok(AdminUi::Off),
            "on" => return Ok(AdminUi::On),
            _ => {}
        }
        if v.is_empty() || v.len() > 1024 {
            return Err("must be `off`, `on`, or a comma-separated list of IPs/CIDRs".into());
        }
        let list = crate::config::parse_cidrs(v)
            .map_err(|_| "must be `off`, `on`, or a comma-separated list of IPs/CIDRs")?;
        if list.is_empty() || list.len() > MAX_ADMIN_UI_ENTRIES {
            return Err(format!(
                "an allow-list holds 1 to {MAX_ADMIN_UI_ENTRIES} entries"
            ));
        }
        if list.iter().any(|c| c.prefix == 0) {
            return Err("a /0 entry allows everyone; use `on` instead".into());
        }
        Ok(AdminUi::Allow(list))
    }

    pub fn allows(&self, client: Option<IpAddr>) -> bool {
        match self {
            AdminUi::Off => false,
            AdminUi::On => true,
            AdminUi::Allow(list) => client.is_some_and(|ip| in_any(list, ip)),
        }
    }
}

/// Decode one percent-encoded path segment; `None` on an invalid escape or invalid UTF-8.
fn decode_segment(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = b.get(i + 1..i + 3)?;
            let hex = std::str::from_utf8(hex).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

const SUPERUSERS: [&str; 2] = ["_superusers", "pbc_3142635823"];

#[derive(Debug, PartialEq, Eq)]
pub enum NativeSurface {
    Ordinary,
    Admin,
    Batch,
}

/// D29: classify the pinned PocketBase routes before forwarding to a worker.
pub fn native_surface(path: &str) -> NativeSurface {
    use NativeSurface::*;
    let mut segs: Vec<String> = Vec::new();
    for raw in path.split('/') {
        let Some(seg) = decode_segment(raw) else {
            return Admin;
        };
        if seg.contains(['/', '\\', '\0']) {
            return Admin;
        }
        match seg.as_str() {
            "" | "." => {}
            ".." => {
                segs.pop();
            }
            _ => segs.push(seg.to_ascii_lowercase()),
        }
    }
    let s: Vec<&str> = segs.iter().map(String::as_str).collect();
    match s.as_slice() {
        ["_", ..] => Admin,
        ["api", "settings" | "logs" | "backups" | "crons" | "sql", ..] => Admin,
        ["api", "batch"] => Batch,
        ["api", "collections", rest @ ..] => match rest {
            [] | [_] => Admin,
            [c, ..] if SUPERUSERS.contains(c) => Admin,
            ["meta", "oauth2-providers" | "dry-run-view", ..] => Admin,
            [_, "truncate" | "scaffolds", ..] => Admin,
            [_, "impersonate", ..] => Admin,
            _ => Ordinary,
        },
        _ => Ordinary,
    }
}

/// D29: PocketBase binds every batch item to the outer Authorization header.
/// Claims can only classify the policy check. PocketBase authenticates the token.
pub fn batch_requires_admin(headers: &HeaderMap) -> bool {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let Some(value) = values.next() else {
        return false;
    };
    if values.next().is_some() {
        return true;
    }

    #[derive(serde::Deserialize)]
    struct Claims {
        #[serde(rename = "collectionId")]
        collection_id: String,
    }

    let ordinary_collection = || {
        let raw = value.to_str().ok()?.trim_matches([' ', '\t']);
        if raw.is_empty() {
            return Some(true);
        }
        let token = match raw.get(..7) {
            Some(prefix) if prefix.eq_ignore_ascii_case("Bearer ") => &raw[7..],
            _ => raw,
        };
        let mut segments = token.split('.');
        let (header, payload, signature) = (segments.next()?, segments.next()?, segments.next()?);
        if header.is_empty() || signature.is_empty() || segments.next().is_some() {
            return None;
        }
        let payload = URL_SAFE_NO_PAD.decode(payload).ok()?;
        let id = serde_json::from_slice::<Claims>(&payload)
            .ok()?
            .collection_id;
        // PocketBase also resolves collection names case-insensitively. Require ASCII
        // so Unicode case folding cannot affect our comparison with the reserved name.
        Some(
            !id.is_empty()
                && id.is_ascii()
                && !SUPERUSERS.iter().any(|s| s.eq_ignore_ascii_case(&id)),
        )
    };
    ordinary_collection() != Some(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::parse_cidrs;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }
    fn trusted(s: &str) -> Vec<Cidr> {
        parse_cidrs(s).unwrap()
    }

    #[test]
    fn cidr_matching_across_families_and_prefixes() {
        let c =
            &trusted("10.0.0.0/8, 2001:db8::/32, ::ffff:192.0.2.7, ::ffff:198.51.100.0/120")[..];
        assert!(in_any(c, ip("10.200.1.1")));
        assert!(!in_any(c, ip("11.0.0.1")));
        assert!(in_any(c, ip("2001:db8:1::1")));
        assert!(!in_any(c, ip("2001:db9::1")));
        assert!(in_any(c, ip("192.0.2.7")));
        assert!(!in_any(c, ip("192.0.2.8")));
        assert!(in_any(c, ip("198.51.100.5")));
        assert!(!in_any(c, ip("198.51.101.5")));
        // IPv4-mapped IPv6 is the IPv4 host.
        assert!(in_any(c, ip("::ffff:10.1.2.3")));
        assert!(!in_any(c, ip("::ffff:11.1.2.3")));
    }

    #[test]
    fn worker_address_accepts_only_one_plain_address() {
        // D43: what a worker may believe, and what it never may.
        assert_eq!(
            WORKER_ADDRESS_HEADER.to_ascii_lowercase(),
            WORKER_ADDRESS_HEADER_LOWER,
            "one name, two spellings: the constant and the header map's"
        );
        assert!(is_worker_channel_name("Remote-Address"));
        assert!(!is_worker_channel_name("REMOTE_ADDRESS"));
        assert_eq!(
            worker_address("203.0.113.9").as_deref(),
            Some("203.0.113.9")
        );
        assert_eq!(
            worker_address("::ffff:203.0.113.9").as_deref(),
            Some("203.0.113.9"),
            "a mapped IPv4 address is the IPv4 host"
        );
        assert_eq!(
            worker_address("2001:db8::1").as_deref(),
            Some("2001:db8::1")
        );
        for bad in [
            "",
            " ",
            "unknown",
            "203.0.113.9, 198.51.100.1",
            "203.0.113.9 ",
            " proxy.example.test",
            // PocketBase reads only a bare address; a port form is never stated.
            "203.0.113.9:4432",
            "[2001:db8::1]:4432",
            "[2001:db8::1]",
            "203.0.113.9\n",
            "203.0.113.9\r\nX-Injected: 1",
            "0.0.0.0/0",
        ] {
            assert_eq!(worker_address(bad), None, "{bad:?}");
        }
        assert_eq!(worker_address(&"1".repeat(65)), None);
        // The gateway's own value is exactly the single form the parser accepts.
        for peer in ["203.0.113.9", "2001:db8::1", "::ffff:198.51.100.4"] {
            let value = worker_address_value(Some(ip(peer))).unwrap();
            assert_eq!(worker_address(&value), Some(value));
        }
        assert_eq!(
            worker_address_value(Some(ip("::ffff:198.51.100.4"))).as_deref(),
            Some("198.51.100.4")
        );
        assert_eq!(worker_address_value(None), None);
    }

    #[test]
    fn untrusted_peer_is_the_client_whatever_the_header_says() {
        let t = trusted("10.0.0.0/8");
        let h = ["198.51.100.9"];
        assert_eq!(
            client_ip(Some(ip("203.0.113.5")), &t, &h),
            Some(ip("203.0.113.5"))
        );
        assert_eq!(
            client_ip(Some(ip("203.0.113.5")), &[], &h),
            Some(ip("203.0.113.5"))
        );
        assert_eq!(client_ip(None, &t, &h), None);
    }

    #[test]
    fn trusted_peer_unwinds_the_chain_from_the_right() {
        let t = trusted("10.0.0.0/8, 172.16.0.0/12");
        let peer = Some(ip("10.0.0.2"));
        // One hop.
        assert_eq!(
            client_ip(peer, &t, &["198.51.100.9"]),
            Some(ip("198.51.100.9"))
        );
        // A client-supplied left entry cannot win over what the trusted proxy appended.
        assert_eq!(
            client_ip(peer, &t, &["1.1.1.1, 198.51.100.9"]),
            Some(ip("198.51.100.9"))
        );
        // Multiple trusted hops are skipped; several header lines join in order.
        assert_eq!(
            client_ip(peer, &t, &["1.1.1.1", "198.51.100.9, 172.16.0.5, 10.0.0.9"]),
            Some(ip("198.51.100.9"))
        );
        // No header: the peer. All trusted: the leftmost.
        assert_eq!(client_ip(peer, &t, &[]), Some(ip("10.0.0.2")));
        assert_eq!(
            client_ip(peer, &t, &["10.1.1.1, 10.2.2.2"]),
            Some(ip("10.1.1.1"))
        );
        // Mapped addresses normalise.
        assert_eq!(
            client_ip(Some(ip("::ffff:10.0.0.2")), &t, &["::ffff:198.51.100.9"]),
            Some(ip("198.51.100.9"))
        );
    }

    #[test]
    fn malformed_chain_entries_make_the_client_unknown() {
        let t = trusted("10.0.0.0/8");
        let peer = Some(ip("10.0.0.2"));
        for bad in [
            "unknown",
            "198.51.100.9:443",
            "[2001:db8::1]",
            "_hidden",
            "198.51.100.9, ",
            "for=198.51.100.9",
            "fe80::1%eth0",
            "198.51.100.9;x",
        ] {
            assert_eq!(client_ip(peer, &t, &[bad]), None, "{bad:?}");
        }
        // And unknown never satisfies an allow-list.
        assert!(!AdminUi::parse("203.0.113.0/24").unwrap().allows(None));
    }

    #[test]
    fn admin_ui_values() {
        assert_eq!(AdminUi::parse("off").unwrap(), AdminUi::Off);
        assert_eq!(AdminUi::parse(" on ").unwrap(), AdminUi::On);
        let a = AdminUi::parse("203.0.113.7, 198.51.100.0/24, 2001:db8::/32").unwrap();
        assert!(a.allows(Some(ip("203.0.113.7"))));
        assert!(a.allows(Some(ip("198.51.100.200"))));
        assert!(a.allows(Some(ip("2001:db8::9"))));
        assert!(!a.allows(Some(ip("203.0.113.8"))));
        assert!(!AdminUi::Off.allows(Some(ip("127.0.0.1"))));
        assert!(AdminUi::On.allows(None));
        for bad in [
            "",
            "yes",
            "ON",
            "0.0.0.0/0",
            "::/0",
            "::ffff:0.0.0.0/96",
            "::ffff:192.0.2.0/95",
            "10.0.0.0/33",
            "example.com",
            &(0..33)
                .map(|i| format!("10.0.0.{i}"))
                .collect::<Vec<_>>()
                .join(","),
        ] {
            assert!(AdminUi::parse(bad).is_err(), "{bad:?}");
        }
    }

    /// The pinned PocketBase 0.43.1 superuser surface (D29). Re-verify on a version bump.
    #[test]
    fn admin_route_surface() {
        for controlled in [
            "/_/",
            "/_",
            "/_/index.html",
            "/_/#/pbinstall/x",
            "/api/settings",
            "/api/settings/test/email",
            "/api/settings/apple/generate-client-secret",
            "/api/logs",
            "/api/logs/stats",
            "/api/logs/abc",
            "/api/backups",
            "/api/backups/upload",
            "/api/backups/x/restore",
            "/api/crons",
            "/api/crons/job",
            "/api/sql",
            "/api/collections",
            "/api/collections/",
            "/api/collections/users",
            "/api/collections/import",
            "/api/collections/meta/scaffolds",
            "/api/collections/meta/oauth2-providers",
            "/api/collections/meta/dry-run-view",
            "/api/collections/users/truncate",
            "/api/collections/users/scaffolds",
            "/api/collections/users/impersonate/abc",
            "/api/collections/_superusers/auth-with-password",
            "/api/collections/_superusers/records",
            "/api/collections/_superusers",
            "/api/collections/pbc_3142635823/auth-with-password",
            // Normalisation: case, dot segments, slashes, encodings.
            "/API/Settings",
            "//api//settings",
            "/api/./settings",
            "/x/../api/settings",
            "/api/x/../logs",
            "/%5F/",
            "/_%2f",
            "/api/%73ettings",
            "/api%2Fsettings",
            "/api/collections/%5Fsuperusers/auth-with-password",
            "/api/collections/_SUPERUSERS/auth-with-password",
            "/api/collections/users%2Ftruncate",
            "/api/settings%00",
            "/api/set%zzings",
            "/api\\settings",
        ] {
            assert!(
                native_surface(controlled) == NativeSurface::Admin,
                "{controlled} must be controlled"
            );
        }
        for ordinary in [
            "/",
            "/index.html",
            "/api/health",
            "/api/realtime",
            "/api/files/token",
            "/api/files/users/abc/f.png",
            "/api/collections/users/records",
            "/api/collections/users/records/abc",
            "/api/collections/users/auth-with-password",
            "/api/collections/users/auth-refresh",
            "/api/collections/users/request-password-reset",
            "/api/collections/users/confirm-verification",
            "/api/collections/users/auth-methods",
            "/api/collections/meta/records",
            "/api/oauth2-redirect",
            "/hello",
            "/_other",
            "/_ui/",
            "/settings",
            "/api",
            "/api/hooks/echo",
            "/a/_/",
        ] {
            assert_eq!(
                native_surface(ordinary),
                NativeSurface::Ordinary,
                "{ordinary}"
            );
        }
        assert_eq!(native_surface("/api/batch"), NativeSurface::Batch);
    }

    #[test]
    fn batch_credentials_are_classified_without_authenticating_them() {
        let mut headers = HeaderMap::new();
        assert!(!batch_requires_admin(&headers));
        headers.insert(header::AUTHORIZATION, "".parse().unwrap());
        assert!(!batch_requires_admin(&headers));
        for (id, requires_admin) in [
            ("pbc_123", false),
            ("pbc_3142635823", true),
            ("_SUPERUSERS", true),
            ("", true),
        ] {
            let payload =
                URL_SAFE_NO_PAD.encode(serde_json::json!({"collectionId": id}).to_string());
            let token = format!("header.{payload}.signature");
            for auth in [token.clone(), format!("Bearer {token}")] {
                headers.insert(header::AUTHORIZATION, auth.parse().unwrap());
                assert_eq!(batch_requires_admin(&headers), requires_admin, "{id}");
            }
        }
        headers.insert(header::AUTHORIZATION, "unclassified".parse().unwrap());
        assert!(batch_requires_admin(&headers));
    }
}
