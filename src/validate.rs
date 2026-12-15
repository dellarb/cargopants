//! Pure validation: IDs, hostnames (D1), variable names and values (D11), key
//! material shape (D3, D4). No I/O, so everything here is unit-tested.

use crate::naming::RESERVED_VAR_PREFIX;

pub fn app_id(s: &str) -> Result<(), String> {
    let b = s.as_bytes();
    let ok = (3..=32).contains(&b.len())
        && b[0].is_ascii_lowercase()
        && (b[b.len() - 1].is_ascii_lowercase() || b[b.len() - 1].is_ascii_digit())
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
        && !(b.len() >= 4 && &b[2..4] == b"--");
    if ok {
        Ok(())
    } else {
        Err("app id must match ^[a-z][a-z0-9-]{1,30}[a-z0-9]$ and must not have `--` at positions 3-4".into())
    }
}

fn label(l: &str) -> bool {
    let b = l.as_bytes();
    (1..=63).contains(&b.len())
        && b[0] != b'-'
        && b[b.len() - 1] != b'-'
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

/// Lowercase, strip one trailing dot, check the DNS rules of D1. Requires at least
/// two labels (a full FQDN). No port, IP literal, wildcard or non-ASCII.
pub fn normalise_fqdn(input: &str) -> Result<String, String> {
    let host = normalise_labels(input, 2)?;
    if host
        .split('.')
        .all(|l| l.bytes().all(|c| c.is_ascii_digit()))
    {
        return Err("an IP address is not a hostname".into());
    }
    Ok(host)
}

fn normalise_labels(input: &str, min_labels: usize) -> Result<String, String> {
    if !input.is_ascii() {
        return Err("hostnames must be ASCII (use xn-- labels for IDNs)".into());
    }
    let s = input
        .strip_suffix('.')
        .unwrap_or(input)
        .to_ascii_lowercase();
    if s.len() > 253 || s.is_empty() {
        return Err("hostname is empty or longer than 253 characters".into());
    }
    let labels: Vec<&str> = s.split('.').collect();
    if labels.len() < min_labels {
        return Err(format!("hostname needs at least {min_labels} label(s)"));
    }
    if let Some(bad) = labels.iter().find(|l| !label(l)) {
        return Err(format!("invalid hostname label {bad:?}"));
    }
    Ok(s)
}

/// Base domain: one or more valid labels, lowercased.
pub fn base_domain(input: &str) -> Result<String, String> {
    let d = normalise_labels(input, 1)?;
    if d.split('.').all(|l| l.bytes().all(|c| c.is_ascii_digit())) {
        return Err("an IP address is not a base domain".into());
    }
    Ok(d)
}

/// D88: a fixed redirect target for unrouted hosts: an absolute `http(s)` URL of
/// printable ASCII, no credentials, at most 2048 bytes. Returned unchanged.
pub fn redirect_url(input: &str) -> Result<String, String> {
    if input.len() > 2048 || !input.bytes().all(|c| (0x21..=0x7e).contains(&c)) {
        return Err("must be at most 2048 printable ASCII characters without whitespace".into());
    }
    let rest = input
        .strip_prefix("https://")
        .or_else(|| input.strip_prefix("http://"))
        .ok_or("must be an absolute http:// or https:// URL")?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') || authority.contains('\\') {
        return Err("must name a host and carry no credentials".into());
    }
    Ok(input.to_string())
}

/// D51: the generated hostname of an app, `<app-id>.<effective-app-base>`, normalised.
pub fn generated_hostname(app_id: &str, base: &str) -> Result<String, String> {
    normalise_fqdn(&format!("{app_id}.{base}"))
}

pub fn bootstrap_key(k: &str) -> Result<(), String> {
    if (32..=256).contains(&k.len()) && k.bytes().all(|c| (0x21..=0x7e).contains(&c)) {
        Ok(())
    } else {
        Err("must be 32-256 printable ASCII characters without whitespace".into())
    }
}

