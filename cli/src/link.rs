use crate::{Action, checked};
use anyhow::{Context, Result, ensure};
use dialoguer::{FuzzySelect, Input, Password};
use reqwest::{
    Method, Url,
    blocking::{Client, RequestBuilder},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{env, fs, path::PathBuf, time::Duration};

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
    let host = url.host_str().context("missing server hostname")?;
    let local_name = host == "localhost" || host.ends_with(".localhost");
    let local = local_name || matches!(host, "127.0.0.1" | "[::1]");
    ensure!(
        url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none()
            && url.username().is_empty()
            && url.password().is_none()
            && (url.scheme() == "https" || (url.scheme() == "http" && local)),
        "use the HTTPS server origin (HTTP only on loopback)"
    );
    link.url = url.origin().ascii_serialization();
    let mut builder = Client::builder();
    if local {
        builder = builder.no_proxy();
        if local_name {
            builder = builder.resolve(host, ([127, 0, 0, 1], 0).into());
        }
    }
    let client = builder
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(155))
        .build()?;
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
