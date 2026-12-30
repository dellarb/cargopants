//! Optional client for the public management API.
mod link;
mod package;

use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use reqwest::blocking::{RequestBuilder, Response};
use serde_json::{Value, json};
use std::{
    env,
    io::{self, IsTerminal},
    process::ExitCode,
};

#[derive(Parser)]
#[command(version, about = "Publish PocketBase projects to Cargo Pants")]
struct Args {
    /// Print one JSON result and disable prompts
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Save or change this directory's server, key and app
    Link,
    /// Build and upload without activating
    Push {
        #[arg(long)]
        skip_build: bool,
    },
    /// Build, upload and activate, or activate an existing version
    Deploy {
        #[arg(conflicts_with = "skip_build")]
        version: Option<String>,
        #[arg(long)]
        skip_build: bool,
    },
    /// Download active or specified release code into this directory
    Pull { version: Option<String> },
}

fn checked(request: RequestBuilder) -> Result<Response> {
    let response = request.send()?;
    let status = response.status();
    if !status.is_success() {
        let body = response.json::<Value>().unwrap_or_default();
        let err = &body["error"];
        anyhow::bail!(
            "{status} {}: {} {}",
            err["code"].as_str().unwrap_or_default(),
            err["message"].as_str().unwrap_or_default(),
            err.get("details").map(Value::to_string).unwrap_or_default()
        );
    }
    Ok(response)
}

fn run(args: Args) -> Result<Value> {
    let interactive = !args.json
        && env::var_os("CI").is_none()
        && io::stdin().is_terminal()
        && io::stderr().is_terminal();
    let api = link::connect(&args.command, interactive)?;
    let app = &api.app.id;
    if !args.json {
        eprintln!("Target {app} ({})", api.app.hostname);
    }
    let version = match args.command {
        Action::Link => return Ok(json!({"action":"linked","app":app})),
        Action::Deploy {
            version: Some(v), ..
        } => v,
        Action::Pull { version } => {
            let v = match version {
                Some(v) => v,
                None => api.active()?.context("no active release")?["version"]
                    .as_str()
                    .context("missing version")?
                    .to_owned(),
            };
            ensure!(valid_version(&v), "invalid release version");
            let response =
                checked(api.request(reqwest::Method::GET, &format!("releases/{v}/download")))?;
            package::extract(response)?;
            return Ok(json!({"action":"pulled","app":app,"version":v}));
        }
        Action::Push { skip_build }
        | Action::Deploy {
            version: None,
            skip_build,
        } => {
            let upload = package::prepare(skip_build, &api.app.pocketbase, api.active()?)?;
            let mut request = api
                .request(reqwest::Method::POST, "releases")
                .header("Content-Type", "application/x-tar");
            if let Some(base) = upload.base {
                request = request.header("X-Release-Base", base);
            }
            let result: Value = checked(request.body(upload.body))?.json()?;
            let v = result["release"]["version"]
                .as_str()
                .context("missing uploaded version")?;
            ensure!(v == upload.version, "unexpected uploaded version");
            if matches!(args.command, Action::Push { .. }) {
                return Ok(json!({"action":"uploaded","app":app,"version":v}));
            }
            if !args.json {
                eprintln!("Uploaded {v}");
            }
            v.to_owned()
        }
    };
    ensure!(valid_version(&version), "invalid release version");
    let result: Value = checked(
        api.request(reqwest::Method::PUT, "active")
            .json(&json!({"version":version})),
    )
    .with_context(|| {
        format!("activating {version} on {app} (check active release before retrying)")
    })?
    .json()?;
    ensure!(
        result["active_version"] == version,
        "could not confirm activation of {version}"
    );
    let url = result["url"].as_str().map(|u| api.display_url(u));
    Ok(
        json!({"action":"deployed","app":app,"version":version,"url":url,"outcome":result["outcome"]}),
    )
}

fn valid_version(v: &str) -> bool {
    v.len() <= 64
        && v.starts_with(|c: char| c.is_ascii_alphanumeric())
        && !v.contains("..")
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
}

fn main() -> ExitCode {
    let args = Args::parse();
    let json = args.json;
    match run(args) {
        Ok(value) => {
            if json {
                println!("{value}");
            } else {
                println!(
                    "{} {} {}",
                    value["action"].as_str().unwrap(),
                    value["app"].as_str().unwrap(),
                    value["version"].as_str().unwrap_or("")
                );
                if let Some(url) = value["url"].as_str() {
                    println!("{url}");
                }
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            if json {
                println!("{}", json!({"error":format!("{e:#}")}));
            } else {
                eprintln!("Error: {e:#}");
            }
            ExitCode::FAILURE
        }
    }
}
