//! Operator configuration: the environment variables of docs/settings.md, read once
//! at start (D116: bare, unprefixed names). Nothing else in the process environment
//! is read.

use crate::validate;
use anyhow::{Result, bail, ensure};
use std::ffi::OsString;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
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
    /// D151: `BASE_DOMAIN`. When set it is stored as the app base at each start.
    pub base_domain: Option<String>,
    /// D150: neither address was set, so the D139 default is in use.
    pub management_host_defaulted: bool,
    /// D122: `RETIRED_KEY_VAR` is still set.
    pub retired_key_name: bool,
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
    /// D49: `ISOLATION` (`auto`, the default; `standard`; `strict`).
    pub isolation: crate::isolation::Mode,
    /// D135: effective UUID grants for this gateway lifetime.
    /// D135: the server gate for custom PocketBase releases.
    pub custom_runtime: bool,
    pub disable_cloudflare_preview: bool,
}

/// D122: the first-start key's old variable. Its value is never read.
pub const RETIRED_KEY_VAR: &str = "BOOTSTRAP_KEY";

pub use crate::naming::DEFAULT_MANAGEMENT_HOST;

/// D151: the management hostname and the supplied app base. `BASE_DOMAIN` alone puts the
/// dashboard at its default label under that domain; `MANAGEMENT_HOST` overrides the name.
/// Empty values count as unset. Shared with the healthcheck, so both ask for the same name.
pub fn addresses(
    management_host: Option<&str>,
    base_domain: Option<&str>,
) -> Result<(String, Option<String>), String> {
    let base = base_domain
        .filter(|v| !v.is_empty())
        .map(|v| validate::base_domain(v).map_err(|e| format!("{}: {e}", var_name("BASE_DOMAIN"))))
        .transpose()?;
    let host = match (management_host.filter(|v| !v.is_empty()), &base) {
        (Some(h), _) => validate::normalise_fqdn(h)
            .map_err(|e| format!("{}: {e}", var_name("MANAGEMENT_HOST")))?,
        (None, Some(b)) => {
            validate::normalise_fqdn(&format!("{}.{b}", crate::naming::DEFAULT_MANAGEMENT_LABEL))
                .map_err(|e| format!("{}: {e}", var_name("BASE_DOMAIN")))?
        }
        (None, None) => DEFAULT_MANAGEMENT_HOST.into(),
    };
    Ok((host, base))
}

/// The operator environment variables. docs/settings.md lists each one (scripts/check.sh checks).
pub const OPERATOR_VARS: &[&str] = &[
    "DATA_DIR",
    "LISTEN",
    "MANAGEMENT_LISTEN",
    "BASE_DOMAIN",
    "MANAGEMENT_HOST",
    "MANAGEMENT_KEY",
    RETIRED_KEY_VAR,
    "ISOLATION",
    "APPS_CUSTOM_RUNTIME",
    "DISABLE_CLOUDFLARE_PREVIEW",
    "ENCRYPTION_KEY",
    "TRUSTED_PROXIES",
    "COOKIE_SECURE",
];

/// The operator variable's name: D116, bare and unprefixed (`var_name("DATA_DIR")`).
pub fn var_name(name: &str) -> String {
    name.to_string()
}

/// D152: the RFC 1918 address a host name literally is, else `None`.
pub fn private_ipv4(host: &str) -> Option<Ipv4Addr> {
    host.parse().ok().filter(Ipv4Addr::is_private)
}

/// D152: the temporary app base for a LAN address (wildcard DNS by sslip.io).
pub fn lan_base(ip: Ipv4Addr) -> String {
    format!("{}.sslip.io", ip.to_string().replace('.', "-"))
}

impl Config {
    /// D152: nothing about the address was configured, and this is a plain-HTTP, one-port
    /// install. A stored base domain (read live) also turns automatic mode off.
    pub fn automatic_addresses(&self) -> bool {
        self.management_host_defaulted && !self.cookie_secure && self.management_listen.is_none()
    }

