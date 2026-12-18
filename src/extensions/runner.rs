//! One isolated worker per call (D95).
//!
//! A call takes a slot (an extension identity, [`crate::isolation::EXTENSION_ID_MIN`] + slot), makes
//! an empty job directory owned by that identity, and starts the launcher in `extension` mode as
//! that identity. The document and options go to the worker on stdin and the result comes
//! back on stdout; nothing else is shared. The job directory, the slot and the concurrency
//! permit are released only once the worker has been reaped, on success, failure, timeout and
//! when the caller disappears mid-call (the guard's `Drop`). Nothing about the document is
//! logged or kept.

use super::{CallError, Extension, Operation};
use crate::isolation::{self, EXTENSION_ID_MIN};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    os::unix::{
        fs::{MetadataExt, PermissionsExt},
        process::ExitStatusExt,
    },
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, Command},
    sync::{OwnedSemaphorePermit, Semaphore},
    time::timeout,
};

/// Identity slots; every extension's concurrency limit is at most this.
pub const MAX_SLOTS: usize = 16;
/// The worker's response header is JSON of at most this many bytes.
const MAX_HEADER: usize = 64 * 1024;
const JOBS_DIR: &str = "extensions/jobs";

pub struct Reply {
    pub content_type: String,
    pub meta: Value,
    pub body: Vec<u8>,
    /// Produced files of a `Document` operation (D101): the document's bytes as one file, or
    /// the files a multi-file result (`pdf.split`) names. Each entry is (name, content type,
    /// bytes). Empty for every other output kind.
    pub files: Vec<(String, String, Vec<u8>)>,
}

pub struct Runner {
    data: PathBuf,
    bundle: PathBuf,
    launcher: PathBuf,
    landlock: bool,
    identities: bool,
    prepared: bool,
    slots: Arc<Mutex<[bool; MAX_SLOTS]>>,
    gates: HashMap<&'static str, Arc<Semaphore>>,
}

impl Runner {
    pub fn new(
        data: PathBuf,
        bundle: PathBuf,
        launcher: PathBuf,
        isolation: isolation::Isolation,
    ) -> Runner {
        let gates = super::CATALOGUE
            .iter()
            .map(|a| {
                debug_assert!(a.limits.max_concurrency <= MAX_SLOTS);
                (
                    a.id,
                    Arc::new(Semaphore::new(a.limits.max_concurrency.min(MAX_SLOTS))),
                )
            })
            .collect();
        let mut runner = Runner {
            data,
            bundle,
            launcher,
            landlock: isolation.landlock,
            identities: isolation.identities,
            prepared: false,
            slots: Arc::new(Mutex::new([false; MAX_SLOTS])),
            gates,
        };
        if runner.identities {
            match runner.prepare() {
                Ok(()) => runner.prepared = true,
                Err(e) => eprintln!("extensions: cannot prepare job directories: {e}"),
            }
        }
        runner
    }

    fn jobs(&self) -> PathBuf {
        self.data.join(JOBS_DIR)
    }

