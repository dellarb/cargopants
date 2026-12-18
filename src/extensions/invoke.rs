//! Workspace invocation (D99): run an operation over files and directories of the calling app's
//! own workspace, with application-relative references instead of uploaded bytes.
//!
//! The request is a JSON body on the same private channel path as an inline call. This module
//! validates it against what the operation declared ([`super::WorkspaceCaps`]), takes the
//! invocation's scopes, expands inputs, runs the worker through an [`Executor`], stages every
//! output in a gateway-owned directory and only then publishes them all at once
//! ([`super::workspace::Workspace::commit`]). The worker never sees a path: it receives bytes and
//! answers with bytes, exactly as for an inline call.
//!
//! ```text
//! {"access": "read" | "read_output" | "read_write",
//!  "inputs": ["reports/q1.pdf", "scans"],      files and directories, workspace-relative
//!  "recursive": true, "suffixes": [".pdf"],     directory expansion
//!  "output": {"path": "out/q1.json"} | {"directory": "out"}, "overwrite": false,
//!  "options": {…}, "on_error": "fail" | "continue"}
//! ```

use super::workspace::{
    Deletion, Fingerprint, Kind, Listed, MAX_FILES, MAX_INPUT_PATHS, MAX_TOTAL_INPUT_BYTES,
    Output as Staged, RelPath, Replace, ScopeGuard, Scopes, Staging, Workspace, WsError,
};
use super::{Access, CallError, Extension, InputKind, Operation, OutputKind, Process};
use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::OwnedSemaphorePermit;

/// The most wall-clock time one workspace invocation may take, however many files it covers.
pub const MAX_INVOCATION: Duration = Duration::from_secs(300);
/// The request body of a workspace invocation.
pub const MAX_REQUEST_BYTES: usize = 64 * 1024;

/// One input as the worker receives it.
pub struct WorkerInput {
    /// The workspace path it came from.
    pub path: String,
    pub bytes: Vec<u8>,
}

/// What a worker call answers with: one result (as for an inline call) and, for operations
/// that produce files, the files and deletions.
#[derive(Default)]
pub struct WorkerOutput {
    pub content_type: String,
    pub meta: Value,
    pub body: Vec<u8>,
    /// Produced files: (name, content type, bytes). For `read_output` the path is relative to
    /// the output directory; for `read_write` it is a workspace path inside a selected scope.
    /// An empty name is a bare document the gateway names after its output or input (D101).
    pub files: Vec<(String, String, Vec<u8>)>,
    /// `read_write` only: files of a selected scope to remove.
    pub deleted: Vec<String>,
}

/// Runs the worker. The production implementation is [`super::Extensions`]; tests supply fixtures.
pub trait Executor: Send + Sync {
    fn call<'a>(
        &'a self,
        extension: &'static Extension,
        op: &'static Operation,
        options: &'a Value,
        access: Access,
        inputs: Vec<WorkerInput>,
        deadline: Duration,
    ) -> BoxFuture<'a, Result<WorkerOutput, CallError>>;
    /// Access is checked again before anything is published.
    fn authorize(&self, _app: &str, _extension: &Extension) -> Result<(), CallError> {
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    access: Option<String>,
    inputs: Option<Vec<String>>,
    recursive: Option<bool>,
    suffixes: Option<Vec<String>>,
    output: Option<OutputSpec>,
    options: Option<Value>,
    on_error: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OutputSpec {
    path: Option<String>,
    directory: Option<String>,
    overwrite: Option<bool>,
}

enum Dest {
    File(RelPath),
    Directory(RelPath),
}

struct Plan {
    access: Access,
    roots: Vec<RelPath>,
    recursive: bool,
    suffixes: Vec<String>,
    dest: Option<Dest>,
    overwrite: bool,
    options: Value,
    keep_going: bool,
}

/// Where the invocation runs and who it runs for.
pub struct Invocation<'a> {
    pub app: &'a str,
    pub app_dir: PathBuf,
    /// The app identity (files written for it belong to it); `None` on hosts without identities.
    pub owner: Option<u32>,
    pub scopes: &'a Arc<Scopes>,
    pub exec: &'a dyn Executor,
    pub extension: &'static Extension,
    pub op: &'static Operation,
    /// The operation's own wall-clock budget per worker call (an operator may have lowered it).
    pub op_timeout: Duration,
}

pub struct Done {
    pub response: Value,
    pub inputs: usize,
    pub outputs: usize,
}

fn unsupported(message: impl Into<String>) -> CallError {
    CallError::Workspace(WsError::unsupported(message))
}
fn malformed(message: impl Into<String>) -> CallError {
    CallError::Malformed(message.into())
}

fn parse(body: &[u8], inv: &Invocation) -> Result<Plan, CallError> {
    let request: Request = serde_json::from_slice(body).map_err(|e| {
        malformed(format!(
            "a workspace request is a JSON object with `inputs`, `output`, `access`, `options`, `recursive`, `suffixes` and `on_error`: {e}"
        ))
    })?;
    let caps = inv.op.workspace.ok_or_else(|| {
        unsupported(format!(
            "`{}` supports inline invocation only (send the document as multipart form data)",
            inv.op.name
        ))
    })?;
    let output = request.output;
    let access = match request.access.as_deref() {
        None if output.is_some() => Access::ReadOutput,
        None => Access::Read,
        Some("read") => Access::Read,
        Some("read_output") => Access::ReadOutput,
        Some("read_write") => Access::ReadWrite,
        Some(_) => {
            return Err(malformed(
                "`access` is `read`, `read_output` or `read_write`",
            ));
        }
    };
    if !caps.access.contains(&access) {
        let supported: Vec<&str> = caps.access.iter().map(|a| a.as_str()).collect();
        return Err(unsupported(format!(
            "`{}` does not support `{}` access; it supports {}",
            inv.op.name,
            access.as_str(),
            supported.join(", ")
        )));
    }
    let roots: Vec<RelPath> = request
        .inputs
        .unwrap_or_default()
        .iter()
        .map(|s| RelPath::parse(s))
        .collect::<Result<_, _>>()
        .map_err(CallError::Workspace)?;
    if roots.len() > MAX_INPUT_PATHS {
        return Err(CallError::Workspace(WsError::limit(format!(
            "an invocation may name at most {MAX_INPUT_PATHS} inputs"
        ))));
    }
    for (i, a) in roots.iter().enumerate() {
        if roots[i + 1..].iter().any(|b| a.overlaps(b)) {
            return Err(CallError::Workspace(WsError::invalid(format!(
                "the inputs overlap at `{a}`; name each file or directory once"
            ))));
        }
    }
    if !roots.is_empty() && caps.inputs == [InputKind::None] {
        return Err(malformed(format!("`{}` takes no inputs", inv.op.name)));
    }
    if roots.is_empty() {
        if !caps.inputs.contains(&InputKind::None) {
            return Err(malformed(
                "`inputs` must name at least one workspace file or directory",
            ));
        }
    } else if roots.len() > 1 && !caps.inputs.contains(&InputKind::Files) {
        return Err(unsupported(format!(
            "`{}` takes one input at a time",
            inv.op.name
        )));
    }
    let overwrite = output.as_ref().and_then(|o| o.overwrite).unwrap_or(false);
    let dest = match (access, output) {
        (Access::Read, None) => None,
        (Access::Read, Some(_)) => {
            return Err(malformed(
                "`output` needs `access: \"read_output\"`; `read` returns results in the response",
            ));
        }
        (Access::ReadWrite, Some(_)) => {
            return Err(malformed(
                "`read_write` changes the inputs in place and takes no `output`",
            ));
        }
        (Access::ReadWrite, None) => {
            if roots.is_empty() {
                return Err(malformed(
                    "`read_write` needs the files or directories it may change in `inputs`",
                ));
            }
            None
        }
        (Access::ReadOutput, None) => {
            return Err(malformed(
                "`read_output` needs `output`: `{\"path\": …}` or `{\"directory\": …}`",
            ));
        }
        (Access::ReadOutput, Some(spec)) => Some(match (spec.path, spec.directory) {
            (Some(p), None) => {
                if !caps.outputs.contains(&OutputKind::File) {
                    return Err(unsupported(format!(
                        "`{}` cannot write a single output file; use `output.directory`",
                        inv.op.name
                    )));
                }
                let p = RelPath::parse(&p).map_err(CallError::Workspace)?;
                if p.is_root() {
                    return Err(CallError::Workspace(WsError::output_invalid(
                        "`output.path` must name a file",
                    )));
                }
                Dest::File(p)
            }
            (None, Some(d)) => {
                if !caps.outputs.contains(&OutputKind::Directory) {
                    return Err(unsupported(format!(
                        "`{}` cannot write an output directory; use `output.path`",
                        inv.op.name
                    )));
                }
                Dest::Directory(RelPath::parse(&d).map_err(CallError::Workspace)?)
            }
            _ => {
                return Err(malformed(
                    "`output` names exactly one of `path` (one file) or `directory`",
                ));
            }
        }),
    };
    if access != Access::ReadOutput && overwrite {
        return Err(malformed("`overwrite` belongs to `output`"));
    }
    if access == Access::Read && !caps.outputs.contains(&OutputKind::Api) {
        return Err(unsupported(format!(
            "`{}` answers with a file; use `read_output` and name an `output`",
            inv.op.name
        )));
    }
    if let Some(d) = &dest {
        let at = match d {
            Dest::File(p) | Dest::Directory(p) => p,
        };
        if let Some(r) = roots.iter().find(|r| r.overlaps(at)) {
            return Err(CallError::Workspace(WsError::output_invalid(format!(
                "the output `{at}` overlaps the input `{r}`; read-only inputs are never written"
            ))));
        }
    }
    let suffixes: Vec<String> = request
        .suffixes
        .unwrap_or_default()
        .into_iter()
        .map(|s| s.to_lowercase())
        .collect();
    if suffixes.len() > 16
        || suffixes
            .iter()
            .any(|s| s.is_empty() || s.len() > 32 || s.contains('/'))
    {
        return Err(malformed(
            "`suffixes` is at most 16 short file name endings such as `.pdf`",
        ));
    }
    let keep_going = match request.on_error.as_deref() {
        None | Some("fail") => false,
        Some("continue") => true,
        Some(_) => return Err(malformed("`on_error` is `fail` or `continue`")),
    };
    if keep_going && caps.process == Process::Together {
        return Err(malformed(
            "`on_error: \"continue\"` applies to operations that process each file separately",
        ));
    }
    let options = request.options.unwrap_or_else(|| json!({}));
    if !options.is_object() {
        return Err(malformed("`options` must be a JSON object"));
    }
    Ok(Plan {
        access,
        roots,
        recursive: request.recursive.unwrap_or(true),
        suffixes,
        dest,
        overwrite,
        options,
        keep_going,
    })
}