    pub fn from_env() -> Result<Config> {
        Self::from_os_pairs(std::env::vars_os())
    }

    fn from_os_pairs(vars: impl IntoIterator<Item = (OsString, OsString)>) -> Result<Config> {
        let mut settings = Vec::new();
        for (name, value) in vars {
            let Ok(name) = name.into_string() else {
                continue;
            };
            if !OPERATOR_VARS.contains(&name.as_str()) {
                continue;
            }
            let value = value
                .into_string()
                .map_err(|_| anyhow::anyhow!("{name} must be valid UTF-8"))?;
            settings.push((name, value));
        }
        Self::from_pairs(&settings)
    }

    /// Testable core: `vars` is the whole environment as (name, value) pairs.
    pub fn from_pairs(vars: &[(String, String)]) -> Result<Config> {
        for (k, _) in vars {
            ensure!(
                OPERATOR_VARS.contains(&k.as_str()),
                "unknown environment variable {k}"
            );
        }
        let get = |name: &str| vars.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone());
        let data_dir = PathBuf::from(get("DATA_DIR").unwrap_or_else(|| "/data".into()));
        ensure!(
            data_dir.is_absolute(),
            "{} must be an absolute path",
            var_name("DATA_DIR")
        );
        let listen = get("LISTEN").unwrap_or_else(|| "0.0.0.0:8080".into());
        let listen: SocketAddr = listen
            .parse()
            .map_err(|_| anyhow::anyhow!("{} is not a socket address", var_name("LISTEN")))?;
        let management_listen = match get("MANAGEMENT_LISTEN").filter(|v| !v.is_empty()) {
            None => None,
            Some(v) => {
                let a: SocketAddr = v.parse().map_err(|_| {
                    anyhow::anyhow!("{} is not a socket address", var_name("MANAGEMENT_LISTEN"))
                })?;
                ensure!(
                    a != listen
                        && !(a.port() == listen.port()
                            && (a.ip().is_unspecified() || listen.ip().is_unspecified())),
                    "{} must differ from {}",
                    var_name("MANAGEMENT_LISTEN"),
                    var_name("LISTEN")
                );
                Some(a)
            }
        };
        // D139: browsers resolve every `.localhost` name to this machine, apps included, so
        // a trial needs no DNS and no hosts file.
        let supplied_host = get("MANAGEMENT_HOST").filter(|v| !v.is_empty());
        let (management_host, base_domain) =
            addresses(supplied_host.as_deref(), get("BASE_DOMAIN").as_deref())
                .map_err(anyhow::Error::msg)?;
        let management_host_defaulted = supplied_host.is_none() && base_domain.is_none();
        // D122: the name this key had before `MANAGEMENT_KEY` replaced it. Only its presence
        // matters: startup says what to do about it.
        let retired_key_name = get(RETIRED_KEY_VAR).is_some_and(|v| !v.is_empty());
        let management_key = match get("MANAGEMENT_KEY") {
            None => None,
            Some(k) => {
                validate::management_key(&k)
                    .map_err(|e| anyhow::anyhow!("{}: {e}", var_name("MANAGEMENT_KEY")))?;
                Some(k)
            }
        };
        // An empty value is "not supplied": a Compose file that interpolates an
        // unset variable must fall back to the persisted key, not fail or overwrite it.
        let encryption_key = match get("ENCRYPTION_KEY").filter(|v| !v.is_empty()) {
            None => None,
            Some(k) => Some(
                crate::crypto::parse_key(&k)
                    .map_err(|e| anyhow::anyhow!("{}: {e}", var_name("ENCRYPTION_KEY")))?,
            ),
        };
        let trusted_proxies = match get("TRUSTED_PROXIES") {
            None => Vec::new(),
            Some(v) => trusted_proxies(&v, || {
                std::fs::read_to_string("/proc/net/route").unwrap_or_default()
            })
            .map_err(|e| anyhow::anyhow!("{}: {e}", var_name("TRUSTED_PROXIES")))?,
        };
        ensure!(
            trusted_proxies.iter().all(|c| c.prefix > 0),
            "{}: a /0 entry would trust every peer; list the proxy's own address or network",
            var_name("TRUSTED_PROXIES")
        );
        // D128: plain HTTP is the default (a laptop trial needs no proxy); an
        // HTTPS deployment sets `true` and the dashboard is then Secure-only.
        let cookie_secure = match get("COOKIE_SECURE").as_deref() {
            None | Some("false") => false,
            Some("true") => true,
            Some(_) => bail!("{} must be `true` or `false`", var_name("COOKIE_SECURE")),
        };
        let isolation = match get("ISOLATION").as_deref() {
            None => crate::isolation::Mode::Auto,
            Some(v) => crate::isolation::Mode::parse(v).ok_or_else(|| {
                anyhow::anyhow!(
                    "{} must be `auto`, `standard` or `strict`",
                    var_name("ISOLATION")
                )
            })?,
        };
        let custom_runtime = match get("APPS_CUSTOM_RUNTIME").as_deref() {
            None | Some("false") => false,
            Some("true") => true,
            Some(_) => bail!(
                "{} must be `true` or `false`",
                var_name("APPS_CUSTOM_RUNTIME")
            ),
        };
        Ok(Config {
            custom_runtime,
            disable_cloudflare_preview: match get("DISABLE_CLOUDFLARE_PREVIEW").as_deref() {
                None | Some("false") => false,
                Some("true") => true,
                Some(_) => bail!("DISABLE_CLOUDFLARE_PREVIEW must be `true` or `false`"),
            },
            data_dir,
            listen,
            management_listen,
            management_host,
            base_domain,
            management_host_defaulted,
            retired_key_name,
            management_key,
            encryption_key,
            trusted_proxies,
            cookie_secure,
            isolation,
        })
    }
}

