//! Operator configuration: the environment variables of docs/naming.md, read once
//! at start. Unknown `<ENV_PREFIX>_*` variables are a startup error (typo protection)
//! and nothing else in the process environment is read.

use crate::naming::{ENV_PREFIX, env_name};
use crate::validate;
use anyhow::{Result, bail, ensure};
use std::ffi::OsString;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cidr {
    pub addr: IpAddr,
    pub prefix: u8,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub data_dir: PathBuf,
    pub listen: SocketAddr,
    /// `None` = shared mode: the management host is served on the main listener.
    pub management_listen: Option<SocketAddr>,
    pub management_host: String,
    pub bootstrap_key: Option<String>,
    /// D45: a standalone host key taken from the environment on every start, not a
    /// one-time seed. Replaces only the key row it owns; other keys are untouched.
    pub management_key: Option<String>,
    /// D12: authoritative only when supplied non-empty; otherwise the key file in the
    /// data directory is loaded (or generated once on a genuinely fresh install).
    pub encryption_key: Option<[u8; 32]>,
    /// D28: peers whose `X-Forwarded-For` is read, only to find the client address for the
    /// per-app dashboard allow-list. Optional; never needed for HTTPS or routing.
    pub trusted_proxies: Vec<Cidr>,
    /// Consumed by the dashboard session cookie.
    pub cookie_secure: bool,
    /// D49: `<ENV>_ISOLATION` (`auto`, the default; `standard`; `strict`).
    pub isolation: crate::isolation::Mode,
    /// D95: `<ENV>_EXTENSION_TIMEOUT_SECONDS` lowers every extension operation's wall-clock limit
    /// (never raises it). `None` keeps each operation's registered limit.
    pub extension_timeout: Option<std::time::Duration>,
    /// Spike only: `<ENV>_ADMIN_HANDOFF=on` opens the stock dashboard for a host's D76 grant
    /// with a short-lived non-refreshable native superuser token. Off by default; no rollout.
    pub admin_handoff: bool,
}

const KNOWN: &[&str] = &[
    "DATA_DIR",
    "LISTEN",
    "MANAGEMENT_LISTEN",
    "MANAGEMENT_HOST",
    "BOOTSTRAP_KEY",
    "MANAGEMENT_KEY",
    "ISOLATION",
    "EXTENSION_TIMEOUT_SECONDS",
    "ENCRYPTION_KEY",
    "TRUSTED_PROXIES",
    "COOKIE_SECURE",
    "ADMIN_HANDOFF",
];

impl Config {
    pub fn from_env() -> Result<Config> {
        Self::from_os_pairs(std::env::vars_os())
    }

    fn from_os_pairs(vars: impl IntoIterator<Item = (OsString, OsString)>) -> Result<Config> {
        let prefix = format!("{ENV_PREFIX}_");
        let mut settings = Vec::new();
        for (name, value) in vars {
            if !name.as_encoded_bytes().starts_with(prefix.as_bytes()) {
                continue;
            }
            let name = name.into_string().map_err(|_| {
                anyhow::anyhow!("invalid UTF-8 in a platform environment variable name")
            })?;
            let value = value
                .into_string()
                .map_err(|_| anyhow::anyhow!("{name} must be valid UTF-8"))?;
            settings.push((name, value));
        }
        Self::from_pairs(&settings)
    }