struct Item {
    path: RelPath,
    /// The path below its input root (the file name for a file input).
    rel: RelPath,
    fp: Fingerprint,
}

/// The staging area moves in and out of blocking tasks.
struct StageBox(Option<Staging>);
impl StageBox {
    async fn put(&mut self, data: Vec<u8>) -> Result<(String, String), WsError> {
        let mut staging = self.0.take().expect("staging");
        let (staging, result) = tokio::task::spawn_blocking(move || {
            let r = staging.put(&data);
            (staging, r)
        })
        .await
        .map_err(|_| WsError::unavailable("a workspace task was cancelled"))?;
        self.0 = Some(staging);
        result
    }
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, WsError> + Send + 'static,
) -> Result<T, CallError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| CallError::Workspace(WsError::unavailable("a workspace task was cancelled")))?
        .map_err(CallError::Workspace)
}

fn suffix_for(content_type: &str) -> &'static str {
    match content_type {
        "application/json" => ".json",
        "image/png" => ".png",
        "image/jpeg" => ".jpg",
        "image/jp2" => ".jp2",
        "application/pdf" => ".pdf",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => ".docx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => ".xlsx",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation" => ".pptx",
        _ => ".bin",
    }
}

/// An error that belongs to one input (the rest of a batch may still succeed).
fn item_level(e: &CallError) -> bool {
    match e {
        CallError::Worker { .. }
        | CallError::TooLarge(_)
        | CallError::Malformed(_)
        | CallError::Failed(_)
        | CallError::Timeout => true,
        CallError::Workspace(w) => matches!(
            w.code,
            "workspace_modified"
                | "workspace_limit_exceeded"
                | "workspace_unsupported_entry"
                | "workspace_not_found"
        ),
        _ => false,
    }
}

fn error_json(e: CallError) -> Value {
    let api = e.into_api();
    json!({"code": api.code, "message": api.message})
}