/// D132: `TRUSTED_PROXIES`, where the word `gateway` stands for the container's default gateway:
/// the peer address of everything that arrives through a port Docker publishes on loopback.
/// Without a default route it stands for nothing, so nothing extra is trusted.
fn trusted_proxies(list: &str, routes: impl FnOnce() -> String) -> Result<Vec<Cidr>> {
    let (words, addresses): (Vec<&str>, Vec<&str>) =
        list.split(',').partition(|s| s.trim() == "gateway");
    let mut out = parse_cidrs(&addresses.join(","))?;
    if !words.is_empty() {
        match default_gateway(&routes()) {
            Some(addr) => out.push(Cidr { addr, prefix: 32 }),
            None => eprintln!(
                "{}: no default gateway found, so `gateway` trusts nothing",
                var_name("TRUSTED_PROXIES")
            ),
        }
    }
    Ok(out)
}

/// The IPv4 default gateway in a `/proc/net/route` table, whose addresses are hexadecimal in
/// the machine's own byte order.
fn default_gateway(table: &str) -> Option<IpAddr> {
    table
        .lines()
        .skip(1)
        .filter_map(|line| {
            let f: Vec<&str> = line.split_whitespace().collect();
            let hex = |i: usize| u32::from_str_radix(f.get(i)?, 16).ok();
            let (dest, gateway, mask) = (hex(1)?, hex(2)?, hex(7)?);
            let metric: u32 = f.get(6)?.parse().ok()?;
            (dest == 0 && mask == 0 && gateway != 0).then_some((metric, gateway))
        })
        .min()
        .map(|(_, gateway)| IpAddr::from(gateway.to_ne_bytes()))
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
        env(&[("MANAGEMENT_HOST", "manage.example.test")])
    }

    #[test]
    fn supplied_encryption_key_must_be_valid_but_empty_means_unset() {
        use std::os::unix::ffi::OsStringExt;

        let name = var_name("ENCRYPTION_KEY");
        let vars = [
            (
                OsString::from(var_name("MANAGEMENT_HOST")),
                "manage.example.test".into(),
            ),
            (OsString::from(name.clone()), OsString::from_vec(vec![0xff])),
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
        let name = var_name("MANAGEMENT_KEY");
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
        assert!(!c.cookie_secure);
        assert!(!c.retired_key_name);
        assert!(c.management_key.is_none());
    }

    #[test]
    fn management_host_defaults_to_this_machine_and_is_normalised() {
        for none in [vec![], env(&[("MANAGEMENT_HOST", "")])] {
            let c = Config::from_pairs(&none).unwrap();
            assert_eq!(c.management_host, DEFAULT_MANAGEMENT_HOST);
            assert!(c.management_host_defaulted, "D150: the default is flagged");
        }
        let mut v = env(&[("MANAGEMENT_HOST", "Manage.Example.Test.")]);
        let c = Config::from_pairs(&v).unwrap();
        assert_eq!(c.management_host, "manage.example.test");
        assert!(
            !c.management_host_defaulted,
            "a supplied host is not flagged"
        );
        v = env(&[("MANAGEMENT_HOST", "localhost")]);
        assert!(
            Config::from_pairs(&v).is_err(),
            "single label is not an FQDN"
        );
    }

    #[test]
    fn base_domain_alone_names_the_dashboard_and_management_host_overrides_it() {
        let of = |pairs: &[(&str, &str)]| Config::from_pairs(&env(pairs));
        let c = of(&[("BASE_DOMAIN", "Example.Test."), ("MANAGEMENT_HOST", "")]).unwrap();
        assert_eq!(c.management_host, "cargopants.example.test");
        assert_eq!(c.base_domain.as_deref(), Some("example.test"));
        assert!(!c.management_host_defaulted, "an address was chosen");
        let c = of(&[
            ("BASE_DOMAIN", "example.test"),
            ("MANAGEMENT_HOST", "admin.other.test"),
        ])
        .unwrap();
        assert_eq!(c.management_host, "admin.other.test");
        assert_eq!(c.base_domain.as_deref(), Some("example.test"));
        for unset in [vec![], env(&[("BASE_DOMAIN", "")]), base()] {
            let c = Config::from_pairs(&unset).unwrap();
            assert!(
                c.base_domain.is_none(),
                "unset leaves the stored base alone"
            );
        }
        for bad in ["1.2.3.4", "*.example.test", "https://example.test"] {
            let err = of(&[("BASE_DOMAIN", bad)]).unwrap_err().to_string();
            assert!(err.contains("BASE_DOMAIN"), "{err}");
        }
    }

    #[test]
    fn unknown_variable_is_an_error_but_other_process_variables_are_ignored() {
        // D116: the operator variables are bare names; an unknown name in the
        // operator environment is a typo and refused, while unrelated process
        // variables (PATH, and the retired prefixed names) are ignored.
        let mut v = base();
        v.push((var_name("DATA_DIRR"), "/x".into()));
        assert!(
            Config::from_pairs(&v)
                .unwrap_err()
                .to_string()
                .contains("unknown environment variable")
        );
        let mut v = base();
        v.push(("PATH".into(), "/bin".into()));
        assert!(Config::from_pairs(&v).is_err(), "from_pairs is strict");
        v = base();
        v.push(("OTHER_X".to_string(), "1".into()));
        assert!(Config::from_pairs(&v).is_err(), "from_pairs is strict");
        // The from_os_pairs path only forwards the operator names; unrelated
        // process variables (including a retired prefix) are never inspected.
        use std::os::unix::ffi::OsStringExt;
        let vars = [
            (
                OsString::from_vec(b"PATH".to_vec()),
                OsString::from_vec(b"/bin".to_vec()),
            ),
            (
                OsString::from_vec(b"CARGOPANTS_ISOLATION".to_vec()),
                OsString::from_vec(b"strict".to_vec()),
            ),
            (
                OsString::from_vec(b"MANAGEMENT_HOST".to_vec()),
                OsString::from_vec(b"manage.example.test".to_vec()),
            ),
        ];
        assert!(Config::from_os_pairs(vars).is_ok());
    }

    #[test]
    fn separate_management_listener_must_differ() {
        let mut v = base();
        v.push((var_name("LISTEN"), "0.0.0.0:8080".into()));
        v.push((var_name("MANAGEMENT_LISTEN"), "127.0.0.1:8080".into()));
        assert!(Config::from_pairs(&v).is_err());
        let mut v = base();
        v.push((var_name("MANAGEMENT_LISTEN"), "0.0.0.0:8081".into()));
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
    fn management_key_shape_is_checked_and_not_echoed() {
        let with = |name: &str, value: &str| {
            let mut v = base();
            v.push((var_name(name), value.into()));
            Config::from_pairs(&v)
        };
        let err = with("MANAGEMENT_KEY", "short").unwrap_err().to_string();
        assert!(!err.contains("short\""), "{err}");
        assert!(
            with("MANAGEMENT_KEY", &"k".repeat(40))
                .unwrap()
                .management_key
                .is_some()
        );
        let spaced = format!("{} {}", "a".repeat(20), "b".repeat(20));
        assert!(
            with("MANAGEMENT_KEY", &spaced).is_err(),
            "whitespace refused"
        );
        // D122: the old name is only noticed, never read as a key.
        let c = with(RETIRED_KEY_VAR, "short").unwrap();
        assert!(c.retired_key_name && c.management_key.is_none());
        assert!(!with(RETIRED_KEY_VAR, "").unwrap().retired_key_name);
    }

    #[test]
    fn the_word_gateway_trusts_the_default_gateway_only() {
        let hex = |a: [u8; 4]| format!("{:08X}", u32::from_ne_bytes(a));
        let head =
            "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\tMTU\tWindow\tIRTT\n";
        let row = |dest: [u8; 4], gw: [u8; 4], metric: u32, mask: [u8; 4]| {
            format!(
                "eth0\t{}\t{}\t0003\t0\t0\t{metric}\t{}\t0\t0\t0\n",
                hex(dest),
                hex(gw),
                hex(mask)
            )
        };
        let table = format!(
            "{head}{}{}{}",
            row([172, 18, 0, 0], [0; 4], 0, [255, 255, 0, 0]),
            row([0; 4], [10, 9, 9, 1], 100, [0; 4]),
            row([0; 4], [172, 18, 0, 1], 0, [0; 4]),
        );
        let one = |a: &str, prefix| Cidr {
            addr: a.parse().unwrap(),
            prefix,
        };
        assert_eq!(
            trusted_proxies("gateway", || table.clone()).unwrap(),
            [one("172.18.0.1", 32)],
            "the lowest metric wins; the network itself is not trusted"
        );
        assert_eq!(
            trusted_proxies("10.0.0.0/8, gateway", || table.clone()).unwrap(),
            [one("10.0.0.0", 8), one("172.18.0.1", 32)]
        );
        // No default route, and an empty setting: nothing is trusted, and startup continues.
        assert_eq!(trusted_proxies("gateway", || head.into()).unwrap(), []);
        assert_eq!(trusted_proxies("gateway", String::new).unwrap(), []);
        assert_eq!(trusted_proxies("", || table.clone()).unwrap(), []);
        assert!(trusted_proxies("gateways", || table.clone()).is_err());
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
            v.push((var_name(k), val.into()));
            assert!(Config::from_pairs(&v).is_err(), "{k}={val}");
        }
        let mut v = base();
        v.push((var_name("TRUSTED_PROXIES"), "10.0.0.0/8, ::1".into()));
        assert_eq!(Config::from_pairs(&v).unwrap().trusted_proxies.len(), 2);
    }
}
