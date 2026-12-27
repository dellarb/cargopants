use anyhow::{Context, Result, ensure};
use flate2::read::GzDecoder;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};
use walkdir::WalkDir;

const FOLDERS: [&str; 3] = ["pb_hooks", "pb_migrations", "pb_public"];
const LIMIT: u64 = 64 * 1024 * 1024;

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    build: Option<String>,
    output: Option<PathBuf>,
}

pub struct Upload {
    pub version: String,
    pub body: Vec<u8>,
    pub base: Option<String>,
}

fn read_json(path: &str) -> Result<Option<Value>> {
    let path = Path::new(path);
    if !path.try_exists()? {
        return Ok(None);
    }
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= 65536,
        "expected a small regular file at {}",
        path.display()
    );
    Ok(Some(serde_json::from_reader(File::open(path)?)?))
}

fn ignored(path: &Path) -> bool {
    path.file_name().is_some_and(|n| {
        let name = n.to_string_lossy().to_ascii_lowercase();
        matches!(
            name.as_str(),
            ".git" | "pb_data" | ".env" | "cargopants.json"
        ) || name.starts_with(".env.")
    })
}

fn build(command: &str) -> Result<()> {
    ensure!(!command.trim().is_empty(), "empty build command");
    #[cfg(windows)]
    let shell = ("cmd.exe", "/C");
    #[cfg(not(windows))]
    let shell = ("sh", "-c");
    let status = Command::new(shell.0)
        .arg(shell.1)
        .arg(command)
        .env_remove("CARGOPANTS_KEY")
        .stdin(Stdio::null())
        .stdout(Stdio::from(io::stderr()))
        .status()?;
    ensure!(status.success(), "build failed ({status})");
    Ok(())
}

pub fn prepare(skip: bool, runtime: &str, active: Option<Value>) -> Result<Upload> {
    let config: Config =
        serde_json::from_value(read_json("cargopants.json")?.unwrap_or(json!({})))?;
    let mut manifest = active
        .as_ref()
        .map(|r| r["manifest"].clone())
        .unwrap_or(json!({}));
    if let Some(local) = read_json("manifest.json")? {
        manifest
            .as_object_mut()
            .context("invalid base manifest")?
            .extend(local.as_object().context("invalid manifest.json")?.clone());
    }
    ensure!(
        manifest.is_object()
            && manifest["runtime"].is_null()
            && active
                .as_ref()
                .is_none_or(|r| r["manifest"]["runtime"].is_null()),
        "only stock PocketBase releases can be packaged"
    );
    if !skip && let Some(cmd) = config.build {
        build(&cmd)?;
    }

    let mut tar = tar::Builder::new(Vec::new());
    let mut replace = Vec::new();
    let mut has_icon = false;
    for folder in FOLDERS {
        let output = config.output.as_deref().filter(|_| folder == "pb_public");
        let root = output.unwrap_or(Path::new(folder));
        if output.is_none() && !root.try_exists()? {
            continue;
        }
        let mut current = PathBuf::new();
        ensure!(
            root.components().any(|c| matches!(c, Component::Normal(_))),
            "output must name a project subdirectory"
        );
        for segment in root.components() {
            ensure!(
                matches!(segment, Component::Normal(_) | Component::CurDir),
                "output must stay inside the project"
            );
            current.push(segment);
            ensure!(
                !ignored(&current)
                    && current
                        .symlink_metadata()
                        .with_context(|| format!("checking {}", current.display()))?
                        .is_dir(),
                "expected a real directory at {}",
                current.display()
            );
        }
        let mut count = 0;
        for entry in WalkDir::new(root)
            .min_depth(1)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|e| !ignored(e.path()))
        {
            let entry = entry?;
            if entry.file_type().is_dir() {
                continue;
            }
            ensure!(
                entry.file_type().is_file(),
                "refusing link or special file {}",
                entry.path().display()
            );
            let name = Path::new(folder).join(entry.path().strip_prefix(root)?);
            let name = name
                .to_str()
                .context("expected UTF-8 filename")?
                .replace(std::path::MAIN_SEPARATOR, "/");
            has_icon |= manifest["icon"] == name;
            let file = File::open(entry.path())?;
            let size = file.metadata()?.len();
            ensure!(
                size <= LIMIT && tar.get_ref().len() as u64 + size <= LIMIT,
                "tar exceeds 64 MiB"
            );
            append(&mut tar, &name, size, file.take(size))?;
            count += 1;
        }
        ensure!(
            count > 0,
            "{} has no publishable files. Remove it to preserve the remote folder",
            root.display()
        );
        replace.push(folder);
    }
    ensure!(!replace.is_empty(), "no PocketBase folders to package");
    if replace.contains(&"pb_public") && !has_icon {
        manifest.as_object_mut().unwrap().remove("icon");
    }
    let version = format!(
        "v{}",
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    );
    manifest["version"] = json!(version);
    manifest["pocketbase"] = json!(runtime);
    let bytes = serde_json::to_vec(&manifest)?;
    append(
        &mut tar,
        "manifest.json",
        bytes.len() as u64,
        bytes.as_slice(),
    )?;
    let body = tar.into_inner()?;
    ensure!(body.len() as u64 <= LIMIT, "tar exceeds 64 MiB");
    let base = if let Some(r) = active {
        Some(format!(
            "{} {} {}",
            r["version"].as_str().context("missing base version")?,
            r["content_hash"].as_str().context("missing base hash")?,
            replace.join(" ")
        ))
    } else {
        None
    };
    Ok(Upload {
        body,
        version,
        base,
    })
}