    /// Testable core: `vars` is the whole environment as (name, value) pairs.
    pub fn from_pairs(vars: &[(String, String)]) -> Result<Config> {
        let prefix = format!("{ENV_PREFIX}_");
        for (k, _) in vars {
            if let Some(rest) = k.strip_prefix(&prefix) {
                ensure!(KNOWN.contains(&rest), "unknown environment variable {k}");
            }
        }
        let get = |suffix: &str| {
            let name = env_name(suffix);
            vars.iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| v.clone())
        };
        let data_dir = PathBuf::from(get("DATA_DIR").unwrap_or_else(|| "/data".into()));
        ensure!(
            data_dir.is_absolute(),
            "{} must be an absolute path",
            env_name("DATA_DIR")
        );
        let listen = get("LISTEN").unwrap_or_else(|| "0.0.0.0:8080".into());
        let listen: SocketAddr = listen
            .parse()
            .map_err(|_| anyhow::anyhow!("{} is not a socket address", env_name("LISTEN")))?;
        let management_listen = match get("MANAGEMENT_LISTEN").filter(|v| !v.is_empty()) {
            None => None,
            Some(v) => {
                let a: SocketAddr = v.parse().map_err(|_| {
                    anyhow::anyhow!("{} is not a socket address", env_name("MANAGEMENT_LISTEN"))
                })?;
                ensure!(
                    a != listen
                        && !(a.port() == listen.port()
                            && (a.ip().is_unspecified() || listen.ip().is_unspecified())),
                    "{} must differ from {}",
                    env_name("MANAGEMENT_LISTEN"),
                    env_name("LISTEN")
                );
                Some(a)
            }
        };
        let Some(management_host) = get("MANAGEMENT_HOST") else {
            bail!("{} is required", env_name("MANAGEMENT_HOST"));
        };
        let management_host = validate::normalise_fqdn(&management_host)
            .map_err(|e| anyhow::anyhow!("{}: {e}", env_name("MANAGEMENT_HOST")))?;
        let bootstrap_key = match get("BOOTSTRAP_KEY").filter(|v| !v.is_empty()) {
            None => None,
            Some(k) => {
                validate::bootstrap_key(&k)
                    .map_err(|e| anyhow::anyhow!("{}: {e}", env_name("BOOTSTRAP_KEY")))?;
                Some(k)
            }
        };
        let management_key = match get("MANAGEMENT_KEY") {
            None => None,
            Some(k) => {
                validate::management_key(&k)
                    .map_err(|e| anyhow::anyhow!("{}: {e}", env_name("MANAGEMENT_KEY")))?;
                Some(k)
            }
        };
        // An empty value is "not supplied": a Compose file that interpolates an
        // unset variable must fall back to the persisted key, not fail or overwrite it.
        let encryption_key = match get("ENCRYPTION_KEY").filter(|v| !v.is_empty()) {
            None => None,
            Some(k) => Some(
                crate::crypto::parse_key(&k)
                    .map_err(|e| anyhow::anyhow!("{}: {e}", env_name("ENCRYPTION_KEY")))?,
            ),
        };
        let trusted_proxies = match get("TRUSTED_PROXIES") {
            None => Vec::new(),
            Some(v) => parse_cidrs(&v)
                .map_err(|e| anyhow::anyhow!("{}: {e}", env_name("TRUSTED_PROXIES")))?,
        };
        ensure!(
            trusted_proxies.iter().all(|c| c.prefix > 0),
            "{}: a /0 entry would trust every peer; list the proxy's own address or network",
            env_name("TRUSTED_PROXIES")
        );
        let cookie_secure = match get("COOKIE_SECURE").as_deref() {
            None | Some("true") => true,
            Some("false") => false,
            Some(_) => bail!("{} must be `true` or `false`", env_name("COOKIE_SECURE")),
        };
        let isolation = match get("ISOLATION").as_deref() {
            None => crate::isolation::Mode::Auto,
            Some(v) => crate::isolation::Mode::parse(v).ok_or_else(|| {
                anyhow::anyhow!(
                    "{} must be `auto`, `standard` or `strict`",
                    env_name("ISOLATION")
                )
            })?,
        };
        let extension_timeout = match get("EXTENSION_TIMEOUT_SECONDS").filter(|v| !v.is_empty()) {
            None => None,
            Some(v) => Some(std::time::Duration::from_secs(
                v.parse::<u64>()
                    .ok()
                    .filter(|n| (1..=3600).contains(n))
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "{} must be a whole number of seconds from 1 to 3600",
                            env_name("EXTENSION_TIMEOUT_SECONDS")
                        )
                    })?,
            )),
        };
        let admin_handoff = match get("ADMIN_HANDOFF").as_deref() {
            None | Some("off") => false,
            Some("on") => true,
            Some(_) => bail!("{} must be `on` or `off`", env_name("ADMIN_HANDOFF")),
        };
        Ok(Config {
            admin_handoff,
            extension_timeout,
            data_dir,
            listen,
            management_listen,
            management_host,
            bootstrap_key,
            management_key,
            encryption_key,
            trusted_proxies,
            cookie_secure,
            isolation,
        })
    }
}