pub async fn run(
    inv: Invocation<'_>,
    body: &[u8],
    permit: Option<OwnedSemaphorePermit>,
) -> Result<Done, CallError> {
    let started = Instant::now();
    let plan = parse(body, &inv)?;
    let caps = inv.op.workspace.expect("checked by parse");
    let limits = &inv.extension.limits;
    let _permit = permit;

    // The invocation's scopes: reads for inputs, writes for outputs and in-place scopes.
    let mut wanted: Vec<(RelPath, bool)> = plan
        .roots
        .iter()
        .map(|r| (r.clone(), plan.access == Access::ReadWrite))
        .collect();
    match &plan.dest {
        Some(Dest::File(p) | Dest::Directory(p)) => wanted.push((p.clone(), true)),
        None => {}
    }
    let _guard: ScopeGuard = inv
        .scopes
        .acquire(inv.app, wanted)
        .map_err(CallError::Workspace)?;

    let ws = {
        let (dir, owner) = (inv.app_dir.clone(), inv.owner);
        Arc::new(blocking(move || Workspace::open(&dir, owner)).await?)
    };

    // Expand inputs: each must exist, be a regular file or directory, and fit the operation.
    let roots = plan.roots.clone();
    let (recursive, suffixes) = (plan.recursive, plan.suffixes.clone());
    let wsx = ws.clone();
    let caps_inputs = caps.inputs;
    let (items, scopes): (Vec<Item>, Vec<(RelPath, Kind)>) = blocking(move || {
        let mut items: Vec<Item> = Vec::new();
        let mut scopes: Vec<(RelPath, Kind)> = Vec::new();
        let mut total = 0u64;
        for root in &roots {
            let kind = wsx.kind(root)?;
            let needed = if kind == Kind::Directory {
                InputKind::Directory
            } else {
                InputKind::File
            };
            let accepted = caps_inputs.contains(&needed)
                || (needed == InputKind::File && caps_inputs.contains(&InputKind::Files));
            if !accepted {
                return Err(WsError::unsupported(format!(
                    "`{root}` is {}, which this operation does not take",
                    if kind == Kind::Directory {
                        "a directory"
                    } else {
                        "a file"
                    }
                )));
            }
            scopes.push((root.clone(), kind));
            for (Listed { path, size }, fp) in wsx.expand(root, recursive, &suffixes)? {
                total += size;
                if total > MAX_TOTAL_INPUT_BYTES {
                    return Err(WsError::limit(format!(
                        "the inputs total more than {} MiB",
                        MAX_TOTAL_INPUT_BYTES / (1024 * 1024)
                    )));
                }
                let rel = if kind == Kind::File {
                    RelPath::root().join(path.file_name().unwrap_or_default())
                } else {
                    RelPath::parse(&path.components()[root.components().len()..].join("/"))?
                };
                if items.len() >= MAX_FILES {
                    return Err(WsError::limit(format!(
                        "the inputs hold more than {MAX_FILES} files"
                    )));
                }
                items.push(Item { path, rel, fp });
            }
        }
        Ok((items, scopes))
    })
    .await?;
    if matches!(plan.dest, Some(Dest::File(_))) && caps.process == Process::Each && items.len() != 1
    {
        return Err(CallError::Workspace(WsError::output_invalid(format!(
            "`output.path` takes the result of exactly one input file, but {} were selected; use `output.directory`",
            items.len()
        ))));
    }

    let total = inv
        .op_timeout
        .saturating_mul(items.len().max(1) as u32)
        .min(MAX_INVOCATION);
    let remaining = move || total.saturating_sub(started.elapsed());
    let mut stage = StageBox(Some(ws.staging().map_err(CallError::Workspace)?));
    let replace = if plan.overwrite {
        Replace::Any
    } else {
        Replace::Never
    };

    let mut results: Vec<Value> = Vec::new();
    let mut staged: Vec<Staged> = Vec::new();
    let mut outputs_json: Vec<Value> = Vec::new();
    let mut deletions: Vec<Deletion> = Vec::new();
    let mut deleted_json: Vec<String> = Vec::new();
    let (mut failed, mut inline_bytes) = (0usize, 0usize);

    match caps.process {
        Process::Each => {
            // Where each result goes is known up front (the suffix of a JSON or PNG result is
            // fixed): refuse a clash, or an existing file, before any work is done.
            let mut taken: HashSet<RelPath> = HashSet::new();
            let mut known: Vec<RelPath> = Vec::new();
            for item in &items {
                let base = match &plan.dest {
                    Some(Dest::Directory(d)) => d.join_path(&item.rel),
                    Some(Dest::File(p)) => p.clone(),
                    None => break,
                };
                if !taken.insert(base.clone()) {
                    return Err(CallError::Workspace(WsError::output_invalid(
                        "two inputs would write the same output file",
                    )));
                }
                match (&plan.dest, inv.op.output) {
                    (Some(Dest::File(_)), _) => known.push(base),
                    (_, super::Output::Json) => {
                        known.push(base.with_suffix(".json").map_err(CallError::Workspace)?)
                    }
                    (_, super::Output::Png) => {
                        known.push(base.with_suffix(".png").map_err(CallError::Workspace)?)
                    }
                    _ => {}
                }
            }
            if !plan.overwrite && !known.is_empty() {
                let wsx = ws.clone();
                blocking(move || {
                    for path in &known {
                        if wsx.exists(path)? {
                            return Err(WsError::exists(path));
                        }
                    }
                    Ok(())
                })
                .await?;
            }
            for item in &items {
                if remaining().is_zero() {
                    return Err(CallError::Timeout);
                }
                let step = async {
                    let (wsx, path, fp, max) = (
                        ws.clone(),
                        item.path.clone(),
                        item.fp,
                        limits.max_input_bytes as u64,
                    );
                    let bytes = blocking(move || wsx.read(&path, max, Some(&fp))).await?;
                    let deadline = inv.op_timeout.min(remaining());
                    inv.exec
                        .call(
                            inv.extension,
                            inv.op,
                            &plan.options,
                            plan.access,
                            vec![WorkerInput {
                                path: item.path.to_string(),
                                bytes,
                            }],
                            deadline,
                        )
                        .await
                };
                let reply = match step.await {
                    Ok(r) => r,
                    Err(e)
                        if item_level(&e)
                            && !(matches!(e, CallError::Timeout) && remaining().is_zero()) =>
                    {
                        if !plan.keep_going {
                            return Err(CallError::Input {
                                path: item.path.to_string(),
                                error: Box::new(e),
                            });
                        }
                        failed += 1;
                        results.push(json!({"input": item.path.to_string(), "status": "error", "error": error_json(e)}));
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                let mut entry = json!({
                    "input": item.path.to_string(), "status": "ok",
                    "content_type": reply.content_type,
                });
                if !reply.meta.is_null() {
                    entry["meta"] = reply.meta.clone();
                }
                match &plan.dest {
                    None => {
                        let value: Value = serde_json::from_slice(&reply.body).map_err(|_| {
                            CallError::Failed("the worker's result was not JSON".into())
                        })?;
                        inline_bytes += reply.body.len();
                        if inline_bytes > limits.max_output_bytes {
                            return Err(CallError::Workspace(WsError::limit(
                                "the results are too large for the response; use `read_output` to write them to the workspace",
                            )));
                        }
                        entry["result"] = value;
                    }
                    Some(dest) => {
                        let dest_path = match dest {
                            Dest::File(p) => p.clone(),
                            Dest::Directory(d) => d
                                .join_path(&item.rel)
                                .with_suffix(suffix_for(&reply.content_type))
                                .map_err(CallError::Workspace)?,
                        };
                        let size = reply.body.len();
                        let (name, sha) =
                            stage.put(reply.body).await.map_err(CallError::Workspace)?;
                        let info = json!({
                            "path": dest_path.to_string(), "size": size, "sha256": sha,
                            "content_type": reply.content_type,
                        });
                        entry["output"] = info.clone();
                        outputs_json.push(info);
                        staged.push(Staged {
                            dest: dest_path,
                            staged: name,
                            replace: replace.clone(),
                        });
                    }
                }
                results.push(entry);
            }
        }
        Process::Together => {
            let mut inputs = Vec::new();
            let mut bytes_in = 0u64;
            for item in &items {
                let (wsx, path, fp, max) = (
                    ws.clone(),
                    item.path.clone(),
                    item.fp,
                    limits.max_input_bytes as u64,
                );
                let bytes = blocking(move || wsx.read(&path, max, Some(&fp))).await?;
                bytes_in += bytes.len() as u64;
                if bytes_in > limits.max_input_bytes as u64 {
                    return Err(CallError::Workspace(WsError::limit(
                        "the inputs together exceed this operation's input limit",
                    )));
                }
                inputs.push(WorkerInput {
                    path: item.path.to_string(),
                    bytes,
                });
            }
            let deadline = inv.op_timeout.min(remaining());
            let reply = inv
                .exec
                .call(
                    inv.extension,
                    inv.op,
                    &plan.options,
                    plan.access,
                    inputs,
                    deadline,
                )
                .await?;
            let mut entry = json!({
                "input": null,
                "inputs": items.iter().map(|i| i.path.to_string()).collect::<Vec<_>>(),
                "status": "ok", "content_type": reply.content_type,
            });
            if !reply.meta.is_null() {
                entry["meta"] = reply.meta.clone();
            }
            // A Document operation's file-list answer is files, not a JSON result (D101); every
            // other JSON answer is returned inline.
            if reply.content_type == "application/json"
                && !reply.body.is_empty()
                && reply.files.is_empty()
            {
                entry["result"] = serde_json::from_slice(&reply.body)
                    .map_err(|_| CallError::Failed("the worker's result was not JSON".into()))?;
            }
            if reply.files.len() > super::workspace::MAX_OUTPUT_FILES {
                return Err(CallError::Workspace(WsError::limit(
                    "the worker produced too many files",
                )));
            }
            let mut seen: HashSet<RelPath> = HashSet::new();
            let files = reply.files;
            if let Some(Dest::File(_)) = plan.dest
                && files.len() != 1
            {
                return Err(CallError::Workspace(WsError::output_invalid(format!(
                    "`output.path` takes one file, but the operation produced {}; use `output.directory`",
                    files.len()
                ))));
            }
            // D101: a produced document comes back as one unnamed file. Its destination depends
            // on the mode: with `output.path` or `output.directory` it takes that name (keeping
            // the input's path structure below a directory, extension replaced); with
            // `read_write` it replaces the selected file; with `output.directory` and
            // `output.path` absent it is refused.
            let mut files = files;
            if files.len() == 1 && files[0].0.is_empty() {
                let name = match (&plan.dest, plan.access) {
                    (Some(Dest::File(p)), _) => p.to_string(),
                    (Some(Dest::Directory(_)), _) => {
                        let Some(first) = items.first() else {
                            return Err(CallError::Workspace(WsError::output_invalid(
                                "the operation produced a document without an input to name it after; name one output with `output.path`",
                            )));
                        };
                        // Below `output.directory` the output keeps the first input's relative
                        // path (which the directory is joined to again below) with its suffix
                        // replaced by the produced document type's.
                        first
                            .rel
                            .with_extension(suffix_for(&files[0].1))
                            .map_err(CallError::Workspace)?
                            .to_string()
                    }
                    (None, Access::ReadWrite) => match items.as_slice() {
                        [one] => one.path.to_string(),
                        _ => {
                            return Err(CallError::Workspace(WsError::output_invalid(
                                "several inputs were combined into one document; change one file with `read_write`, or use `read_output` with `output.path`",
                            )));
                        }
                    },
                    _ => String::new(),
                };
                files[0].0 = name;
            }
            for (name, ctype, data) in files.drain(..) {
                if plan.access == Access::ReadOutput && name.is_empty() {
                    return Err(CallError::Workspace(WsError::output_invalid(
                        "the operation produced a document without a name; name one output with `output.path`",
                    )));
                }
                let rel = RelPath::parse(&name).map_err(|_| {
                    CallError::Workspace(WsError::output_invalid(
                        "the worker named an invalid output path",
                    ))
                })?;
                if rel.is_root() {
                    return Err(CallError::Workspace(WsError::output_invalid(
                        "the worker named an invalid output path",
                    )));
                }
                let content_type = ctype;
                let (dest_path, how) = match (&plan.dest, plan.access) {
                    (Some(Dest::File(p)), _) => (p.clone(), replace.clone()),
                    (Some(Dest::Directory(d)), _) => (d.join_path(&rel), replace.clone()),
                    (None, Access::ReadWrite) => {
                        // Only inside a selected scope: below a directory, or exactly a file.
                        let inside = scopes.iter().any(|(r, kind)| match kind {
                            Kind::Directory => rel.starts_with(r) && rel != *r,
                            Kind::File => rel == *r,
                        });
                        if !inside {
                            return Err(CallError::Workspace(WsError::output_invalid(format!(
                                "the operation tried to write `{rel}`, which is outside the selected scope"
                            ))));
                        }
                        match items.iter().find(|i| i.path == rel) {
                            Some(i) => (rel.clone(), Replace::Snapshot(i.fp)),
                            None => (rel.clone(), Replace::Never),
                        }
                    }
                    (None, _) => {
                        return Err(CallError::Workspace(WsError::output_invalid(
                            "the operation produced files but no output was requested",
                        )));
                    }
                };
                if !seen.insert(dest_path.clone()) {
                    return Err(CallError::Workspace(WsError::output_invalid(format!(
                        "the operation produced `{dest_path}` twice"
                    ))));
                }
                let size = data.len();
                let (staged_name, sha) = stage.put(data).await.map_err(CallError::Workspace)?;
                outputs_json.push(
                    json!({"path": dest_path.to_string(), "size": size, "sha256": sha, "content_type": content_type}),
                );
                staged.push(Staged {
                    dest: dest_path,
                    staged: staged_name,
                    replace: how,
                });
            }
            for name in reply.deleted {
                let rel = RelPath::parse(&name).map_err(CallError::Workspace)?;
                let Some(item) = items.iter().find(|i| i.path == rel) else {
                    return Err(CallError::Workspace(WsError::output_invalid(format!(
                        "the operation tried to delete `{rel}`, which is not a selected file"
                    ))));
                };
                if plan.access != Access::ReadWrite || seen.contains(&rel) {
                    return Err(CallError::Workspace(WsError::output_invalid(
                        "an operation may delete only selected files, and not files it also writes",
                    )));
                }
                deleted_json.push(rel.to_string());
                deletions.push(Deletion {
                    path: rel,
                    expect: item.fp,
                });
            }
            results.push(entry);
        }
    }

    // Publish. Access is checked once more first: a revocation during a long batch wins.
    inv.exec.authorize(inv.app, inv.extension)?;
    if remaining().is_zero() {
        return Err(CallError::Timeout);
    }
    let mut created = Vec::new();
    if !staged.is_empty() || !deletions.is_empty() {
        let staging = stage.0.take().expect("staging");
        let wsx = ws.clone();
        let placed = tokio::task::spawn_blocking(move || {
            let r = wsx.commit(&staging, &staged, &deletions);
            drop(staging);
            r
        })
        .await
        .map_err(|_| CallError::Workspace(WsError::unavailable("a workspace task was cancelled")))?
        .map_err(CallError::Workspace)?;
        created = placed.iter().map(|p| p.created).collect();
    }
    for (info, created) in outputs_json.iter_mut().zip(created.iter()) {
        info["created"] = json!(created);
    }
    // Per-result outputs carry the same `created` flag.
    for entry in results.iter_mut() {
        if let Some(path) = entry["output"]["path"].as_str().map(str::to_string)
            && let Some(info) = outputs_json.iter().find(|o| o["path"] == path.as_str())
        {
            entry["output"]["created"] = info["created"].clone();
        }
    }
    let n_inputs = items.len();
    let n_outputs = outputs_json.len();
    let mut response = json!({
        "access": plan.access.as_str(),
        "results": results,
        "outputs": outputs_json,
        "summary": {
            "inputs": n_inputs,
            "succeeded": if caps.process == Process::Each { n_inputs - failed } else { n_inputs },
            "failed": failed,
            "outputs": n_outputs,
        },
    });
    if plan.access == Access::ReadWrite {
        response["deleted"] = json!(deleted_json);
    }
    Ok(Done {
        response,
        inputs: n_inputs,
        outputs: n_outputs,
    })
}

/// The production executor: one isolated worker per call, over pipes (D95). Inputs are the one
/// document of an `each` call; no bundled worker speaks a multi-file protocol.
impl Executor for super::Extensions {
    fn call<'a>(
        &'a self,
        extension: &'static Extension,
        op: &'static Operation,
        options: &'a Value,
        _access: Access,
        inputs: Vec<WorkerInput>,
        deadline: Duration,
    ) -> BoxFuture<'a, Result<WorkerOutput, CallError>> {
        Box::pin(async move {
            if inputs.is_empty()
                && op
                    .workspace
                    .is_none_or(|c| !c.inputs.contains(&InputKind::None))
            {
                return Err(CallError::Unavailable(
                    "this extension's worker processes one document per call".into(),
                ));
            }
            // One input is the plain single-document call every worker already speaks (no
            // `inputs` list in the header, D95); the path is the gateway's business, the worker
            // never sees it. Several inputs are the `together` call of D101.
            let named: Vec<(String, Vec<u8>)> = if inputs.len() == 1 {
                vec![(String::new(), inputs.into_iter().next().unwrap().bytes)]
            } else {
                inputs.into_iter().map(|i| (i.path, i.bytes)).collect()
            };
            let reply = self
                .runner
                .run_inputs(extension, op, options.clone(), named, None, deadline)
                .await?;
            Ok(WorkerOutput {
                content_type: reply.content_type,
                meta: reply.meta,
                body: reply.body,
                files: reply.files,
                ..WorkerOutput::default()
            })
        })
    }
    fn authorize(&self, app: &str, extension: &Extension) -> Result<(), CallError> {
        super::Extensions::authorize(self, app, extension)
    }
}