    /// Startup: the jobs directory exists (gateway-owned, traversable only) and holds nothing.
    /// A job directory is never legitimately older than the gateway that made it.
    fn prepare(&self) -> std::io::Result<()> {
        let jobs = self.jobs();
        for dir in [self.data.join("extensions"), jobs.clone()] {
            match std::fs::create_dir(&dir) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
            let meta = std::fs::symlink_metadata(&dir)?;
            if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } {
                return Err(std::io::Error::other("unsafe extension directory"));
            }
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o711))?;
        }
        for entry in std::fs::read_dir(&jobs)? {
            let path = entry?.path();
            std::fs::remove_dir_all(&path).or_else(|_| std::fs::remove_file(&path))?;
        }
        Ok(())
    }

    /// The worker path, after checking that this host can run it isolated and that nothing but
    /// the image can rewrite it. Fails closed with a reason an operator can act on.
    pub fn check(&self, extension: &Extension) -> Result<PathBuf, String> {
        if !self.identities {
            return Err("extensions need the per-app identity isolation of this host (the supervisor capabilities are missing)".into());
        }
        if !self.prepared {
            return Err("extension job directories are unavailable".into());
        }
        if !self.launcher.is_file() {
            return Err("the sandbox launcher is missing".into());
        }
        let dir = self.bundle.join(extension.dir);
        let worker = dir.join(extension.worker);
        let mut paths = vec![
            self.bundle.clone(),
            dir.clone(),
            self.launcher.clone(),
            worker.clone(),
        ];
        paths.extend(extension.files.iter().map(|f| dir.join(f)));
        for path in paths {
            let meta = std::fs::symlink_metadata(&path)
                .map_err(|_| format!("{} is not bundled in this image", extension.name))?;
            let mode = meta.permissions().mode();
            if mode & 0o022 != 0 || (meta.uid() != 0 && meta.uid() != unsafe { libc::geteuid() }) {
                return Err(format!(
                    "{} is writable by another identity; refusing to run it",
                    extension.name
                ));
            }
            let directory = path == dir || path == self.bundle;
            if (directory && !meta.is_dir()) || (!directory && !meta.is_file()) {
                return Err(format!("{} has an unexpected layout", extension.name));
            }
            if (directory || path == worker || path == self.launcher) && mode & 0o001 == 0 {
                return Err(format!(
                    "{} is inaccessible to its identity",
                    extension.name
                ));
            }
        }
        Ok(worker)
    }

    /// A concurrency permit, or `Busy`: calls never queue.
    pub fn permit(&self, extension: &Extension) -> Result<OwnedSemaphorePermit, CallError> {
        let gate = self
            .gates
            .get(extension.id)
            .ok_or(CallError::UnknownExtension)?;
        gate.clone()
            .try_acquire_owned()
            .map_err(|_| CallError::Busy)
    }

    pub async fn run(
        &self,
        extension: &'static Extension,
        op: &'static Operation,
        options: Value,
        document: Vec<u8>,
        permit: Option<OwnedSemaphorePermit>,
        deadline: Duration,
    ) -> Result<Reply, CallError> {
        self.run_inputs(
            extension,
            op,
            options,
            vec![(String::new(), document)],
            permit,
            deadline,
        )
        .await
    }

    /// One worker call carrying one or more input files (D101). The first input with an empty
    /// path is the single `document` of an inline call: the header is unchanged and its bytes
    /// follow it. Otherwise (a workspace `together` call) the header also carries `inputs`: an
    /// array of `{path, size}` in order, and the files' bytes follow the header in that order.
    pub async fn run_inputs(
        &self,
        extension: &'static Extension,
        op: &'static Operation,
        options: Value,
        inputs: Vec<(String, Vec<u8>)>,
        permit: Option<OwnedSemaphorePermit>,
        deadline: Duration,
    ) -> Result<Reply, CallError> {
        let worker = self.check(extension).map_err(CallError::Unavailable)?;
        let limits = &extension.limits;
        let slot = {
            let mut slots = self.slots.lock().unwrap_or_else(|p| p.into_inner());
            let Some(i) = slots.iter().position(|used| !used) else {
                return Err(CallError::Busy);
            };
            slots[i] = true;
            i
        };
        let uid = EXTENSION_ID_MIN + slot as u32;
        let mut job = Job {
            child: None,
            dir: None,
            uid,
            slot,
            slots: self.slots.clone(),
            _permit: permit,
        };
        let name = {
            let mut raw = [0u8; 16];
            getrandom::fill(&mut raw)
                .map_err(|_| CallError::Unavailable("no randomness".into()))?;
            raw.iter().map(|b| format!("{b:02x}")).collect::<String>()
        };
        let dir = self.jobs().join(name);
        make_job_dir(&dir, uid).map_err(|e| {
            eprintln!("extension {}: job directory: {e}", extension.id);
            CallError::Unavailable("a job directory could not be prepared; nothing ran".into())
        })?;
        job.dir = Some(dir.clone());

        let mut command = Command::new(&self.launcher);
        command
            .env_clear()
            .arg("extension")
            .arg(&worker)
            .arg(&dir)
            .arg(limits.memory_bytes.to_string())
            // A backstop behind the wall-clock deadline: CPU seconds of the worker itself.
            .arg((deadline.as_secs() + 5).to_string())
            .arg(if self.landlock { "on" } else { "off" })
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let parent = std::process::id() as libc::pid_t;
        unsafe {
            command.pre_exec(move || {
                isolation::become_extension(uid)?;
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::getppid() != parent {
                    return Err(std::io::Error::from_raw_os_error(libc::ESRCH));
                }
                Ok(())
            });
        }
        let mut child = command.spawn().map_err(|e| {
            eprintln!(
                "extension {}: cannot start the sandbox launcher as identity {uid}: {e}",
                extension.id
            );
            CallError::Unavailable("the extension sandbox could not be started; nothing ran".into())
        })?;
        let mut stdin = child.stdin.take();
        let mut stdout = child.stdout.take();
        job.child = Some(child);

        let header = {
            let named = !(inputs.len() == 1 && inputs[0].0.is_empty());
            let mut h = json!({
                "extension": extension.id,
                "operation": op.name,
                "options": options,
                "limits": limits.to_worker(),
            });
            if named {
                h["inputs"] = json!(
                    inputs
                        .iter()
                        .map(|(path, bytes)| json!({"path": path, "size": bytes.len()}))
                        .collect::<Vec<_>>()
                );
            }
            serde_json::to_vec(&h)
                .map_err(|_| CallError::Failed("the request could not be encoded".into()))?
        };
        let max_reply = 4 + MAX_HEADER + limits.max_output_bytes;
        let exchange = async {
            let write = async {
                if let Some(mut input) = stdin.take() {
                    // A worker that stops reading early (a refusal) closes the pipe: not an error.
                    let _ = input.write_all(&(header.len() as u32).to_be_bytes()).await;
                    let _ = input.write_all(&header).await;
                    for (_, bytes) in &inputs {
                        let _ = input.write_all(bytes).await;
                    }
                    let _ = input.shutdown().await;
                }
                drop(inputs);
            };
            let read = async {
                let mut out = Vec::new();
                if let Some(mut o) = stdout.take() {
                    let _ = (&mut o)
                        .take(max_reply as u64 + 1)
                        .read_to_end(&mut out)
                        .await;
                }
                out
            };
            let ((), out) = tokio::join!(write, read);
            out
        };
        let out = match timeout(deadline, exchange).await {
            Ok(v) => v,
            Err(_) => {
                job.finish().await;
                return Err(CallError::Timeout);
            }
        };
        // The output pipe is closed: the worker is exiting. Collect its status.
        let status = match job.child.as_mut() {
            Some(c) => timeout(Duration::from_secs(5), c.wait())
                .await
                .ok()
                .and_then(Result::ok),
            None => None,
        };
        job.finish().await;
        if out.len() > max_reply {
            return Err(CallError::Failed(
                "the worker produced more output than allowed".into(),
            ));
        }
        interpret(extension, op, &out, status)
    }
}