/// D45: a configured management key. Same shape rule as the bootstrap key, but an
/// explicitly empty value is refused instead of being treated as absent: an empty
/// bearer token must never authenticate, and silently ignoring the variable would
/// leave the operator believing it is in force.
pub fn management_key(k: &str) -> Result<(), String> {
    if k.is_empty() {
        return Err(
            "must not be empty; remove the variable instead of setting an empty value".into(),
        );
    }
    bootstrap_key(k)
}

pub fn email(e: &str) -> Result<(), String> {
    let ok = e.len() <= 254
        && e.split_once('@').is_some_and(|(l, d)| {
            !l.is_empty() && d.contains('.') && !d.starts_with('.') && !d.ends_with('.')
        })
        && !e
            .bytes()
            .any(|c| c.is_ascii_whitespace() || c.is_ascii_control());
    if ok {
        Ok(())
    } else {
        Err("not a valid email address".into())
    }
}

pub fn superuser_password(p: &str) -> Result<(), String> {
    let chars = p.chars().count();
    if !(8..=71).contains(&chars) || p.len() > 72 {
        return Err("password must be 8-71 characters (at most 72 bytes)".into());
    }
    if p.contains('\0') || p.contains('\n') || p.contains('\r') {
        return Err("password must not contain newlines or NUL".into());
    }
    Ok(())
}

pub fn variable_name(n: &str) -> Result<(), String> {
    let b = n.as_bytes();
    let ok = (1..=128).contains(&b.len())
        && (b[0].is_ascii_uppercase() || b[0] == b'_')
        && b.iter()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == b'_');
    if ok {
        Ok(())
    } else {
        Err("variable names match ^[A-Z_][A-Z0-9_]{0,127}$".into())
    }
}

pub fn is_reserved_prefix(n: &str) -> bool {
    n.starts_with(RESERVED_VAR_PREFIX)
}

/// Environment names the launcher owns (D11), in one list for the platform side. The
/// launcher refuses the same set (`controlled[]` in `launcher/launcher.c`); the drift test
/// `launcher_refuses_the_names_the_platform_reserves` keeps the two from diverging. The
/// one exception is the gateway-owned client-address channel: the launcher admits
/// `PB_CLIENT_ADDRESS` only with the single header name the platform pins (D43).
pub const LAUNCHER_CONTROLLED: &[&str] = &[
    "HOME",
    "TMPDIR",
    "TZ",
    "PATH",
    "GOMAXPROCS",
    "GOMEMLIMIT",
    "GOGC",
    "GODEBUG",
    "GOTRACEBACK",
    "PB_CLIENT_ADDRESS",
    "PB_TRUSTED_PROXY_HEADERS",
];

/// Names the launcher controls (D11).
pub fn is_launcher_controlled(n: &str) -> bool {
    LAUNCHER_CONTROLLED.contains(&n)
        || n.starts_with("LD_")
        // D72: the published primary public URL; its name derives from the naming module.
        || n.eq_ignore_ascii_case(&crate::naming::public_url_env())
}

pub const MAX_VALUE_BYTES: usize = 32 * 1024;
pub const MAX_APP_VARIABLE_BYTES: usize = 256 * 1024;

pub fn variable_value(v: &str) -> Result<(), String> {
    if v.len() > MAX_VALUE_BYTES {
        return Err("value exceeds 32 KiB".into());
    }
    if v.contains('\0') {
        return Err("value must not contain NUL".into());
    }
    Ok(())
}

/// D9: manifest `version` (also the release directory name).
pub fn release_version(v: &str) -> Result<(), String> {
    let b = v.as_bytes();
    let ok = (1..=64).contains(&b.len())
        && b[0].is_ascii_alphanumeric()
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || b"._+-".contains(c))
        && !v.contains("..");
    if ok {
        Ok(())
    } else {
        Err("invalid release version".into())
    }
}