#[cfg(test)]
mod tests {
    //! The engine against fixture extensions that stand in for capabilities no production
    //! extension has yet: generating files from nothing, several outputs, merging inputs and
    //! changing a directory in place. The production extensions are covered by the e2e suite.
    use super::*;
    use crate::extensions::{Limits, Output, WorkspaceCaps};
    use std::fs;

    static GENERATE: WorkspaceCaps = WorkspaceCaps {
        access: &[Access::ReadOutput],
        inputs: &[InputKind::None],
        outputs: &[OutputKind::File, OutputKind::Directory],
        process: Process::Together,
    };
    static MERGE: WorkspaceCaps = WorkspaceCaps {
        access: &[Access::Read, Access::ReadOutput],
        inputs: &[InputKind::File, InputKind::Files, InputKind::Directory],
        outputs: &[OutputKind::Api, OutputKind::File, OutputKind::Directory],
        process: Process::Together,
    };
    static EDIT: WorkspaceCaps = WorkspaceCaps {
        access: &[Access::ReadWrite],
        inputs: &[InputKind::File, InputKind::Files, InputKind::Directory],
        outputs: &[],
        process: Process::Together,
    };
    static EACH_JSON: WorkspaceCaps = WorkspaceCaps {
        access: &[Access::Read, Access::ReadOutput],
        inputs: &[InputKind::File, InputKind::Files, InputKind::Directory],
        outputs: &[OutputKind::Api, OutputKind::File, OutputKind::Directory],
        process: Process::Each,
    };
    static EACH_PNG: WorkspaceCaps = WorkspaceCaps {
        access: &[Access::ReadOutput],
        inputs: &[InputKind::File, InputKind::Files, InputKind::Directory],
        outputs: &[OutputKind::File, OutputKind::Directory],
        process: Process::Each,
    };
    /// D101: a document-writing operation, as the catalogue declares one.
    static DOCUMENT_WRITE: WorkspaceCaps = WorkspaceCaps {
        access: &[Access::ReadOutput, Access::ReadWrite],
        inputs: &[InputKind::File, InputKind::Files, InputKind::Directory],
        outputs: &[OutputKind::File, OutputKind::Directory],
        process: Process::Together,
    };
    const fn fixture_op(
        name: &'static str,
        output: Output,
        caps: Option<&'static WorkspaceCaps>,
    ) -> Operation {
        Operation {
            name,
            summary: "fixture",
            output,
            timeout_secs: 10,
            workspace: caps,
        }
    }
    static OPS: [Operation; 15] = [
        fixture_op("generate", Output::Json, Some(&GENERATE)),
        fixture_op("merge", Output::Json, Some(&MERGE)),
        fixture_op("edit", Output::Json, Some(&EDIT)),
        fixture_op("length", Output::Json, Some(&EACH_JSON)),
        fixture_op("render", Output::Png, Some(&EACH_PNG)),
        fixture_op("inline-only", Output::Json, None),
        fixture_op("escape", Output::Json, Some(&GENERATE)),
        fixture_op("late-failure", Output::Json, Some(&GENERATE)),
        fixture_op("stray-edit", Output::Json, Some(&EDIT)),
        fixture_op("twice", Output::Json, Some(&GENERATE)),
        fixture_op("slow", Output::Json, Some(&EACH_JSON)),
        fixture_op("delete-unselected", Output::Json, Some(&EDIT)),
        fixture_op("doc-write", Output::Document, Some(&DOCUMENT_WRITE)),
        fixture_op("doc-split", Output::Document, Some(&DOCUMENT_WRITE)),
        fixture_op("doc-bad", Output::Document, Some(&DOCUMENT_WRITE)),
    ];
    static FIXTURE: Extension = Extension {
        id: "fixture",
        name: "Fixture",
        summary: "test only",
        description: "test only",
        version: "1.0.0",
        engine: "fixture",
        engine_version: "1",
        upstream_url: "",
        licence: "",
        formats: &[],
        architectures: &[],
        experimental: false,
        dir: "fixture",
        worker: "fixture",
        files: &[],
        limits: Limits {
            max_input_bytes: 1024,
            max_output_bytes: 4096,
            memory_bytes: 0,
            max_concurrency: 2,
            engine: &[],
        },
        operations: &OPS,
    };