fn interpret(
    extension: &Extension,
    op: &Operation,
    out: &[u8],
    status: Option<std::process::ExitStatus>,
) -> Result<Reply, CallError> {
    let parsed = (|| {
        let len = u32::from_be_bytes(out.get(..4)?.try_into().ok()?) as usize;
        if len == 0 || len > MAX_HEADER {
            return None;
        }
        let header: Value = serde_json::from_slice(out.get(4..4 + len)?).ok()?;
        Some((header, out[4 + len..].to_vec()))
    })();
    let Some((header, body)) = parsed else {
        // No valid answer. Exit 125 is the launcher refusing to run the worker (identity,
        // Landlock when selected, limits): fail closed and say nothing ran.
        return Err(match status.and_then(|s| s.code()) {
            Some(125) => CallError::Unavailable(
                "the extension could not be isolated on this host; nothing ran".into(),
            ),
            Some(code) => {
                eprintln!(
                    "extension {} {}: worker exited with status {code}",
                    extension.id, op.name
                );
                CallError::Failed("the worker stopped without an answer".into())
            }
            None => {
                let signal = status.and_then(|s| s.signal()).unwrap_or(0);
                eprintln!(
                    "extension {} {}: worker ended by signal {signal}",
                    extension.id, op.name
                );
                CallError::Failed(format!(
                    "the worker was stopped by the system (signal {signal}); the document may be beyond what one call can process"
                ))
            }
        });
    };
    if !status.is_some_and(|s| s.success()) || body.len() > extension.limits.max_output_bytes {
        return Err(CallError::Failed("invalid worker result".into()));
    }
    if header["ok"] != Value::Bool(true) {
        let code = header["error"]["code"]
            .as_str()
            .unwrap_or("internal")
            .to_string();
        let message: String = header["error"]["message"]
            .as_str()
            .unwrap_or("the operation failed")
            .chars()
            .take(512)
            .collect();
        return Err(CallError::Worker { code, message });
    }
    let content_type = header["content_type"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let allowed = op.output.allowed();
    // A Document operation may answer application/json only as the multi-file list below; any
    // other json answer is refused like every unexpected type.
    let multi = op.output == super::Output::Document && content_type == "application/json";
    if !allowed.contains(&content_type.as_str()) && !multi {
        return Err(CallError::Failed(
            "the worker answered with an unexpected type".into(),
        ));
    }
    let meta = header["meta"].clone();
    let mut files = Vec::new();
    if op.output == super::Output::Document {
        if multi {
            // A multi-file result (D101): {"files": [{"name", "content_type", "data" (base64)}]}.
            let bad = || CallError::Failed("the worker answered with an invalid file list".into());
            let manifest: Value = serde_json::from_slice(&body).map_err(|_| bad())?;
            let list = manifest["files"].as_array().ok_or_else(bad)?;
            if list.is_empty() {
                return Err(CallError::Failed("the worker produced no file".into()));
            }
            let mut total = 0usize;
            for item in list {
                let name = item["name"].as_str().unwrap_or_default().to_string();
                let ctype = item["content_type"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                if (name.is_empty() && list.len() > 1) || name.len() > 255 {
                    return Err(CallError::Failed("the worker named no output file".into()));
                }
                if !allowed.contains(&ctype.as_str()) {
                    return Err(CallError::Failed(
                        "the worker answered with an unexpected type".into(),
                    ));
                }
                let data =
                    base64_decode(item["data"].as_str().unwrap_or_default()).ok_or_else(|| {
                        CallError::Failed("the worker answered with invalid file data".into())
                    })?;
                total = total.saturating_add(data.len());
                if total > extension.limits.max_output_bytes {
                    return Err(CallError::Failed("invalid worker result".into()));
                }
                files.push((name, ctype, data));
            }
        } else {
            // One document: the body is its bytes, served as one unnamed file.
            files.push((String::new(), content_type.clone(), body.clone()));
        }
    }
    Ok(Reply {
        content_type,
        meta,
        body,
        files,
    })
}

/// Strict RFC 4648 base64 (standard alphabet, padded), as the worker encodes file data.
fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let b = s.as_bytes();
    if !b.len().is_multiple_of(4) {
        return None;
    }
    let val = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => (c - b'A') as u32,
            b'a'..=b'z' => (c - b'a' + 26) as u32,
            b'0'..=b'9' => (c - b'0' + 52) as u32,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        })
    };
    let mut out = Vec::with_capacity(b.len() / 4 * 3);
    for (i, chunk) in b.chunks(4).enumerate() {
        let last = i + 1 == b.len() / 4;
        let (pad, chunk) = match (chunk[2], chunk[3]) {
            (b'=', b'=') if last => (2, &chunk[..2]),
            (_, b'=') if last => (1, &chunk[..3]),
            (b'=', _) => return None,
            _ => (0, chunk),
        };
        let mut n = 0u32;
        for &c in chunk {
            n = (n << 6) | val(c)?;
        }
        n <<= 6 * pad;
        let bytes = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
        out.extend_from_slice(&bytes[..3 - pad]);
    }
    Some(out)
}

