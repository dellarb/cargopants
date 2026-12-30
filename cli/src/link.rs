use crate::{Action, checked};
use anyhow::{Context, Result, ensure};
use dialoguer::{FuzzySelect, Input, Password};
use reqwest::{
    Method, Url,
    blocking::{Client, RequestBuilder},
    redirect::Policy,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{env, fs, net::IpAddr, path::PathBuf, time::Duration};

#[derive(Default, Deserialize, Serialize)]
struct Link {
    url: String,
    key: String,
    app: String,
}

#[derive(Deserialize)]
pub struct App {
    pub id: String,
    pub hostname: String,
    pub pocketbase: String,
}

pub struct Api {
    client: Client,
    link: Link,
    pub app: App,
}

impl Api {
    /// D158: the app URL a person can open. The gateway returns the working URL for its mode
    /// (D152's LAN base in automatic LAN mode); when it names a `.localhost` host that the
    /// linked server (a private LAN address) cannot use as-is, the same LAN address rule the
    /// dashboard applies (D152) is derived here instead. A configured domain, HTTPS URL or a
    /// loopback link is returned unchanged.
    pub fn display_url(&self, url: &str) -> String {
        let Ok(parsed) = Url::parse(url) else {
            return url.to_string();
        };
        let Some(host) = parsed.host_str() else {
            return url.to_string();
        };
        let Some(label) = host
            .strip_suffix(".localhost")
            .filter(|l| !l.is_empty() && !l.contains('.'))
        else {
            return url.to_string();
        };
        let Ok(server) = Url::parse(&self.link.url) else {
            return url.to_string();
        };
        let Some(ip) = server.host_str().and_then(|h| {
            h.parse::<std::net::Ipv4Addr>()
                .ok()
                .filter(|v4| v4.is_private())
        }) else {
            return url.to_string();
        };
        let port = server.port_or_known_default().unwrap_or(80);
        format!(
            "http://{label}.{}.sslip.io:{port}",
            ip.to_string().replace('.', "-")
        )
    }
    pub fn request(&self, method: Method, path: &str) -> RequestBuilder {
        self.client
            .request(
                method,
                format!("{}/api/v1/apps/{}/{path}", self.link.url, self.app.id),
            )
            .bearer_auth(&self.link.key)
    }

    pub fn active(&self) -> Result<Option<Value>> {
        #[derive(Deserialize)]
        struct List {
            releases: Vec<Value>,
        }
        let list: List = checked(self.request(Method::GET, "releases"))?.json()?;
        Ok(list.releases.into_iter().find(|r| r["active"] == true))
    }
}

fn path() -> Result<PathBuf> {
    let dir = env::current_dir()?.canonicalize()?;
    let hash = Sha256::digest(dir.as_os_str().as_encoded_bytes());
    let config = dirs::config_dir()
        .context("no user config directory")?
        .join("cargopants/links");
    ensure!(
        !config.starts_with(&dir),
        "keep user config outside the project"
    );
    Ok(config.join(format!("{hash:x}.json")))
}

fn eligible(action: &Action, caller: &Value, app: &str) -> bool {
    let scope = &caller["scope"];
    let permissions = match scope["type"].as_str() {
        Some("app") if scope["app"] == app => &caller["effective_permissions"],
        Some("apps") => {
            let Some(entry) = caller["effective_apps"]
                .as_array()
                .and_then(|a| a.iter().find(|s| s["app"] == app))
            else {
                return false;
            };
            &entry["permissions"]
        }
        _ => return false,
    };
    let upload = permissions["upload_releases"] == true;
    let deploy = permissions["deploy"] == true;
    match action {
        Action::Push { .. } => upload,
        Action::Deploy { version, .. } => deploy && (version.is_some() || upload),
        _ => upload || deploy,
    }
}

/// D157: one client for the server origin. Redirects are never followed, so the key stays with
/// the origin the user chose. Loopback and a private LAN address are contacted directly, never
/// through a proxy that could read the key; the `localhost` names resolve to the loopback
/// address (the server's own temporary addresses, D152, are `*.localhost`).
fn cli_client(url: &Url) -> Client {
    let host = url.host_str().unwrap_or_default();
    let (local, private) = plain_http_class(url).unwrap_or_default();
    let mut builder = Client::builder().redirect(Policy::none());
    if local || private {
        builder = builder.no_proxy();
    }
    if local && (host == "localhost" || host.ends_with(".localhost")) {
        builder = builder.resolve(host, ([127, 0, 0, 1], 0).into());
    }
    builder
        .timeout(Duration::from_secs(155))
        .build()
        .expect("HTTP client")
}

pub fn connect(action: &Action, interactive: bool) -> Result<Api> {
    let explicit = matches!(action, Action::Link);
    let env_link = ["CARGOPANTS_URL", "CARGOPANTS_KEY", "CARGOPANTS_APP"]
        .iter()
        .any(|k| env::var_os(k).is_some());
    let mut link = if env_link {
        Link {
            url: env::var("CARGOPANTS_URL").context("set CARGOPANTS_URL")?,
            key: env::var("CARGOPANTS_KEY").context("set CARGOPANTS_KEY")?,
            app: env::var("CARGOPANTS_APP").unwrap_or_default(),
        }
    } else if !explicit && path()?.try_exists()? {
        serde_json::from_slice(&fs::read(path()?)?)?
    } else {
        ensure!(
            interactive,
            "run cargopants link or set CARGOPANTS_URL, CARGOPANTS_KEY and CARGOPANTS_APP"
        );
        Link {
            url: Input::new().with_prompt("Server URL").interact_text()?,
            ..Link::default()
        }
    };
    let url = Url::parse(link.url.trim())?;
    let (local, private) = plain_http_class(&url)?;
    ensure!(
        url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none()
            && url.username().is_empty()
            && url.password().is_none()
            && (url.scheme() == "https" || (url.scheme() == "http" && (local || private))),
        "use the HTTPS server origin (HTTP only on loopback or a private LAN address)"
    );
    if private {
        eprintln!(
            "Warning: {} is a private LAN address over plain HTTP. Your app key and the code you \
             send travel unencrypted on that network.",
            url.origin().ascii_serialization()
        );
    }
    link.url = url.origin().ascii_serialization();
    let client = cli_client(&url);
    let mut save = explicit || !env_link && link.key.is_empty();
    let info: Value = loop {
        if link.key.is_empty() {
            ensure!(interactive && !env_link, "a scoped API key is required");
            link.key = Password::new().with_prompt("API key").interact()?;
        }
        let request = client
            .get(format!("{}/api/v1/info", link.url))
            .bearer_auth(&link.key);
        let response = request.send()?;
        if response.status() == 401 && interactive && !env_link {
            eprintln!("Invalid key for {}. Try again.", link.url);
            link.key.clear();
            save = true;
            continue;
        }
        ensure!(
            response.status().is_success(),
            "key verification failed ({})",
            response.status()
        );
        break response.json()?;
    };
    ensure!(
        matches!(
            info["caller"]["scope"]["type"].as_str(),
            Some("app" | "apps")
        ),
        "use an app-scoped key"
    );
    #[derive(Deserialize)]
    struct Apps {
        apps: Vec<App>,
    }
    let list: Apps = checked(
        client
            .get(format!("{}/api/v1/apps", link.url))
            .bearer_auth(&link.key),
    )?
    .json()?;
    let mut choices: Vec<_> = list
        .apps
        .into_iter()
        .filter(|a| {
            (link.app.is_empty() || a.id == link.app) && eligible(action, &info["caller"], &a.id)
        })
        .collect();
    let needed = match action {
        Action::Push { .. } => "Upload code",
        Action::Deploy { version: None, .. } => "Upload code and Deploy",
        Action::Deploy { .. } => "Deploy",
        _ => "Upload code or Deploy",
    };
    ensure!(
        !choices.is_empty(),
        "no eligible app. Check the app ID and key permissions ({needed})"
    );
    let index = if choices.len() == 1 {
        0
    } else {
        ensure!(interactive, "set CARGOPANTS_APP to choose an app");
        let labels: Vec<_> = choices
            .iter()
            .map(|a| format!("{} ({})", a.id, a.hostname))
            .collect();
        FuzzySelect::new()
            .with_prompt("Select an app")
            .items(&labels)
            .interact()?
    };
    let app = choices.swap_remove(index);
    link.app = app.id.clone();
    if save {
        let file = path()?;
        let parent = file.parent().unwrap();
        fs::create_dir_all(parent)?;
        let temp = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(&temp, &link)?;
        temp.persist(file)?;
    }
    Ok(Api { client, link, app })
}

/// D157: `(loopback, private LAN)` for a server origin. The key may cross plain HTTP only
/// to loopback (with no proxy in the way) or to a literal private LAN address (RFC 1918 or
/// IPv6 unique-local). A host name is never resolved here: it would send the key to
/// whatever the resolver answers.
fn plain_http_class(url: &Url) -> Result<(bool, bool)> {
    let host = url.host_str().context("missing server hostname")?;
    if host == "localhost" || host.ends_with(".localhost") {
        return Ok((true, false));
    }
    // `host_str` keeps the brackets of an IPv6 literal; only a literal can be classified.
    let Some(ip) = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .and_then(|h| h.parse::<std::net::Ipv6Addr>().ok())
        .map(IpAddr::V6)
        .or_else(|| host.parse::<std::net::Ipv4Addr>().ok().map(IpAddr::V4))
    else {
        return Ok((false, false));
    };
    // An IPv4-mapped IPv6 literal (`::ffff:192.168.1.20`) is the same host as its IPv4 form.
    let ip = match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
        v4 => v4,
    };
    if ip.is_loopback() {
        return Ok((true, false));
    }
    let private = match ip {
        IpAddr::V4(v4) => v4.is_private(),
        IpAddr::V6(v6) => v6.segments()[0] & 0xfe00 == 0xfc00,
    };
    Ok((false, private))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn class(raw: &str) -> (bool, bool) {
        plain_http_class(&Url::parse(raw).unwrap()).unwrap()
    }

    #[test]
    fn plain_http_is_classified_by_address_not_by_name() {
        for loopback in [
            "http://localhost:8080",
            "http://app.localhost:8080",
            "http://127.0.0.1:8080",
            "http://127.1.2.3:8080",
            "http://[::1]:8080",
            "http://[::ffff:127.0.0.1]:8080",
        ] {
            assert_eq!(class(loopback), (true, false), "{loopback}");
        }
        for private in [
            "http://10.0.0.5:8080",
            "http://172.16.0.1:8080",
            "http://172.31.255.254:8080",
            "http://192.168.1.20:8080",
            "http://[fd00::1]:8080",
            "http://[::ffff:192.168.1.20]:8080",
        ] {
            assert_eq!(class(private), (false, true), "{private}");
        }
        for public in [
            "http://cargopants.example.com:8080",
            "http://192-168-1-20.sslip.io:8080",
            "http://172.15.0.1:8080",
            "http://172.32.0.1:8080",
            "http://192.169.0.1:8080",
            "http://100.64.0.1:8080",
            "http://169.254.169.254:8080",
            "http://8.8.8.8:8080",
            "http://[2001:db8::1]:8080",
            "http://[fe80::1]:8080",
            "http://0.0.0.0:8080",
        ] {
            assert_eq!(class(public), (false, false), "{public}");
        }
    }

    /// The CLI's own client returns a 302 without following it, so the key in Authorization
    /// is not re-sent to another origin or scheme that a redirect names.
    #[test]
    fn the_cli_client_never_follows_a_redirect() {
        use std::{
            io::{Read, Write},
            net::{TcpListener, TcpStream},
            sync::{
                Arc,
                atomic::{AtomicUsize, Ordering},
            },
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let counted = hits.clone();
        let server = std::thread::spawn(move || {
            for stream in listener.incoming().take(2) {
                let Ok(mut stream) = stream else { break };
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    continue; // the wake-up connection that lets this thread finish
                }
                counted.fetch_add(1, Ordering::SeqCst);
                let _ = stream.write_all(
                    b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:9/elsewhere\r\nContent-Length: 0\r\n\r\n",
                );
            }
        });
        let client = cli_client(&Url::parse(&format!("http://{address}")).unwrap());
        let response = client
            .get(format!("http://{address}/api/v1/info"))
            .bearer_auth("test-secret")
            .send()
            .unwrap();
        assert_eq!(
            response.status(),
            302,
            "the answer is returned, not followed"
        );
        drop(response);
        // Nothing followed the redirect to the Location: the server saw one request.
        let _ = TcpStream::connect(address);
        server.join().unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    /// D158: the printed app URL is the one that works. A `.localhost` URL is kept as the
    /// server gave it on loopback; a LAN link derives the D152 address the dashboard links
    /// to, and a configured domain or HTTPS URL is never rewritten.
    #[test]
    fn the_printed_app_url_uses_the_usable_lan_address() {
        let api = |server: &str| Api {
            client: cli_client(&Url::parse(server).unwrap()),
            link: Link {
                url: server.to_string(),
                key: String::new(),
                app: String::new(),
            },
            app: App {
                id: "notes".into(),
                hostname: "notes.localhost".into(),
                pocketbase: "0.43.3".into(),
            },
        };
        let lan = api("http://192.168.1.20:8080");
        assert_eq!(
            lan.display_url("http://notes.localhost:8080"),
            "http://notes.192-168-1-20.sslip.io:8080"
        );
        // Already the LAN address the gateway derived, or a configured HTTPS URL: unchanged.
        assert_eq!(
            lan.display_url("http://notes.192-168-1-20.sslip.io:8080"),
            "http://notes.192-168-1-20.sslip.io:8080"
        );
        assert_eq!(
            lan.display_url("https://notes.example.test"),
            "https://notes.example.test"
        );
        // A loopback link keeps the `.localhost` URL the dashboard shows there.
        let local = api("http://cargopants.localhost:8080");
        assert_eq!(
            local.display_url("http://notes.localhost:8080"),
            "http://notes.localhost:8080"
        );
        // A name that is not a private address (e.g. an HTTPS server) is left alone.
        let remote = api("https://cargopants.example.test");
        assert_eq!(
            remote.display_url("http://notes.localhost:8080"),
            "http://notes.localhost:8080"
        );
    }
}