    fn op(name: &str) -> &'static Operation {
        OPS.iter().find(|o| o.name == name).unwrap()
    }

    #[derive(Default)]
    struct Fixtures {
        calls: std::sync::atomic::AtomicUsize,
        gate: Option<Arc<tokio::sync::Notify>>,
        revoked: std::sync::atomic::AtomicBool,
    }
    impl Executor for Fixtures {
        fn call<'a>(
            &'a self,
            _e: &'static Extension,
            op: &'static Operation,
            _options: &'a Value,
            access: Access,
            inputs: Vec<WorkerInput>,
            _deadline: Duration,
        ) -> BoxFuture<'a, Result<WorkerOutput, CallError>> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async move {
                let mut out = WorkerOutput {
                    content_type: "application/json".into(),
                    body: b"{}".to_vec(),
                    ..Default::default()
                };
                match op.name {
                    "generate" => {
                        out.files = vec![
                            ("a/one.txt".into(), "text/plain".into(), b"1".to_vec()),
                            ("two.txt".into(), "text/plain".into(), b"2".to_vec()),
                        ];
                    }
                    "merge" => {
                        let mut all = Vec::new();
                        for i in &inputs {
                            all.extend_from_slice(&i.bytes);
                        }
                        out.body =
                            serde_json::to_vec(&json!({"bytes": all.len(), "files": inputs.len()}))
                                .unwrap();
                        if access != Access::Read {
                            out.files = vec![("merged.txt".into(), "text/plain".into(), all)];
                        }
                    }
                    "length" => {
                        if inputs[0].bytes == b"BAD" {
                            return Err(CallError::Worker {
                                code: "malformed_document".into(),
                                message: "bad".into(),
                            });
                        }
                        out.body =
                            serde_json::to_vec(&json!({"len": inputs[0].bytes.len()})).unwrap();
                    }
                    "render" => {
                        out.content_type = "image/png".into();
                        out.body = [b"PNG:".as_slice(), &inputs[0].bytes].concat();
                    }
                    "slow" => {
                        if let Some(g) = &self.gate {
                            g.notified().await;
                        }
                    }
                    "edit" => {
                        for i in &inputs {
                            if i.path.ends_with(".tmp") {
                                out.deleted.push(i.path.clone());
                            } else {
                                out.files.push((
                                    i.path.clone(),
                                    "text/plain".into(),
                                    i.bytes.to_ascii_uppercase(),
                                ));
                            }
                        }
                        if !inputs.iter().any(|i| i.path == "project/added.txt") {
                            out.files.push((
                                "project/added.txt".into(),
                                "text/plain".into(),
                                b"ADDED".to_vec(),
                            ));
                        }
                    }
                    "escape" => {
                        out.files = vec![("../escape".into(), "text/plain".into(), b"x".to_vec())]
                    }
                    "late-failure" => {
                        out.files = vec![("ok.txt".into(), "text/plain".into(), b"x".to_vec())];
                        return Err(CallError::Worker {
                            code: "limit_exceeded".into(),
                            message: "too much".into(),
                        });
                    }
                    "stray-edit" => {
                        out.files =
                            vec![("outside/x.txt".into(), "text/plain".into(), b"x".to_vec())]
                    }
                    "twice" => {
                        out.files = vec![
                            ("x".into(), "text/plain".into(), b"1".to_vec()),
                            ("x".into(), "text/plain".into(), b"2".to_vec()),
                        ]
                    }
                    "delete-unselected" => out.deleted = vec!["other/keep.txt".into()],
                    "doc-write" => {
                        // One unnamed document: the gateway names it (D101). The bytes report how
                        // many inputs were combined so a test can tell a together call happened.
                        out.content_type =
                            "application/vnd.openxmlformats-officedocument.wordprocessingml.document".into();
                        out.body = format!("DOC:{}", inputs.len()).into_bytes();
                        // As the runner does for a Document operation: the body is one unnamed file.
                        out.files =
                            vec![(String::new(), out.content_type.clone(), out.body.clone())];
                    }
                    "doc-split" => {
                        // As the runner does for a multi-file Document answer.
                        out.content_type = "application/json".into();
                        out.body = serde_json::to_vec(&json!({"files": [
                            {"name": "part-001.pdf", "content_type": "application/pdf", "data": "JVBERi0xLjQ="},
                            {"name": "part-002.pdf", "content_type": "application/pdf", "data": "JVBERi0xLjU="},
                        ]}))
                        .unwrap();
                        out.files = vec![
                            (
                                "part-001.pdf".into(),
                                "application/pdf".into(),
                                b"%PDF-1.4".to_vec(),
                            ),
                            (
                                "part-002.pdf".into(),
                                "application/pdf".into(),
                                b"%PDF-1.5".to_vec(),
                            ),
                        ];
                    }
                    "doc-bad" => {
                        out.content_type = "application/json".into();
                        out.body = br#"{"files": [{"name": "a.txt", "content_type": "text/plain", "data": "eA=="}]}"#.to_vec();
                    }
                    _ => {}
                }
                Ok(out)
            })
        }
        fn authorize(&self, _app: &str, _e: &Extension) -> Result<(), CallError> {
            if self.revoked.load(std::sync::atomic::Ordering::SeqCst) {
                Err(CallError::NotGranted)
            } else {
                Ok(())
            }
        }
    }

    struct Fix {
        _temp: tempfile::TempDir,
        app: PathBuf,
        root: PathBuf,
        scopes: Arc<Scopes>,
    }
    fn fix() -> Fix {
        let temp = tempfile::tempdir().unwrap();
        let app = temp.path().join("app");
        let root = app.join("pb_data/workspace");
        fs::create_dir_all(&root).unwrap();
        Fix {
            _temp: temp,
            app,
            root,
            scopes: Arc::default(),
        }
    }
    impl Fix {
        fn put(&self, path: &str, data: &[u8]) {
            let p = self.root.join(path);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, data).unwrap();
        }
        fn get(&self, path: &str) -> Vec<u8> {
            fs::read(self.root.join(path)).unwrap()
        }
        fn has(&self, path: &str) -> bool {
            fs::symlink_metadata(self.root.join(path)).is_ok()
        }
        async fn go(
            &self,
            exec: &dyn Executor,
            name: &str,
            body: Value,
        ) -> Result<Done, CallError> {
            run(
                Invocation {
                    app: "app",
                    app_dir: self.app.clone(),
                    owner: Some(unsafe { libc::geteuid() }),
                    scopes: &self.scopes,
                    exec,
                    extension: &FIXTURE,
                    op: op(name),
                    op_timeout: Duration::from_secs(10),
                },
                body.to_string().as_bytes(),
                None,
            )
            .await
        }
        fn staging_clean(&self) -> bool {
            fs::read_dir(self.app.join(super::super::workspace::STAGING_DIR))
                .map_or(true, |mut d| d.next().is_none())
        }
    }
    #[tokio::test]
    async fn a_document_operation_writes_its_one_file_to_the_named_output() {
        let f = fix();
        f.put("docs/a.docx", b"alpha");
        let x = Fixtures::default();
        // output.path names the file; the call received the one input.
        let done = f
            .go(
                &x,
                "doc-write",
                json!({"access": "read_output", "inputs": ["docs/a.docx"], "output": {"path": "out/final.docx"}}),
            )
            .await
            .unwrap();
        assert_eq!(f.get("out/final.docx"), b"DOC:1");
        let out = &done.response["outputs"][0];
        assert_eq!(out["path"], "out/final.docx");
        assert_eq!(out["created"], true);
        assert_eq!(
            out["content_type"],
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
        );
        // output.directory keeps the input's relative path with the extension replaced.
        f.go(
            &x,
            "doc-write",
            json!({"access": "read_output", "inputs": ["docs/a.docx"], "output": {"directory": "rendered"}}),
        )
        .await
        .unwrap();
        assert_eq!(f.get("rendered/a.docx"), b"DOC:1");
        // Several inputs are sent together (one worker call) and land under the directory.
        f.put("docs/b.docx", b"beta");
        f.go(
            &x,
            "doc-write",
            json!({"access": "read_output", "inputs": ["docs/a.docx", "docs/b.docx"], "output": {"directory": "both"}}),
        )
        .await
        .unwrap();
        // The unnamed file is named after the first input.
        assert_eq!(f.get("both/a.docx"), b"DOC:2");
        assert_eq!(
            x.calls.load(std::sync::atomic::Ordering::SeqCst),
            3,
            "one worker call per request"
        );
        // The existing output is not replaced unless overwrite is asked for.
        assert_eq!(
            code(
                f.go(
                    &x,
                    "doc-write",
                    json!({"access": "read_output", "inputs": ["docs/a.docx"], "output": {"path": "out/final.docx"}})
                )
                .await
            ),
            "workspace_exists"
        );
        f.go(
            &x,
            "doc-write",
            json!({"access": "read_output", "inputs": ["docs/a.docx"], "output": {"path": "out/final.docx", "overwrite": true}}),
        )
        .await
        .unwrap();
        assert!(f.staging_clean());
    }

    #[tokio::test]
    async fn a_document_operation_changes_one_input_in_place() {
        let f = fix();
        f.put("docs/a.docx", b"alpha");
        f.put("docs/b.docx", b"beta");
        let x = Fixtures::default();
        let done = f
            .go(
                &x,
                "doc-write",
                json!({"access": "read_write", "inputs": ["docs/a.docx"]}),
            )
            .await
            .unwrap();
        assert_eq!(f.get("docs/a.docx"), b"DOC:1", "replaced in place");
        assert_eq!(f.get("docs/b.docx"), b"beta", "other files untouched");
        assert_eq!(done.response["outputs"][0]["created"], false);
        assert_eq!(done.response["outputs"][0]["path"], "docs/a.docx");
        // Several inputs combined into one document cannot replace them in place.
        assert_eq!(
            code(
                f.go(
                    &x,
                    "doc-write",
                    json!({"access": "read_write", "inputs": ["docs/a.docx", "docs/b.docx"]})
                )
                .await
            ),
            "workspace_output_invalid"
        );
        assert!(f.staging_clean());
    }

    #[tokio::test]
    async fn a_multi_file_document_result_names_each_output_and_is_type_checked() {
        let f = fix();
        f.put("docs/a.pdf", b"pdf");
        let x = Fixtures::default();
        let done = f
            .go(
                &x,
                "doc-split",
                json!({"access": "read_output", "inputs": ["docs/a.pdf"], "output": {"directory": "parts"}}),
            )
            .await
            .unwrap();
        assert_eq!(
            done.response["outputs"].as_array().unwrap().len(),
            2,
            "{}",
            done.response
        );
        assert_eq!(f.get("parts/part-001.pdf"), b"%PDF-1.4");
        assert_eq!(f.get("parts/part-002.pdf"), b"%PDF-1.5");
        assert_eq!(done.response["outputs"].as_array().unwrap().len(), 2);
        assert_eq!(
            done.response["outputs"][0]["content_type"],
            "application/pdf"
        );
        // output.path takes exactly one file.
        assert_eq!(
            code(
                f.go(
                    &x,
                    "doc-split",
                    json!({"access": "read_output", "inputs": ["docs/a.pdf"], "output": {"path": "one.pdf"}})
                )
                .await
            ),
            "workspace_output_invalid"
        );
        // A Document answer that is neither a document type nor a file list is not a result.
        assert_eq!(
            code(
                f.go(
                    &x,
                    "doc-bad",
                    json!({"access": "read_output", "inputs": ["docs/a.pdf"], "output": {"path": "x.bin"}})
                )
                .await
            ),
            "workspace_output_invalid"
        );
        assert!(f.staging_clean());
    }

    fn code(r: Result<Done, CallError>) -> String {
        let api = r.err().expect("expected a refusal").into_api();
        api.code.to_string()
    }

    #[tokio::test]
    async fn generates_files_without_any_input() {
        let f = fix();
        let x = Fixtures::default();
        let done = f
            .go(&x, "generate", json!({"output": {"directory": "made"}}))
            .await
            .unwrap();
        assert_eq!(f.get("made/a/one.txt"), b"1");
        assert_eq!(f.get("made/two.txt"), b"2");
        assert_eq!(done.outputs, 2);
        let outs = done.response["outputs"].as_array().unwrap();
        assert_eq!(outs[0]["path"], "made/a/one.txt");
        assert_eq!(outs[0]["size"], 1);
        assert_eq!(outs[0]["created"], true);
        assert_eq!(outs[0]["sha256"].as_str().unwrap().len(), 64);
        // Never over existing files unless said so; nothing of the second try is published.
        assert_eq!(
            code(
                f.go(&x, "generate", json!({"output": {"directory": "made"}}))
                    .await
            ),
            "workspace_exists"
        );
        f.put("made/two.txt", b"mine");
        let r = f
            .go(
                &x,
                "generate",
                json!({"output": {"directory": "made2"}, "inputs": ["made"]}),
            )
            .await;
        assert_eq!(code(r), "malformed_input", "no input is taken");
        f.go(
            &x,
            "generate",
            json!({"output": {"directory": "made", "overwrite": true}}),
        )
        .await
        .unwrap();
        assert_eq!(f.get("made/two.txt"), b"2");
        assert!(f.staging_clean());
    }

    #[tokio::test]
    async fn merges_several_inputs_and_a_directory_without_touching_them() {
        let f = fix();
        f.put("in/a.txt", b"A");
        f.put("in/sub/b.txt", b"B");
        f.put("c.txt", b"C");
        let x = Fixtures::default();
        let done = f
            .go(&x, "merge", json!({"inputs": ["in", "c.txt"]}))
            .await
            .unwrap();
        assert_eq!(done.response["results"][0]["result"]["files"], 3);
        assert_eq!(done.response["results"][0]["result"]["bytes"], 3);
        assert_eq!(done.response["summary"]["inputs"], 3);
        assert!(!f.has("merged.txt"), "a read-only call writes nothing");
        let done = f
            .go(
                &x,
                "merge",
                json!({"inputs": ["in", "c.txt"], "output": {"path": "out/merged.txt"}}),
            )
            .await
            .unwrap();
        assert_eq!(f.get("out/merged.txt"), b"ABC");
        assert_eq!(done.response["outputs"][0]["path"], "out/merged.txt");
        assert_eq!(
            (f.get("in/a.txt"), f.get("in/sub/b.txt"), f.get("c.txt")),
            (b"A".to_vec(), b"B".to_vec(), b"C".to_vec())
        );
        // An output inside (or around) a read-only input is refused.
        for out in ["in/new", "in", "."] {
            let r = f
                .go(
                    &x,
                    "merge",
                    json!({"inputs": ["in"], "output": {"directory": out}}),
                )
                .await;
            assert_eq!(code(r), "workspace_output_invalid", "{out}");
        }
        assert!(!f.has("in/new/merged.txt"));
        // Several outputs cannot go to one file.
        f.put("d/x.txt", b"x");
        let r = f
            .go(&x, "generate", json!({"output": {"path": "one.txt"}}))
            .await;
        assert_eq!(code(r), "workspace_output_invalid");
    }

    #[tokio::test]
    async fn each_input_gets_its_own_result_and_output() {
        let f = fix();
        f.put("docs/a.bin", b"aaaa");
        f.put("docs/deep/b.bin", b"bb");
        let x = Fixtures::default();
        let done = f
            .go(&x, "length", json!({"inputs": ["docs"]}))
            .await
            .unwrap();
        let r = done.response["results"].as_array().unwrap();
        assert_eq!(
            (r[0]["input"].as_str(), r[0]["result"]["len"].as_u64()),
            (Some("docs/a.bin"), Some(4))
        );
        assert_eq!(
            (r[1]["input"].as_str(), r[1]["result"]["len"].as_u64()),
            (Some("docs/deep/b.bin"), Some(2))
        );
        // JSON outputs land beside their input's relative name, in the output directory.
        let done = f
            .go(
                &x,
                "length",
                json!({"inputs": ["docs"], "output": {"directory": "out"}}),
            )
            .await
            .unwrap();
        assert_eq!(f.get("out/a.bin.json"), b"{\"len\":4}");
        assert!(f.has("out/deep/b.bin.json"));
        assert_eq!(done.outputs, 2);
        // Binary results need an output; a single file may name its destination.
        assert_eq!(
            code(f.go(&x, "render", json!({"inputs": ["docs/a.bin"]})).await),
            "workspace_unsupported"
        );
        f.go(
            &x,
            "render",
            json!({"inputs": ["docs/a.bin"], "output": {"path": "img/page.png"}}),
        )
        .await
        .unwrap();
        assert_eq!(f.get("img/page.png"), b"PNG:aaaa");
        f.go(
            &x,
            "render",
            json!({"inputs": ["docs"], "output": {"directory": "img"}}),
        )
        .await
        .unwrap();
        assert_eq!(f.get("img/deep/b.bin.png"), b"PNG:bb");
        // One named file cannot take two results.
        assert_eq!(
            code(
                f.go(
                    &x,
                    "render",
                    json!({"inputs": ["docs"], "output": {"path": "x.png"}})
                )
                .await
            ),
            "workspace_output_invalid"
        );
        // Existing outputs are refused before any work is done.
        let before = x.calls.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(
            code(
                f.go(
                    &x,
                    "length",
                    json!({"inputs": ["docs"], "output": {"directory": "out"}})
                )
                .await
            ),
            "workspace_exists"
        );
        assert_eq!(x.calls.load(std::sync::atomic::Ordering::SeqCst), before);
        f.go(
            &x,
            "length",
            json!({"inputs": ["docs"], "output": {"directory": "out", "overwrite": true}}),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn one_bad_input_fails_the_batch_unless_asked_to_continue() {
        let f = fix();
        f.put("docs/a.bin", b"aaaa");
        f.put("docs/b.bin", b"BAD");
        f.put("docs/c.bin", b"cc");
        let x = Fixtures::default();
        let r = f
            .go(
                &x,
                "length",
                json!({"inputs": ["docs"], "output": {"directory": "out"}}),
            )
            .await;
        let api = r.err().unwrap().into_api();
        assert_eq!(api.code, "malformed_document");
        assert!(api.message.starts_with("docs/b.bin:"), "{}", api.message);
        assert!(!f.has("out"), "a failed batch publishes nothing");
        assert!(f.staging_clean());
        let done = f
            .go(
                &x,
                "length",
                json!({"inputs": ["docs"], "output": {"directory": "out"}, "on_error": "continue"}),
            )
            .await
            .unwrap();
        assert_eq!(done.response["summary"]["failed"], 1);
        assert_eq!(done.response["summary"]["succeeded"], 2);
        assert_eq!(done.response["results"][1]["status"], "error");
        assert_eq!(
            done.response["results"][1]["error"]["code"],
            "malformed_document"
        );
        assert!(f.has("out/a.bin.json") && f.has("out/c.bin.json") && !f.has("out/b.bin.json"));
    }

    #[tokio::test]
    async fn a_failing_operation_publishes_nothing() {
        let f = fix();
        let x = Fixtures::default();
        assert_eq!(
            code(
                f.go(&x, "late-failure", json!({"output": {"directory": "o"}}))
                    .await
            ),
            "limit_exceeded"
        );
        assert!(!f.has("o"));
        for name in ["escape", "twice"] {
            assert_eq!(
                code(f.go(&x, name, json!({"output": {"directory": "o"}})).await),
                "workspace_output_invalid",
                "{name}"
            );
        }
        assert!(!f.has("o") && !f.has("escape") && f.staging_clean());
    }

    #[tokio::test]
    async fn modifies_a_scoped_directory_in_place() {
        let f = fix();
        f.put("project/a.txt", b"alpha");
        f.put("project/sub/b.txt", b"beta");
        f.put("project/scratch.tmp", b"junk");
        f.put("other/keep.txt", b"keep");
        let x = Fixtures::default();
        let done = f
            .go(
                &x,
                "edit",
                json!({"access": "read_write", "inputs": ["project"]}),
            )
            .await
            .unwrap();
        assert_eq!(f.get("project/a.txt"), b"ALPHA");
        assert_eq!(f.get("project/sub/b.txt"), b"BETA");
        assert_eq!(f.get("project/added.txt"), b"ADDED");
        assert!(!f.has("project/scratch.tmp"));
        assert_eq!(
            f.get("other/keep.txt"),
            b"keep",
            "outside the scope is untouched"
        );
        assert_eq!(done.response["deleted"][0], "project/scratch.tmp");
        let created: Vec<bool> = done.response["outputs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o["created"].as_bool().unwrap())
            .collect();
        assert_eq!(created, [false, false, true]);
        // A file scope allows exactly that file; a write outside the scope fails everything.
        f.put("solo.txt", b"one");
        assert_eq!(
            code(
                f.go(
                    &x,
                    "edit",
                    json!({"access": "read_write", "inputs": ["solo.txt"]})
                )
                .await
            ),
            "workspace_output_invalid"
        );
        assert_eq!(f.get("solo.txt"), b"one");
        assert_eq!(
            code(
                f.go(
                    &x,
                    "stray-edit",
                    json!({"access": "read_write", "inputs": ["project"]})
                )
                .await
            ),
            "workspace_output_invalid"
        );
        assert!(!f.has("outside"));
        assert_eq!(
            code(
                f.go(
                    &x,
                    "delete-unselected",
                    json!({"access": "read_write", "inputs": ["project"]})
                )
                .await
            ),
            "workspace_output_invalid"
        );
        assert_eq!(f.get("other/keep.txt"), b"keep");
        // Read-write is explicit: a read-only operation does not take it, and it takes no output.
        assert_eq!(
            code(
                f.go(
                    &x,
                    "length",
                    json!({"access": "read_write", "inputs": ["project"]})
                )
                .await
            ),
            "workspace_unsupported"
        );
        assert_eq!(code(f.go(&x, "edit", json!({"access": "read_write", "inputs": ["project"], "output": {"directory": "o"}})).await), "malformed_input");
        assert_eq!(
            code(f.go(&x, "edit", json!({"inputs": ["project"]})).await),
            "workspace_unsupported",
            "never the default"
        );
    }

    #[tokio::test]
    async fn in_place_changes_are_all_or_nothing_when_a_file_changes_meanwhile() {
        let f = fix();
        f.put("project/a.txt", b"alpha");
        f.put("project/b.txt", b"beta");
        let gate = Arc::new(tokio::sync::Notify::new());
        // The operation takes time; the app rewrites b.txt while it runs.
        struct Racing(Fixtures, PathBuf);
        impl Executor for Racing {
            fn call<'a>(
                &'a self,
                e: &'static Extension,
                o: &'static Operation,
                op: &'a Value,
                a: Access,
                i: Vec<WorkerInput>,
                d: Duration,
            ) -> BoxFuture<'a, Result<WorkerOutput, CallError>> {
                std::thread::sleep(Duration::from_millis(5));
                fs::write(&self.1, b"beta, edited by the app").unwrap();
                self.0.call(e, o, op, a, i, d)
            }
        }
        let x = Racing(
            Fixtures {
                gate: Some(gate),
                ..Default::default()
            },
            f.root.join("project/b.txt"),
        );
        let r = f
            .go(
                &x,
                "edit",
                json!({"access": "read_write", "inputs": ["project"]}),
            )
            .await;
        assert_eq!(code(r), "workspace_modified");
        assert_eq!(f.get("project/a.txt"), b"alpha", "nothing was changed");
        assert_eq!(f.get("project/b.txt"), b"beta, edited by the app");
        assert!(!f.has("project/added.txt"));
        assert!(f.staging_clean());
    }

    #[tokio::test]
    async fn concurrent_invocations_may_not_overlap_when_one_writes() {
        let f = fix();
        f.put("project/a.txt", b"alpha");
        f.put("docs/x.bin", b"xx");
        let gate = Arc::new(tokio::sync::Notify::new());
        let x = Arc::new(Fixtures {
            gate: Some(gate.clone()),
            ..Default::default()
        });
        let first = {
            let (x, scopes, app) = (x.clone(), f.scopes.clone(), f.app.clone());
            tokio::spawn(async move {
                run(
                    Invocation {
                        app: "app",
                        app_dir: app,
                        owner: Some(unsafe { libc::geteuid() }),
                        scopes: &scopes,
                        exec: x.as_ref(),
                        extension: &FIXTURE,
                        op: op("slow"),
                        op_timeout: Duration::from_secs(10),
                    },
                    json!({"inputs": ["docs"]}).to_string().as_bytes(),
                    None,
                )
                .await
                .is_ok()
            })
        };
        while x.calls.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
        let quiet = Fixtures::default();
        // Another reader of the same directory is fine; a writer over it, or an output into it, is not.
        f.go(&quiet, "length", json!({"inputs": ["docs"]}))
            .await
            .unwrap();
        assert_eq!(
            code(
                f.go(
                    &quiet,
                    "length",
                    json!({"inputs": ["project"], "output": {"directory": "docs/out"}})
                )
                .await
            ),
            "workspace_conflict"
        );
        assert_eq!(
            code(
                f.go(
                    &quiet,
                    "edit",
                    json!({"access": "read_write", "inputs": ["docs"]})
                )
                .await
            ),
            "workspace_conflict"
        );
        f.go(
            &quiet,
            "edit",
            json!({"access": "read_write", "inputs": ["project"]}),
        )
        .await
        .unwrap();
        gate.notify_one();
        assert!(first.await.unwrap());
        f.go(
            &quiet,
            "edit",
            json!({"access": "read_write", "inputs": ["project"]}),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn access_is_checked_again_before_anything_is_published() {
        let f = fix();
        let x = Fixtures::default();
        x.revoked.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(
            code(
                f.go(&x, "generate", json!({"output": {"directory": "o"}}))
                    .await
            ),
            "extension_not_granted"
        );
        assert!(!f.has("o"));
    }

    #[tokio::test]
    async fn requests_are_checked_against_what_the_operation_declared() {
        let f = fix();
        f.put("a.txt", b"1");
        f.put("b.txt", b"2");
        let x = Fixtures::default();
        let cases: &[(&str, Value, &str)] = &[
            (
                "inline-only",
                json!({"inputs": ["a.txt"]}),
                "workspace_unsupported",
            ),
            (
                "generate",
                json!({"inputs": ["a.txt"], "output": {"directory": "o"}}),
                "malformed_input",
            ),
            (
                "generate",
                json!({"output": {"path": "a/b"}}),
                "workspace_output_invalid",
            ),
            ("generate", json!({}), "workspace_unsupported"),
            ("merge", json!({}), "malformed_input"),
            (
                "merge",
                json!({"inputs": ["a.txt"], "output": {"path": "x", "directory": "y"}}),
                "malformed_input",
            ),
            (
                "merge",
                json!({"inputs": ["a.txt"], "output": {}}),
                "malformed_input",
            ),
            (
                "merge",
                json!({"inputs": ["a.txt"], "access": "read", "output": {"path": "x"}}),
                "malformed_input",
            ),
            (
                "merge",
                json!({"inputs": ["a.txt"], "overwrite": true}),
                "malformed_input",
            ),
            (
                "merge",
                json!({"inputs": ["a.txt"], "access": "admin"}),
                "malformed_input",
            ),
            (
                "merge",
                json!({"inputs": ["a.txt"], "surprise": 1}),
                "malformed_input",
            ),
            (
                "merge",
                json!({"inputs": ["a.txt"], "options": []}),
                "malformed_input",
            ),
            (
                "merge",
                json!({"inputs": ["a.txt"], "on_error": "continue"}),
                "malformed_input",
            ),
            (
                "merge",
                json!({"inputs": ["a.txt", "a.txt"]}),
                "workspace_path_invalid",
            ),
            ("merge", json!({"inputs": ["."]}).clone(), "ok"),
            (
                "merge",
                json!({"inputs": ["../x"]}),
                "workspace_path_invalid",
            ),
            (
                "merge",
                json!({"inputs": ["/etc/passwd"]}),
                "workspace_path_invalid",
            ),
            (
                "merge",
                json!({"inputs": ["missing"]}),
                "workspace_not_found",
            ),
            (
                "length",
                json!({"inputs": ["a.txt"], "suffixes": [""]}),
                "malformed_input",
            ),
        ];
        for (name, body, want) in cases {
            let got = match f.go(&x, name, body.clone()).await {
                Ok(_) => "ok".to_string(),
                Err(e) => e.into_api().code.to_string(),
            };
            assert_eq!(&got, want, "{name} {body}");
        }
        assert!(f.staging_clean());
    }

    #[tokio::test]
    async fn hostile_workspace_entries_are_refused_by_name() {
        let f = fix();
        f.put("in/a.txt", b"1");
        fs::write(f.app.join("pb_data/secret.db"), b"SECRET").unwrap();
        std::os::unix::fs::symlink("../../secret.db", f.root.join("in/link")).unwrap();
        std::os::unix::fs::symlink(f.app.join("pb_data"), f.root.join("up")).unwrap();
        let x = Fixtures::default();
        for input in ["in", "in/link", "up", "up/secret.db"] {
            let api = f
                .go(&x, "merge", json!({"inputs": [input]}))
                .await
                .err()
                .unwrap()
                .into_api();
            assert_eq!(api.code, "workspace_unsupported_entry", "{input}");
        }
        // The output side: a link as the destination directory or file is never written through.
        std::os::unix::fs::symlink(f.app.join("pb_data"), f.root.join("dest")).unwrap();
        let r = f
            .go(&x, "generate", json!({"output": {"directory": "dest"}}))
            .await;
        assert!(r.is_err());
        assert_eq!(
            fs::read(f.app.join("pb_data/secret.db")).unwrap(),
            b"SECRET"
        );
        assert!(!f.app.join("pb_data/a").exists() && !f.app.join("pb_data/two.txt").exists());
    }

    #[tokio::test]
    async fn limits_bound_inputs_and_results() {
        let f = fix();
        f.put("big.bin", &[b'x'; 2000]);
        f.put("ok.bin", &[b'x'; 10]);
        let x = Fixtures::default();
        // FIXTURE allows 1024 input bytes per file.
        let api = f
            .go(&x, "length", json!({"inputs": ["big.bin"]}))
            .await
            .err()
            .unwrap()
            .into_api();
        assert_eq!(api.code, "workspace_limit_exceeded");
        let done = f
            .go(
                &x,
                "length",
                json!({"inputs": ["big.bin", "ok.bin"], "on_error": "continue"}),
            )
            .await
            .unwrap();
        assert_eq!(done.response["summary"]["failed"], 1);
        // Together: the inputs together may not exceed one call's limit.
        f.put("t/a.bin", &[b'x'; 700]);
        f.put("t/b.bin", &[b'x'; 700]);
        assert_eq!(
            code(f.go(&x, "merge", json!({"inputs": ["t"]})).await),
            "workspace_limit_exceeded"
        );
    }

    #[test]
    fn the_catalogue_declares_consistent_capabilities() {
        for ext in crate::extensions::CATALOGUE {
            for op in ext.operations {
                let Some(caps) = op.workspace else { continue };
                assert!(
                    !caps.access.is_empty() && !caps.inputs.is_empty(),
                    "{}",
                    op.name
                );
                if caps.inputs.contains(&InputKind::None) {
                    // A `together` operation may be called with no input (a document that is
                    // created from nothing, D101); an inspection that takes no document at all
                    // is `each` and answers `read` only.
                    if caps.process == Process::Each {
                        assert_eq!(caps.inputs, [InputKind::None], "{}", op.name);
                        assert_eq!(caps.access, [Access::Read], "{}", op.name);
                        assert_eq!(caps.outputs, [OutputKind::Api], "{}", op.name);
                    }
                } else {
                    assert_ne!(caps.inputs, [InputKind::None], "{}", op.name);
                }
                if caps.access.contains(&Access::Read) {
                    assert!(caps.outputs.contains(&OutputKind::Api), "{}", op.name);
                }
                if caps.access.contains(&Access::ReadOutput) {
                    assert!(
                        caps.outputs.iter().any(|o| *o != OutputKind::Api),
                        "{}",
                        op.name
                    );
                }
                if caps.access.contains(&Access::ReadWrite) {
                    assert_eq!(caps.process, Process::Together, "{}", op.name);
                }
                // A binary result can only be written to a file.
                if op.output != Output::Json {
                    assert!(!caps.outputs.contains(&OutputKind::Api), "{}", op.name);
                }
            }
        }
        // Every bundled operation supports workspace invocation. Reading operations (D95–D100)
        // read one file at a time and never modify anything; the document operations (D101)
        // that produce a document may also change the selected files in place, one call for
        // all of them.
        for ext in crate::extensions::CATALOGUE {
            for op in ext.operations {
                let caps = op.workspace.unwrap();
                if caps.inputs == [InputKind::None] && caps.process == Process::Each {
                    // An inspection that takes no document returns JSON in the response (D101).
                    assert_eq!(op.output, Output::Json, "{}", op.name);
                    assert_eq!(caps.access, [Access::Read], "{}", op.name);
                    continue;
                }
                assert!(caps.access.contains(&Access::ReadOutput), "{}", op.name);
                if op.output == Output::Document {
                    assert!(caps.access.contains(&Access::ReadWrite), "{}", op.name);
                    assert_eq!(caps.process, Process::Together, "{}", op.name);
                    assert!(
                        caps.outputs.contains(&OutputKind::File)
                            && caps.outputs.contains(&OutputKind::Directory),
                        "{}",
                        op.name
                    );
                    assert!(!caps.outputs.contains(&OutputKind::Api), "{}", op.name);
                } else if op.output == Output::Json {
                    assert!(!caps.access.contains(&Access::ReadWrite), "{}", op.name);
                    assert_eq!(caps.process, Process::Each, "{}", op.name);
                } else {
                    assert!(!caps.access.contains(&Access::ReadWrite), "{}", op.name);
                    assert_eq!(caps.process, Process::Each, "{}", op.name);
                }
            }
        }
    }
}