pub fn parse_cidrs(list: &str) -> Result<Vec<Cidr>> {
    let mut out = Vec::new();
    for item in list.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let (addr, prefix) = match item.split_once('/') {
            Some((a, p)) => (a, Some(p)),
            None => (item, None),
        };
        let addr: IpAddr = addr
            .parse()
            .map_err(|_| anyhow::anyhow!("invalid address in {item:?}"))?;
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            None => max,
            Some(p) => p
                .parse::<u8>()
                .ok()
                .filter(|p| *p <= max)
                .ok_or_else(|| anyhow::anyhow!("invalid prefix in {item:?}"))?,
        };
        let (addr, prefix) = match addr {
            IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
                Some(v4) => (
                    IpAddr::V4(v4),
                    prefix.checked_sub(96).ok_or_else(|| {
                        anyhow::anyhow!("a mapped IPv4 address needs a prefix of at least /96")
                    })?,
                ),
                None => (addr, prefix),
            },
            IpAddr::V4(_) => (addr, prefix),
        };
        out.push(Cidr { addr, prefix });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }
    fn base() -> Vec<(String, String)> {
        env(&[(&env_name("MANAGEMENT_HOST"), "manage.example.test")])
    }

    #[test]
    fn the_add_on_timeout_cap_is_optional_and_bounded() {
        let name = env_name("EXTENSION_TIMEOUT_SECONDS");
        assert_eq!(Config::from_pairs(&base()).unwrap().extension_timeout, None);
        let mut vars = base();
        vars.push((name.clone(), "7".into()));
        assert_eq!(
            Config::from_pairs(&vars).unwrap().extension_timeout,
            Some(std::time::Duration::from_secs(7))
        );
        for bad in ["0", "3601", "-1", "ten", "1.5"] {
            let mut vars = base();
            vars.push((name.clone(), bad.into()));
            assert!(Config::from_pairs(&vars).is_err(), "{bad}");
        }
    }

    #[test]
    fn supplied_encryption_key_must_be_valid_but_empty_means_unset() {
        use std::os::unix::ffi::OsStringExt;

        let name = env_name("ENCRYPTION_KEY");
        let vars = [
            (
                env_name("MANAGEMENT_HOST").into(),
                "manage.example.test".into(),
            ),
            (name.clone().into(), OsString::from_vec(vec![0xff])),
        ];
        let err = Config::from_os_pairs(vars).unwrap_err();
        assert_eq!(err.to_string(), format!("{name} must be valid UTF-8"));

        // An empty value is treated as absent (Compose interpolation of an unset
        // variable), so the persisted key file stays authoritative.
        let mut vars = base();
        vars.push((name.clone(), String::new()));
        assert!(Config::from_pairs(&vars).unwrap().encryption_key.is_none());

        let mut vars = base();
        vars.push((name.clone(), "not-a-key".into()));
        let err = Config::from_pairs(&vars).unwrap_err().to_string();
        assert!(err.contains(&name), "{err}");
        assert!(!err.contains("not-a-key"), "never echoes the value: {err}");
    }

    #[test]
    fn configured_management_key_is_optional_but_never_empty() {
        let name = env_name("MANAGEMENT_KEY");
        assert!(
            Config::from_pairs(&base())
                .unwrap()
                .management_key
                .is_none()
        );
        let mut v = base();
        v.push((name.clone(), "m".repeat(40)));
        assert_eq!(
            Config::from_pairs(&v).unwrap().management_key.as_deref(),
            Some("m".repeat(40).as_str())
        );
        let mut v = base();
        v.push((name.clone(), String::new()));
        let err = Config::from_pairs(&v).unwrap_err().to_string();
        assert!(
            err.contains(&name) && err.contains("must not be empty"),
            "{err}"
        );
        for bad in [
            "short".to_string(),
            format!("{} {}", "a".repeat(20), "b".repeat(20)),
        ] {
            let mut v = base();
            v.push((name.clone(), bad.clone()));
            let err = Config::from_pairs(&v).unwrap_err().to_string();
            assert!(err.contains(&name), "{err}");
            assert!(!err.contains(&bad), "never echoes the value: {err}");
        }
    }

    #[test]
    fn defaults() {
        let c = Config::from_pairs(&base()).unwrap();
        assert_eq!(c.data_dir, PathBuf::from("/data"));
        assert_eq!(c.listen.port(), 8080);
        assert!(c.management_listen.is_none());
        assert!(c.cookie_secure);
        assert!(c.bootstrap_key.is_none());
        assert!(c.management_key.is_none());
    }

    #[test]
    fn management_host_is_required_and_normalised() {
        assert!(Config::from_pairs(&[]).is_err());
        let mut v = env(&[(&env_name("MANAGEMENT_HOST"), "Manage.Example.Test.")]);
        assert_eq!(
            Config::from_pairs(&v).unwrap().management_host,
            "manage.example.test"
        );
        v = env(&[(&env_name("MANAGEMENT_HOST"), "localhost")]);
        assert!(
            Config::from_pairs(&v).is_err(),
            "single label is not an FQDN"
        );
    }

    #[test]
    fn unknown_prefixed_variable_is_an_error_but_others_are_ignored() {
        let mut v = base();
        v.push((env_name("DATA_DIRR"), "/x".into()));
        assert!(
            Config::from_pairs(&v)
                .unwrap_err()
                .to_string()
                .contains("unknown environment variable")
        );
        let mut v = base();
        v.push(("PATH".into(), "/bin".into()));
        v.push((format!("OTHER{ENV_PREFIX}_X"), "1".into()));
        assert!(Config::from_pairs(&v).is_ok());
    }

    #[test]
    fn separate_management_listener_must_differ() {
        let mut v = base();
        v.push((env_name("LISTEN"), "0.0.0.0:8080".into()));
        v.push((env_name("MANAGEMENT_LISTEN"), "127.0.0.1:8080".into()));
        assert!(Config::from_pairs(&v).is_err());
        let mut v = base();
        v.push((env_name("MANAGEMENT_LISTEN"), "0.0.0.0:8081".into()));
        assert_eq!(
            Config::from_pairs(&v)
                .unwrap()
                .management_listen
                .unwrap()
                .port(),
            8081
        );
    }

    #[test]
    fn bootstrap_key_shape_is_checked_and_not_echoed() {
        let mut v = base();
        v.push((env_name("BOOTSTRAP_KEY"), "short".into()));
        let err = Config::from_pairs(&v).unwrap_err().to_string();
        assert!(!err.contains("short\""), "{err}");
        let mut v = base();
        v.push((env_name("BOOTSTRAP_KEY"), "k".repeat(40)));
        assert!(Config::from_pairs(&v).unwrap().bootstrap_key.is_some());
        let mut v = base();
        v.push((
            env_name("BOOTSTRAP_KEY"),
            format!("{} {}", "a".repeat(20), "b".repeat(20)),
        ));
        assert!(Config::from_pairs(&v).is_err(), "whitespace refused");
    }

    #[test]
    fn bad_values_fail_cleanly() {
        for (k, val) in [
            ("LISTEN", "nope"),
            ("COOKIE_SECURE", "maybe"),
            ("TRUSTED_PROXIES", "10.0.0.0/33"),
            ("TRUSTED_PROXIES", "0.0.0.0/0"),
            ("TRUSTED_PROXIES", "10.0.0.1, ::/0"),
            ("ENCRYPTION_KEY", "AAAA"),
            ("MANAGEMENT_KEY", ""),
            ("MANAGEMENT_KEY", "too-short"),
            ("DATA_DIR", "relative"),
        ] {
            let mut v = base();
            v.push((env_name(k), val.into()));
            assert!(Config::from_pairs(&v).is_err(), "{k}={val}");
        }
        let mut v = base();
        v.push((env_name("TRUSTED_PROXIES"), "10.0.0.0/8, ::1".into()));
        assert_eq!(Config::from_pairs(&v).unwrap().trusted_proxies.len(), 2);
    }
}