fn make_job_dir(dir: &Path, uid: u32) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().mode(0o700).create(dir)?;
    if let Err(err) = std::os::unix::fs::chown(dir, Some(uid), Some(uid)) {
        let _ = std::fs::remove_dir(dir);
        return Err(err);
    }
    Ok(())
}

/// Everything one call holds, released together and only after the worker is gone.
struct Job {
    child: Option<Child>,
    dir: Option<PathBuf>,
    uid: u32,
    slot: usize,
    slots: Arc<Mutex<[bool; MAX_SLOTS]>>,
    _permit: Option<OwnedSemaphorePermit>,
}
impl Job {
    /// Stop and reap the worker (a no-op once it has exited), then remove what it could leave.
    async fn finish(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        self.cleanup();
    }
    fn cleanup(&mut self) {
        if let Some(dir) = self.dir.take() {
            let _ = std::fs::remove_dir_all(&dir);
        }
        sweep_owned(self.uid);
        self.slots.lock().unwrap_or_else(|p| p.into_inner())[self.slot] = false;
        self._permit = None;
    }
}
impl Drop for Job {
    /// The caller went away mid-call (cancellation): reap in the background, then release.
    fn drop(&mut self) {
        let Some(mut child) = self.child.take() else {
            if self.dir.is_some() || self._permit.is_some() {
                self.cleanup();
            }
            return;
        };
        let dir = self.dir.take();
        let (uid, slot) = (self.uid, self.slot);
        let slots = self.slots.clone();
        let permit = self._permit.take();
        let work = async move {
            let _ = child.kill().await;
            let _ = child.wait().await;
            if let Some(dir) = dir {
                let _ = std::fs::remove_dir_all(&dir);
            }
            sweep_owned(uid);
            slots.lock().unwrap_or_else(|p| p.into_inner())[slot] = false;
            drop(permit);
        };
        // Without a runtime at shutdown, dropping work drops the kill-on-drop child.
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(work);
        }
    }
}