fn append(tar: &mut tar::Builder<Vec<u8>>, name: &str, size: u64, data: impl Read) -> Result<()> {
    let mut h = tar::Header::new_gnu();
    h.set_mode(0o644);
    h.set_size(size);
    tar.append_data(&mut h, name, data)?;
    Ok(())
}

// Only publish after validating the whole download, including the gzip trailer.
pub fn extract(input: impl Read) -> Result<()> {
    let stage = tempfile::tempdir_in(".")?;
    let mut archive = tar::Archive::new(GzDecoder::new(input).take(550 * 1024 * 1024));
    let mut total = 0u64;
    for (index, entry) in archive.entries()?.enumerate() {
        let mut file = entry?;
        ensure!(
            index < 10000 && file.header().entry_type() == tar::EntryType::Regular,
            "invalid release entry"
        );
        total = total
            .checked_add(file.size())
            .context("invalid release size")?;
        ensure!(total <= 512 * 1024 * 1024, "release too large");
        let path = file.path()?.into_owned();
        ensure!(
            path.components().all(|c| matches!(c, Component::Normal(_)))
                && !path.to_string_lossy().contains(['\\', ':'])
                && (path == Path::new("manifest.json")
                    || path == Path::new("pb_runtime/pocketbase")
                    || FOLDERS
                        .into_iter()
                        .chain(["source"])
                        .any(|f| path.starts_with(f) && path != Path::new(f))),
            "invalid release path"
        );
        let dest = stage.path().join(path);
        fs::create_dir_all(dest.parent().unwrap())?;
        let mut out = File::create_new(dest)?;
        ensure!(
            io::copy(&mut file, &mut out)? == file.size(),
            "truncated release"
        );
    }
    let mut decoder = archive.into_inner();
    io::copy(&mut decoder, &mut io::sink())?;
    ensure!(
        decoder.limit() > 0 && stage.path().join("manifest.json").is_file(),
        "invalid release archive"
    );
    let entries = fs::read_dir(stage.path())?.collect::<io::Result<Vec<_>>>()?;
    for item in &entries {
        let dest = PathBuf::from(item.file_name());
        ensure!(
            !dest.try_exists()? && !dest.is_symlink(),
            "{} already exists. Pull into a fresh directory",
            dest.display()
        );
    }
    for item in entries {
        fs::rename(item.path(), item.file_name())?;
    }
    Ok(())
}