pub fn key_name(n: &str) -> Result<(), String> {
    let c = n.chars().count();
    if (1..=64).contains(&c) && !n.chars().any(char::is_control) {
        Ok(())
    } else {
        Err("name must be 1-64 characters without control characters".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_ids() {
        for ok in ["abc", "notes", "my-app-1", "a1b", &"a".repeat(32)] {
            assert!(app_id(ok).is_ok(), "{ok}");
        }
        for bad in [
            "ab",
            "1abc",
            "-abc",
            "abc-",
            "Abc",
            "a_b",
            "ab--cd",
            "xn--abc",
            &"a".repeat(33),
            "",
            "abc.def",
            "ab c",
        ] {
            assert!(app_id(bad).is_err(), "{bad}");
        }
        assert!(
            app_id("a--bcd").is_ok(),
            "`--` is only banned at positions 3-4"
        );
    }

    #[test]
    fn fqdn_normalisation() {
        assert_eq!(
            normalise_fqdn("Notes.Example.COM.").unwrap(),
            "notes.example.com"
        );
        for bad in [
            "localhost",
            "a..b",
            "-a.com",
            "a-.com",
            "a.com:80",
            "ex ample.com",
            "*.example.com",
            "ünï.com",
            "1.2.3.4",
            ".a.com",
            "a_b.com",
        ] {
            assert!(normalise_fqdn(bad).is_err(), "{bad}");
        }
        assert!(normalise_fqdn(&format!("{}.com", "a".repeat(64))).is_err());
        assert!(
            normalise_fqdn(&format!("{}.com", vec!["a".repeat(63); 4].join("."))).is_err(),
            "> 253"
        );
    }

    #[test]
    fn generated_hostnames_follow_the_effective_base() {
        assert_eq!(
            generated_hostname("scouts", "platform.example.com").unwrap(),
            "scouts.platform.example.com"
        );
        // A single-label base still yields a two-label host.
        assert_eq!(
            generated_hostname("app", "localhost").unwrap(),
            "app.localhost"
        );
        assert!(generated_hostname("app", &"a.".repeat(130)).is_err());
    }

    #[test]
    fn base_domains() {
        assert_eq!(base_domain("Example.COM").unwrap(), "example.com");
        assert_eq!(base_domain("localhost").unwrap(), "localhost");
        assert!(base_domain("1.2.3.4").is_err());
        assert!(base_domain("").is_err());
        assert!(base_domain("a b.com").is_err());
    }

    #[test]
    fn credentials_shape() {
        assert!(bootstrap_key(&"x".repeat(32)).is_ok());
        assert!(bootstrap_key(&"x".repeat(31)).is_err());
        assert!(bootstrap_key(&"x".repeat(257)).is_err());
        assert!(management_key(&"x".repeat(32)).is_ok());
        assert!(
            management_key("")
                .unwrap_err()
                .contains("must not be empty"),
            "an explicit empty management key is refused, not ignored"
        );
        assert!(management_key(&"x".repeat(31)).is_err());
        assert!(management_key("a b").is_err());
        assert!(email("a@example.test").is_ok());
        for bad in ["a", "@x.com", "a@x", "a b@x.com", "a@.com", "a@x.com\n"] {
            assert!(email(bad).is_err(), "{bad}");
        }
        assert!(superuser_password("12345678").is_ok());
        assert!(superuser_password("1234567").is_err());
        assert!(superuser_password(&"x".repeat(71)).is_ok());
        assert!(superuser_password(&"x".repeat(72)).is_err());
        assert!(
            superuser_password("ünïcödé-pässwörd-ünïcödé-pässwörd-ünïcödé-pässwörd-ünï").is_err(),
            "bytes > 72"
        );
        assert!(superuser_password("good\npassword").is_err());
    }

    #[test]
    fn launcher_refuses_the_names_the_platform_reserves() {
        // Ideally one list; there are two (this module and the C launcher), so this test is
        // what keeps them from drifting. The client-address channel is the one deliberate
        // difference: the launcher admits it only with the gateway's pinned header value.
        let src = include_str!("../launcher/launcher.c");
        let start = src
            .find("static const char *controlled[] = {")
            .expect("launcher-controlled name list");
        let body = &src[start..];
        let end = body.find("};").expect("launcher-controlled name list end");
        let mut launcher: Vec<&str> = body[..end].split('"').skip(1).step_by(2).collect();
        launcher.sort_unstable();
        let mut platform: Vec<&str> = LAUNCHER_CONTROLLED
            .iter()
            .copied()
            .filter(|n| *n != "PB_CLIENT_ADDRESS")
            .collect();
        platform.sort_unstable();
        assert_eq!(launcher, platform);
        assert!(
            src.contains(
                "strcmp(entry, CLIENT_ADDRESS_ENV) && strcmp(eq + 1, CLIENT_ADDRESS_HEADER)"
            ),
            "the client-address channel is only admitted with the pinned header value"
        );
    }

    #[test]
    fn every_name_the_launcher_sets_is_reserved() {
        // Any `setenv("NAME", ...)` literal in the launcher is an environment name it owns.
        // A name added there without a reservation fails here, so an app variable can never
        // be set first and then be silently overwritten (or, worse, not overwritten).
        let src = include_str!("../launcher/launcher.c");
        let mut set = std::collections::BTreeSet::new();
        for part in src.split("setenv(\"").skip(1) {
            set.insert(part.split('"').next().unwrap());
        }
        assert!(
            set.contains("HOME") && set.contains("PLATFORM_APP_DATA_DIR"),
            "{set:?}"
        );
        for name in set {
            assert!(
                is_launcher_controlled(name) || is_reserved_prefix(name),
                "{name} is set by the launcher but not reserved"
            );
        }
        // The internal settings key is PLATFORM_-prefixed and set through a macro.
        assert!(is_reserved_prefix("PLATFORM_INTERNAL_PB_SETTINGS_KEY"));
    }

    #[test]
    fn variable_rules() {
        assert!(variable_name("SMTP_PASSWORD").is_ok());
        assert!(variable_name("_X1").is_ok());
        for bad in ["", "lower", "1ABC", "A-B", "A B", &"A".repeat(129)] {
            assert!(variable_name(bad).is_err(), "{bad}");
        }
        for n in [
            "HOME",
            "TMPDIR",
            "TZ",
            "PATH",
            "GOMAXPROCS",
            "GOMEMLIMIT",
            "GOGC",
            "GODEBUG",
            "GOTRACEBACK",
            "LD_PRELOAD",
            "LD_LIBRARY_PATH",
            "PB_CLIENT_ADDRESS",
            "PB_TRUSTED_PROXY_HEADERS",
        ] {
            assert!(is_launcher_controlled(n), "{n}");
        }
        // D72: the derived name, in any spelling, and the launcher is built with it.
        let url_env = crate::naming::public_url_env();
        assert!(is_launcher_controlled(&url_env));
        assert!(is_launcher_controlled(&url_env.to_ascii_lowercase()));
        assert!(!is_launcher_controlled(&format!("{url_env}_X")));
        assert!(include_str!("../launcher/launcher.c").contains("strncmp(s, PUBLIC_URL_ENV, len)"));
        assert!(!is_launcher_controlled("LDAP_HOST"));
        assert!(!is_launcher_controlled("PB_INSTANCE_NAME"));
        assert!(is_reserved_prefix("PLATFORM_MODE") && !is_reserved_prefix("MY_PLATFORM_X"));
        assert!(variable_value(&"x".repeat(32 * 1024)).is_ok());
        assert!(variable_value(&"x".repeat(32 * 1024 + 1)).is_err());
        assert!(variable_value("a\0b").is_err());
        assert!(
            key_name("ci agent").is_ok()
                && key_name("").is_err()
                && key_name(&"n".repeat(65)).is_err()
        );
    }
}