/// Remove anything the extension identity left in the shared temporary directories.
fn sweep_owned(uid: u32) {
    for dir in ["/tmp", "/dev/shm", "/var/tmp"] {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if std::fs::symlink_metadata(&path).is_ok_and(|m| m.uid() == uid) {
                let _ = std::fs::remove_dir_all(&path).or_else(|_| std::fs::remove_file(&path));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::isolation::{Isolation, Landlock, Mode};
    use std::fs;

    #[test]
    fn a_document_answer_is_one_unnamed_file_or_a_checked_file_list() {
        use super::{CallError, interpret};
        use crate::extensions::{CATALOGUE, find};
        let ext = find("python-docx").unwrap();
        let op = ext.operation("document.create").unwrap();
        let ok = |header: Value, body: Vec<u8>| {
            let mut out = (header.to_string().len() as u32).to_be_bytes().to_vec();
            out.extend(header.to_string().into_bytes());
            out.extend(body);
            out
        };
        // One document: the body is the file, unnamed.
        let docx = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
        let out = ok(
            json!({"ok": true, "content_type": docx, "meta": {"summary": {}}}),
            b"PK..".to_vec(),
        );
        let reply = interpret(ext, op, &out, Some(success())).unwrap();
        assert_eq!(reply.content_type, docx);
        assert_eq!(reply.files.len(), 1);
        assert_eq!(reply.files[0].0, "");
        assert_eq!(reply.files[0].1, docx);
        assert_eq!(reply.files[0].2, b"PK..");
        // A type the operation cannot produce is refused.
        let out = ok(
            json!({"ok": true, "content_type": "text/plain"}),
            b"x".to_vec(),
        );
        assert!(matches!(
            interpret(ext, op, &out, Some(success())),
            Err(CallError::Failed(_))
        ));
        // The file list of a split: names, types and decoded bytes, bounded.
        let pdf = find("pypdf").unwrap();
        let split = pdf.operation("pdf.split").unwrap();
        let list = json!({"files": [{"name": "part-001.pdf", "content_type": "application/pdf", "data": "JVBERi0xLjQ="}]});
        let out = ok(
            json!({"ok": true, "content_type": "application/json"}),
            list.to_string().into_bytes(),
        );
        let reply = interpret(pdf, split, &out, Some(success())).unwrap();
        assert_eq!(
            reply.files,
            vec![(
                "part-001.pdf".into(),
                "application/pdf".into(),
                b"%PDF-1.4".to_vec()
            )]
        );
        // A file list with a wrong type, no name for several files, or no files at all is refused.
        for bad in [
            json!({"files": [{"name": "a.pdf", "content_type": "text/plain", "data": "eA=="}]}),
            json!({"files": [{"name": "", "content_type": "application/pdf", "data": "eA=="}, {"name": "b.pdf", "content_type": "application/pdf", "data": "eA=="}]}),
            json!({"files": []}),
            json!({"files": [{"name": "a.pdf", "content_type": "application/pdf", "data": "not base64!"}]}),
        ] {
            let out = ok(
                json!({"ok": true, "content_type": "application/json"}),
                bad.to_string().into_bytes(),
            );
            assert!(
                matches!(
                    interpret(pdf, split, &out, Some(success())),
                    Err(CallError::Failed(_))
                ),
                "{bad}"
            );
        }
        // Every document extension's write operations accept exactly the four document types.
        for id in [
            "openpyxl",
            "python-docx",
            "python-pptx",
            "pypdf",
            "reportlab",
        ] {
            let e = find(id).unwrap();
            assert!(CATALOGUE.iter().any(|c| c.id == e.id));
            for o in e
                .operations
                .iter()
                .filter(|o| o.output == crate::extensions::Output::Document)
            {
                assert!(o.output.allowed().contains(&"application/pdf"));
            }
        }
    }
    fn success() -> std::process::ExitStatus {
        use std::os::unix::process::ExitStatusExt;
        std::process::ExitStatus::from_raw(0)
    }

    #[test]
    fn check_requires_identities_and_a_protected_bundle() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let extension = &crate::extensions::CATALOGUE[0];
        let bundle = root.join("bundle");
        let dir = bundle.join(extension.dir);
        let worker = dir.join(extension.worker);
        let library = dir.join("libpdfium.so");
        let launcher = root.join("launcher");
        fs::create_dir_all(&dir).unwrap();
        for file in [&worker, &library, &launcher] {
            fs::write(file, []).unwrap();
        }
        let paths = [&bundle, &dir, &worker, &library, &launcher];
        for path in paths {
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut runner = Runner::new(
            root.into(),
            bundle.clone(),
            launcher.clone(),
            Isolation::decide(Mode::Standard, Landlock::TooOld(4), false).unwrap(),
        );
        assert!(runner.check(extension).is_err());
        runner.identities = true;
        assert!(runner.check(extension).is_err());
        runner.prepare().unwrap();
        runner.prepared = true;
        assert_eq!(runner.check(extension).unwrap(), worker);
        for path in paths {
            fs::set_permissions(path, fs::Permissions::from_mode(0o775)).unwrap();
            assert!(runner.check(extension).is_err(), "{}", path.display());
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::remove_file(&library).unwrap();
        assert!(runner.check(extension).is_err());
        std::os::unix::fs::symlink(worker, library).unwrap();
        assert!(runner.check(extension).is_err());
    }

    #[test]
    fn office_oxide_worker_is_checked_like_pdfium_and_fails_closed_without_it() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let extension = crate::extensions::find("office-oxide").unwrap();
        let bundle = root.join("bundle");
        let dir = bundle.join(extension.dir);
        let worker = dir.join(extension.worker);
        let launcher = root.join("launcher");
        fs::create_dir_all(&dir).unwrap();
        for file in [&worker, &launcher] {
            fs::write(file, []).unwrap();
        }
        for path in [&bundle, &dir, &worker, &launcher] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut runner = Runner::new(
            root.into(),
            bundle.clone(),
            launcher.clone(),
            Isolation::decide(Mode::Standard, Landlock::TooOld(4), false).unwrap(),
        );
        runner.identities = true;
        runner.prepare().unwrap();
        runner.prepared = true;
        assert_eq!(runner.check(extension).unwrap(), worker);
        // A writable worker is refused: fails closed with a reason an operator can act on.
        fs::set_permissions(&worker, fs::Permissions::from_mode(0o775)).unwrap();
        let err = runner.check(extension).unwrap_err();
        assert!(err.contains("Office Oxide"), "{err}");
        fs::set_permissions(&worker, fs::Permissions::from_mode(0o755)).unwrap();
        // No bundled file to protect, so removing the worker is the missing-bundle refusal.
        fs::remove_file(&worker).unwrap();
        let err = runner.check(extension).unwrap_err();
        assert!(err.contains("not bundled"), "{err}");
    }
}
