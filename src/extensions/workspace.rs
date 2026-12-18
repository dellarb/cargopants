//! The workspace filesystem layer (D99).
//!
//! Every app has one persistent workspace: `pb_data/workspace`, owned by the app identity. It is
//! part of `pb_data`, so it persists across restarts, sleep, release promotion and rollback, and
//! is carried by backup, export, import, restore and deletion exactly as the rest of `pb_data`.
//!
//! An extension *worker never touches it*. The gateway reads the files an invocation names,
//! hands the bytes to the worker over its pipes and writes what the worker answers, so the
//! worker keeps no filesystem reach beyond its own empty job directory. This module is the only
//! place the gateway touches workspace paths. Its guarantees:
//!
//! * **Confinement.** A path is a list of plain names (no `..`, no `.`, no empty or control
//!   characters). It is resolved one component at a time from the workspace's own directory
//!   handle with `O_NOFOLLOW`, so a symbolic link anywhere on the path (swapped in at any moment
//!   by the app) is refused rather than followed, a path can never leave the root, and a
//!   directory on another device is refused. Nothing is ever resolved by path string.
//! * **Object types.** Only regular files and directories are read. A link, FIFO, socket or
//!   device is refused by name; so is a file that is hard-linked, owned by another identity or
//!   changed while it was read.
//! * **Writes.** Outputs are first staged in a gateway-owned directory the app cannot enter, then
//!   published with `renameat2`: `RENAME_NOREPLACE` for a new file (never overwrites), and
//!   `RENAME_EXCHANGE` when replacing is allowed, which also hands back the displaced file so a
//!   concurrent write by the app is detected after the fact and the whole commit rolled back.
//!   Either every output is published or none is.
//! * **Concurrency.** Overlapping scopes of two invocations of one app that include a write are
//!   refused (`workspace_conflict`).

use crate::error::ApiError;
use axum::http::StatusCode;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    ffi::CString,
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
        unix::ffi::OsStrExt,
    },
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

/// The workspace directory inside `pb_data`.
pub const WORKSPACE_DIR: &str = "workspace";
/// The variable that tells the app where its workspace is; the launcher sets it
/// (`launcher/launcher.c` holds the same name, kept in step by a unit test).
pub const WORKSPACE_ENV: &str = "PLATFORM_APP_WORKSPACE_DIR";
/// Gateway-owned staging, beside `pb_data` in the app directory: never inside what the app can
/// reach, never in a backup.
pub const STAGING_DIR: &str = "workspace-staging";

/// A path is at most this long, with at most this many components of at most this length.
pub const MAX_PATH_BYTES: usize = 1024;
pub const MAX_COMPONENT_BYTES: usize = 255;
pub const MAX_DEPTH: usize = 32;
/// What one invocation may expand or produce.
pub const MAX_INPUT_PATHS: usize = 64;
pub const MAX_FILES: usize = 128;
pub const MAX_WALK_ENTRIES: usize = 10_000;
pub const MAX_TOTAL_INPUT_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_OUTPUT_FILES: usize = 512;
/// Temporary storage one invocation may use for staged outputs.
pub const MAX_STAGED_BYTES: u64 = 256 * 1024 * 1024;
/// Staging directories older than this are leftovers of a crashed gateway and are swept.
const STALE_STAGING_SECS: u64 = 3600;

// ------------------------------------------------------------------------------------ errors

#[derive(Debug)]
pub struct WsError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
}
impl WsError {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> WsError {
        WsError {
            status,
            code,
            message: message.into(),
        }
    }
    pub fn invalid(message: impl Into<String>) -> WsError {
        WsError::new(StatusCode::BAD_REQUEST, "workspace_path_invalid", message)
    }
    pub fn not_found(path: &RelPath) -> WsError {
        WsError::new(
            StatusCode::NOT_FOUND,
            "workspace_not_found",
            format!("`{path}` does not exist in the workspace"),
        )
    }
    pub fn unsupported(message: impl Into<String>) -> WsError {
        WsError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "workspace_unsupported",
            message,
        )
    }
    pub fn unsupported_entry(message: impl Into<String>) -> WsError {
        WsError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "workspace_unsupported_entry",
            message,
        )
    }
    pub fn limit(message: impl Into<String>) -> WsError {
        WsError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "workspace_limit_exceeded",
            message,
        )
    }
    pub fn exists(path: &RelPath) -> WsError {
        WsError::new(
            StatusCode::CONFLICT,
            "workspace_exists",
            format!(
                "`{path}` already exists; nothing was written. Allow replacing with `overwrite`"
            ),
        )
    }
    pub fn modified(path: &RelPath) -> WsError {
        WsError::new(
            StatusCode::CONFLICT,
            "workspace_modified",
            format!("`{path}` changed while the operation ran; nothing was written, retry"),
        )
    }
    pub fn conflict(message: impl Into<String>) -> WsError {
        WsError::new(StatusCode::CONFLICT, "workspace_conflict", message)
    }
    pub fn output_invalid(message: impl Into<String>) -> WsError {
        WsError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "workspace_output_invalid",
            message,
        )
    }
    pub fn unavailable(message: impl Into<String>) -> WsError {
        WsError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "workspace_unavailable",
            message,
        )
    }
    fn io(what: &str, e: io::Error) -> WsError {
        eprintln!("workspace: {what}: {e}");
        WsError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "workspace_error",
            format!("the workspace could not be accessed ({what}); nothing was written"),
        )
    }
    pub fn into_api(self) -> ApiError {
        ApiError::new(self.status, self.code, self.message)
    }
}
type Result<T> = std::result::Result<T, WsError>;

// ------------------------------------------------------------------------------------ paths

/// A workspace-relative path: plain names only. The root is the empty list.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RelPath(Vec<String>);

impl RelPath {
    pub fn root() -> RelPath {
        RelPath(Vec::new())
    }
    /// Parse what an app wrote. `""` and `"."` are the workspace root; one trailing `/` is
    /// ignored; everything else must be plain names separated by single `/`.
    pub fn parse(raw: &str) -> Result<RelPath> {
        if raw.len() > MAX_PATH_BYTES {
            return Err(WsError::invalid("a workspace path is too long"));
        }
        let text = raw.strip_suffix('/').unwrap_or(raw);
        if text.is_empty() && !raw.is_empty() {
            return Err(WsError::invalid(
                "a workspace path is relative to the workspace and cannot start with `/`",
            ));
        }
        if text.is_empty() || text == "." {
            return Ok(RelPath::root());
        }
        let mut parts = Vec::new();
        for part in text.split('/') {
            valid_name(part, raw)?;
            parts.push(part.to_string());
        }
        if parts.len() > MAX_DEPTH {
            return Err(WsError::invalid("a workspace path is nested too deeply"));
        }
        Ok(RelPath(parts))
    }
    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }
    pub fn components(&self) -> &[String] {
        &self.0
    }
    pub fn join(&self, name: &str) -> RelPath {
        let mut v = self.0.clone();
        v.push(name.to_string());
        RelPath(v)
    }
    /// Append a relative path (already validated).
    pub fn join_path(&self, rel: &RelPath) -> RelPath {
        let mut v = self.0.clone();
        v.extend(rel.0.iter().cloned());
        RelPath(v)
    }
    pub fn file_name(&self) -> Option<&str> {
        self.0.last().map(String::as_str)
    }
    pub fn parent(&self) -> Option<RelPath> {
        (!self.0.is_empty()).then(|| RelPath(self.0[..self.0.len() - 1].to_vec()))
    }
    /// `self` is `other` or lies below it.
    pub fn starts_with(&self, other: &RelPath) -> bool {
        self.0.len() >= other.0.len() && self.0[..other.0.len()] == other.0[..]
    }
    pub fn overlaps(&self, other: &RelPath) -> bool {
        self.starts_with(other) || other.starts_with(self)
    }
    /// A copy with `suffix` as the last component's extension (replacing an existing one, as
    /// `Path::with_extension` does), or with `suffix` added when it has none.
    pub fn with_extension(&self, suffix: &str) -> Result<RelPath> {
        let mut v = self.0.clone();
        let last = v
            .last_mut()
            .ok_or_else(|| WsError::invalid("the workspace root has no file name"))?;
        match last.rfind('.') {
            Some(i) if i > 0 => last.truncate(i),
            _ => {}
        }
        last.push_str(suffix);
        valid_name(last, last)?;
        Ok(RelPath(v))
    }
    /// A copy with `suffix` added to the last component.
    pub fn with_suffix(&self, suffix: &str) -> Result<RelPath> {
        let mut v = self.0.clone();
        let last = v
            .last_mut()
            .ok_or_else(|| WsError::invalid("the workspace root has no file name"))?;
        last.push_str(suffix);
        valid_name(last, last)?;
        Ok(RelPath(v))
    }
}
impl std::fmt::Display for RelPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0.is_empty() {
            f.write_str(".")
        } else {
            f.write_str(&self.0.join("/"))
        }
    }
}

fn valid_name(part: &str, whole: &str) -> Result<()> {
    if part.is_empty() || part == "." || part == ".." {
        return Err(WsError::invalid(format!(
            "`{}` is not a valid workspace path: names cannot be empty, `.` or `..`",
            clip(whole)
        )));
    }
    if part.len() > MAX_COMPONENT_BYTES {
        return Err(WsError::invalid("a workspace file name is too long"));
    }
    if part
        .chars()
        .any(|c| c.is_control() || c == '\\' || c == '\u{fffd}')
    {
        return Err(WsError::invalid(format!(
            "`{}` is not a valid workspace path: control characters and `\\` are not allowed",
            clip(whole)
        )));
    }
    Ok(())
}

fn clip(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(80).collect()
}

// ---------------------------------------------------------------------------- low-level calls

fn cname(name: &str) -> io::Result<CString> {
    CString::new(name.as_bytes()).map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))
}

fn cvt(rc: libc::c_int) -> io::Result<libc::c_int> {
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(rc)
    }
}

fn open_at(dir: RawFd, name: &str, flags: i32, mode: u32) -> io::Result<OwnedFd> {
    let c = cname(name)?;
    loop {
        let fd = unsafe {
            libc::openat(
                dir,
                c.as_ptr(),
                flags | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NOCTTY,
                mode,
            )
        };
        if fd >= 0 {
            return Ok(unsafe { OwnedFd::from_raw_fd(fd) });
        }
        let e = io::Error::last_os_error();
        if e.raw_os_error() != Some(libc::EINTR) {
            return Err(e);
        }
    }
}

fn open_dir_at(dir: RawFd, name: &str) -> io::Result<OwnedFd> {
    open_at(dir, name, libc::O_RDONLY | libc::O_DIRECTORY, 0)
}

fn fstat(fd: RawFd) -> io::Result<libc::stat> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    cvt(unsafe { libc::fstat(fd, &mut st) })?;
    Ok(st)
}

fn fstat_at(dir: RawFd, name: &str) -> io::Result<libc::stat> {
    let c = cname(name)?;
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    cvt(unsafe { libc::fstatat(dir, c.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) })?;
    Ok(st)
}

fn rename2(from_dir: RawFd, from: &str, to_dir: RawFd, to: &str, flags: u32) -> io::Result<()> {
    let (a, b) = (cname(from)?, cname(to)?);
    let rc = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            from_dir,
            a.as_ptr(),
            to_dir,
            b.as_ptr(),
            flags,
        )
    };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
const RENAME_NOREPLACE: u32 = 1;
const RENAME_EXCHANGE: u32 = 2;

fn unlink_at(dir: RawFd, name: &str, directory: bool) -> io::Result<()> {
    let c = cname(name)?;
    cvt(unsafe {
        libc::unlinkat(
            dir,
            c.as_ptr(),
            if directory { libc::AT_REMOVEDIR } else { 0 },
        )
    })
    .map(|_| ())
}

fn is_dir(st: &libc::stat) -> bool {
    st.st_mode & libc::S_IFMT == libc::S_IFDIR
}
fn is_reg(st: &libc::stat) -> bool {
    st.st_mode & libc::S_IFMT == libc::S_IFREG
}
fn kind_name(st: &libc::stat) -> &'static str {
    match st.st_mode & libc::S_IFMT {
        libc::S_IFLNK => "a symbolic link",
        libc::S_IFIFO => "a FIFO",
        libc::S_IFSOCK => "a socket",
        libc::S_IFBLK | libc::S_IFCHR => "a device",
        libc::S_IFDIR => "a directory",
        _ => "not a regular file",
    }
}

/// The names in a directory, sorted. Never `.` and `..`.
fn list_names(dir: RawFd) -> io::Result<Vec<String>> {
    let dup = cvt(unsafe { libc::fcntl(dir, libc::F_DUPFD_CLOEXEC, 3) })?;
    let handle = unsafe { libc::fdopendir(dup) };
    if handle.is_null() {
        let e = io::Error::last_os_error();
        unsafe { libc::close(dup) };
        return Err(e);
    }
    let mut names = Vec::new();
    let mut bad = false;
    loop {
        unsafe { *libc::__errno_location() = 0 };
        let ent = unsafe { libc::readdir(handle) };
        if ent.is_null() {
            let errno = unsafe { *libc::__errno_location() };
            unsafe { libc::closedir(handle) };
            if errno != 0 {
                return Err(io::Error::from_raw_os_error(errno));
            }
            break;
        }
        let raw = unsafe { std::ffi::CStr::from_ptr((*ent).d_name.as_ptr()) }.to_bytes();
        if raw == b"." || raw == b".." {
            continue;
        }
        match std::str::from_utf8(raw) {
            Ok(s) => names.push(s.to_string()),
            Err(_) => bad = true,
        }
        if names.len() > MAX_WALK_ENTRIES * 2 {
            unsafe { libc::closedir(handle) };
            return Err(io::Error::from_raw_os_error(libc::EOVERFLOW));
        }
    }
    if bad {
        return Err(io::Error::from_raw_os_error(libc::EILSEQ));
    }
    names.sort();
    Ok(names)
}

fn random_name() -> io::Result<String> {
    let mut raw = [0u8; 12];
    getrandom::fill(&mut raw).map_err(|_| io::Error::other("no randomness"))?;
    Ok(raw.iter().map(|b| format!("{b:02x}")).collect())
}

// ---------------------------------------------------------------------------- fingerprints

/// What identifies one file's state. `ctime` changes when a file is renamed, so it is compared
/// only before the gateway itself moves anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fingerprint {
    dev: u64,
    ino: u64,
    size: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
}
impl Fingerprint {
    /// `stat` field widths differ between architectures (AMD64 and ARM64), hence the casts.
    #[allow(clippy::unnecessary_cast)]
    fn of(st: &libc::stat) -> Fingerprint {
        Fingerprint {
            dev: st.st_dev as u64,
            ino: st.st_ino as u64,
            size: st.st_size as u64,
            mtime: (st.st_mtime as i64, st.st_mtime_nsec as i64),
            ctime: (st.st_ctime as i64, st.st_ctime_nsec as i64),
        }
    }
    /// The same file with the same content, whatever has happened to its name or ctime since.
    fn same_content(&self, other: &Fingerprint) -> bool {
        (self.dev, self.ino, self.size, self.mtime)
            == (other.dev, other.ino, other.size, other.mtime)
    }
}

/// A regular file found by [`Workspace::expand`].
#[derive(Clone, Debug)]
pub struct Listed {
    pub path: RelPath,
    pub size: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Directory,
}

// ---------------------------------------------------------------------------- the workspace

/// One app's workspace, opened for one invocation. Holds only descriptors: dropping it releases
/// everything.
pub struct Workspace {
    root: OwnedFd,
    dev: u64,
    /// The app identity (uid = gid); `None` only in tests and on hosts without identities.
    owner: Option<u32>,
    staging_root: PathBuf,
}

impl Workspace {
    /// Open the workspace of the app whose directory is `app_dir`, creating it when it is
    /// missing (an app created before workspaces, or restored from an older archive).
    pub fn open(app_dir: &Path, owner: Option<u32>) -> Result<Workspace> {
        let app = open_path_dir(app_dir).map_err(|e| WsError::io("app directory", e))?;
        let data = match open_dir_at(app.as_raw_fd(), "pb_data") {
            Ok(fd) => fd,
            Err(e) => return Err(WsError::io("pb_data", e)),
        };
        let root = match open_dir_at(data.as_raw_fd(), WORKSPACE_DIR) {
            Ok(fd) => fd,
            Err(e) if e.raw_os_error() == Some(libc::ENOENT) => {
                create_dir_at(data.as_raw_fd(), WORKSPACE_DIR, owner)
                    .map_err(|e| WsError::io("create the workspace", e))?;
                open_dir_at(data.as_raw_fd(), WORKSPACE_DIR)
                    .map_err(|e| WsError::io("workspace", e))?
            }
            Err(e) if matches!(e.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)) => {
                return Err(WsError::unavailable(
                    "the workspace is not a plain directory; the platform refuses to use it",
                ));
            }
            Err(e) => return Err(WsError::io("workspace", e)),
        };
        let st = fstat(root.as_raw_fd()).map_err(|e| WsError::io("workspace", e))?;
        if let Some(uid) = owner
            && st.st_uid != uid
        {
            return Err(WsError::unavailable(
                "the workspace is not owned by the app; the platform refuses to use it",
            ));
        }
        Ok(Workspace {
            root,
            dev: st.st_dev as u64,
            owner,
            staging_root: app_dir.join(STAGING_DIR),
        })
    }

    /// Resolve `path` below the root to a directory handle: component by component, never
    /// following a link, never leaving the root's device. `create` makes missing directories
    /// (recorded in `made` so a failed commit can remove them).
    fn dir_of(
        &self,
        path: &RelPath,
        create: bool,
        made: &mut Vec<(OwnedFd, String)>,
    ) -> Result<OwnedFd> {
        let mut cur = dup(self.root.as_raw_fd()).map_err(|e| WsError::io("workspace", e))?;
        for (i, name) in path.components().iter().enumerate() {
            let next = match open_dir_at(cur.as_raw_fd(), name) {
                Ok(fd) => fd,
                Err(e) if e.raw_os_error() == Some(libc::ENOENT) && create => {
                    create_dir_at(cur.as_raw_fd(), name, self.owner)
                        .map_err(|e| WsError::io("create a directory", e))?;
                    let parent = dup(cur.as_raw_fd()).map_err(|e| WsError::io("directory", e))?;
                    made.push((parent, name.clone()));
                    open_dir_at(cur.as_raw_fd(), name)
                        .map_err(|e| WsError::io("open a created directory", e))?
                }
                Err(e) if e.raw_os_error() == Some(libc::ENOENT) => {
                    return Err(WsError::not_found(&RelPath(path.0[..=i].to_vec())));
                }
                Err(e) if matches!(e.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)) => {
                    return Err(WsError::unsupported_entry(format!(
                        "`{}` is not a plain directory (links are never followed)",
                        RelPath(path.0[..=i].to_vec())
                    )));
                }
                Err(e) => return Err(WsError::io("open a directory", e)),
            };
            let st = fstat(next.as_raw_fd()).map_err(|e| WsError::io("directory", e))?;
            if st.st_dev as u64 != self.dev {
                return Err(WsError::unsupported_entry(format!(
                    "`{}` is on another filesystem",
                    RelPath(path.0[..=i].to_vec())
                )));
            }
            cur = next;
        }
        Ok(cur)
    }

    fn check_owner(&self, st: &libc::stat, path: &RelPath) -> Result<()> {
        if let Some(uid) = self.owner
            && st.st_uid != uid
        {
            return Err(WsError::unsupported_entry(format!(
                "`{path}` is not owned by the app"
            )));
        }
        Ok(())
    }

    /// What `path` is: a regular file or a directory; anything else is refused by name.
    pub fn kind(&self, path: &RelPath) -> Result<Kind> {
        let Some(parent) = path.parent() else {
            return Ok(Kind::Directory);
        };
        let dir = self.dir_of(&parent, false, &mut Vec::new())?;
        let name = path.file_name().unwrap_or_default();
        let st = match fstat_at(dir.as_raw_fd(), name) {
            Ok(st) => st,
            Err(e) if e.raw_os_error() == Some(libc::ENOENT) => {
                return Err(WsError::not_found(path));
            }
            Err(e) => return Err(WsError::io("stat", e)),
        };
        self.check_owner(&st, path)?;
        if is_dir(&st) {
            Ok(Kind::Directory)
        } else if is_reg(&st) && st.st_nlink == 1 {
            Ok(Kind::File)
        } else {
            Err(WsError::unsupported_entry(format!(
                "`{path}` is {}; only regular files and directories are supported",
                if is_reg(&st) {
                    "a hard-linked file"
                } else {
                    kind_name(&st)
                }
            )))
        }
    }

    pub fn exists(&self, path: &RelPath) -> Result<bool> {
        let Some(parent) = path.parent() else {
            return Ok(true);
        };
        let dir = match self.dir_of(&parent, false, &mut Vec::new()) {
            Ok(d) => d,
            Err(e) if e.code == "workspace_not_found" => return Ok(false),
            Err(e) => return Err(e),
        };
        match fstat_at(dir.as_raw_fd(), path.file_name().unwrap_or_default()) {
            Ok(_) => Ok(true),
            Err(e) if e.raw_os_error() == Some(libc::ENOENT) => Ok(false),
            Err(e) => Err(WsError::io("stat", e)),
        }
    }

    /// Every regular file at or below `root` (a file lists itself), in name order. A link, a
    /// special file, a hard-linked or foreign-owned file anywhere below is refused by name:
    /// nothing is skipped silently.
    pub fn expand(
        &self,
        root: &RelPath,
        recursive: bool,
        suffixes: &[String],
    ) -> Result<Vec<(Listed, Fingerprint)>> {
        if self.kind(root)? == Kind::File {
            let parent = root.parent().unwrap_or_else(RelPath::root);
            let dir = self.dir_of(&parent, false, &mut Vec::new())?;
            let st = fstat_at(dir.as_raw_fd(), root.file_name().unwrap_or_default())
                .map_err(|e| WsError::io("stat", e))?;
            return Ok(vec![(
                Listed {
                    path: root.clone(),
                    size: st.st_size as u64,
                },
                Fingerprint::of(&st),
            )]);
        }
        let dir = self.dir_of(root, false, &mut Vec::new())?;
        let mut out = Vec::new();
        let mut seen = 0usize;
        self.walk(
            dir.as_raw_fd(),
            root,
            0,
            recursive,
            suffixes,
            &mut seen,
            &mut out,
        )?;
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    fn walk(
        &self,
        dir: RawFd,
        at: &RelPath,
        depth: usize,
        recursive: bool,
        suffixes: &[String],
        seen: &mut usize,
        out: &mut Vec<(Listed, Fingerprint)>,
    ) -> Result<()> {
        let names = list_names(dir).map_err(|e| {
            if e.raw_os_error() == Some(libc::EILSEQ) {
                WsError::unsupported_entry(format!("`{at}` has a file name that is not UTF-8"))
            } else if e.raw_os_error() == Some(libc::EOVERFLOW) {
                WsError::limit(format!("`{at}` holds too many entries"))
            } else {
                WsError::io("list a directory", e)
            }
        })?;
        for name in names {
            *seen += 1;
            if *seen > MAX_WALK_ENTRIES {
                return Err(WsError::limit(format!(
                    "the input holds more than {MAX_WALK_ENTRIES} entries"
                )));
            }
            valid_name(&name, &name).map_err(|_| {
                WsError::unsupported_entry(format!(
                    "`{}` has a file name the platform cannot use",
                    at.join(&name.replace(|c: char| c.is_control(), "?"))
                ))
            })?;
            let path = at.join(&name);
            let st = fstat_at(dir, &name).map_err(|e| WsError::io("stat", e))?;
            self.check_owner(&st, &path)?;
            if is_dir(&st) {
                if !recursive {
                    continue;
                }
                if depth + 1 > MAX_DEPTH {
                    return Err(WsError::limit("the input is nested too deeply"));
                }
                let child = open_dir_at(dir, &name).map_err(|e| match e.raw_os_error() {
                    Some(libc::ELOOP | libc::ENOTDIR) => WsError::modified(&path),
                    _ => WsError::io("open a directory", e),
                })?;
                if fstat(child.as_raw_fd())
                    .map_err(|e| WsError::io("directory", e))?
                    .st_dev as u64
                    != self.dev
                {
                    return Err(WsError::unsupported_entry(format!(
                        "`{path}` is on another filesystem"
                    )));
                }
                self.walk(
                    child.as_raw_fd(),
                    &path,
                    depth + 1,
                    recursive,
                    suffixes,
                    seen,
                    out,
                )?;
            } else if is_reg(&st) && st.st_nlink == 1 {
                if !suffixes.is_empty() {
                    let lower = name.to_lowercase();
                    if !suffixes.iter().any(|s| lower.ends_with(s)) {
                        continue;
                    }
                }
                if out.len() >= MAX_FILES {
                    return Err(WsError::limit(format!(
                        "the input holds more than {MAX_FILES} files; select a smaller directory or use `suffixes`"
                    )));
                }
                out.push((
                    Listed {
                        path,
                        size: st.st_size as u64,
                    },
                    Fingerprint::of(&st),
                ));
            } else {
                return Err(WsError::unsupported_entry(format!(
                    "`{path}` is {}; only regular files and directories are supported",
                    if is_reg(&st) {
                        "a hard-linked file"
                    } else {
                        kind_name(&st)
                    }
                )));
            }
        }
        Ok(())
    }

    /// Read one regular file whole, refusing one larger than `max` or changed while it was read.
    /// `expect` (from [`Workspace::expand`]) makes a file that changed since then `workspace_modified`.
    pub fn read(&self, path: &RelPath, max: u64, expect: Option<&Fingerprint>) -> Result<Vec<u8>> {
        let parent = path.parent().unwrap_or_else(RelPath::root);
        let dir = self.dir_of(&parent, false, &mut Vec::new())?;
        let name = path.file_name().unwrap_or_default();
        let fd =
            open_at(dir.as_raw_fd(), name, libc::O_RDONLY | libc::O_NONBLOCK, 0).map_err(|e| {
                match e.raw_os_error() {
                    Some(libc::ENOENT) => WsError::not_found(path),
                    Some(libc::ELOOP) => WsError::unsupported_entry(format!(
                        "`{path}` is a symbolic link; links are never followed"
                    )),
                    _ => WsError::io("open a file", e),
                }
            })?;
        let before = fstat(fd.as_raw_fd()).map_err(|e| WsError::io("stat", e))?;
        if !is_reg(&before) || before.st_nlink != 1 {
            return Err(WsError::unsupported_entry(format!(
                "`{path}` is {}; only regular files are supported",
                if is_reg(&before) {
                    "a hard-linked file"
                } else {
                    kind_name(&before)
                }
            )));
        }
        self.check_owner(&before, path)?;
        let fp = Fingerprint::of(&before);
        if expect.is_some_and(|e| *e != fp) {
            return Err(WsError::modified(path));
        }
        if fp.size > max {
            return Err(WsError::limit(format!(
                "`{path}` is {} bytes, over this operation's input limit of {max}",
                fp.size
            )));
        }
        let mut data = Vec::with_capacity(fp.size as usize);
        let mut file = std::fs::File::from(fd);
        (&mut file)
            .take(max + 1)
            .read_to_end(&mut data)
            .map_err(|e| WsError::io("read a file", e))?;
        let after = fstat(file.as_raw_fd()).map_err(|e| WsError::io("stat", e))?;
        if Fingerprint::of(&after) != fp || data.len() as u64 != fp.size {
            return Err(WsError::modified(path));
        }
        Ok(data)
    }

    /// A fresh staging area for this invocation.
    pub fn staging(&self) -> Result<Staging> {
        sweep_stale(&self.staging_root);
        let dir = &self.staging_root;
        match std::fs::create_dir(dir) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(WsError::io("create staging", e)),
        }
        let st = std::fs::symlink_metadata(dir).map_err(|e| WsError::io("staging", e))?;
        if !st.is_dir() {
            return Err(WsError::unavailable("workspace staging is not a directory"));
        }
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
        let name = random_name().map_err(|e| WsError::io("staging name", e))?;
        let path = self.staging_root.join(name);
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&path)
                .map_err(|e| WsError::io("create staging", e))?;
        }
        let dir = open_path_dir(&path).map_err(|e| WsError::io("staging", e))?;
        if fstat(dir.as_raw_fd())
            .map_err(|e| WsError::io("staging", e))?
            .st_dev as u64
            != self.dev
        {
            let _ = std::fs::remove_dir(&path);
            return Err(WsError::unavailable(
                "workspace staging is on another filesystem than the workspace",
            ));
        }
        Ok(Staging {
            dir,
            path,
            owner: self.owner,
            next: 0,
            bytes: 0,
        })
    }

    /// Publish staged outputs and deletions: all of them or none.
    ///
    /// Nothing existing is overwritten except where [`Replace`] allows it. A file that is
    /// replaced is swapped out atomically and examined: if it is not the file that was
    /// snapshotted (the app wrote it meanwhile) everything done so far is undone and the commit
    /// fails with `workspace_modified`.
    pub fn commit(
        &self,
        staging: &Staging,
        outputs: &[Output],
        deletions: &[Deletion],
    ) -> Result<Vec<Placed>> {
        let mut journal = Journal::default();
        match self.apply(staging, outputs, deletions, &mut journal) {
            Ok(placed) => Ok(placed),
            Err(e) => {
                journal.undo(staging);
                Err(e)
            }
        }
    }

    fn apply(
        &self,
        staging: &Staging,
        outputs: &[Output],
        deletions: &[Deletion],
        journal: &mut Journal,
    ) -> Result<Vec<Placed>> {
        let sfd = staging.dir.as_raw_fd();
        let mut placed = Vec::new();
        // Before anything moves, every snapshotted file must still be as it was.
        for out in outputs {
            if let Replace::Snapshot(fp) = &out.replace {
                self.verify(&out.dest, fp)?;
            }
        }
        for del in deletions {
            self.verify(&del.path, &del.expect)?;
        }
        for out in outputs {
            let parent = out.dest.parent().unwrap_or_else(RelPath::root);
            let mut made = Vec::new();
            let result = self.dir_of(&parent, true, &mut made);
            journal.dirs.extend(made);
            let dir = result?;
            let leaf = out
                .dest
                .file_name()
                .ok_or_else(|| WsError::output_invalid("an output needs a file name"))?
                .to_string();
            let staged = out.staged.as_str();
            match rename2(sfd, staged, dir.as_raw_fd(), &leaf, RENAME_NOREPLACE) {
                Ok(()) => {
                    journal.steps.push(Step::Created {
                        dir,
                        leaf,
                        staged: staged.to_string(),
                    });
                    placed.push(Placed { created: true });
                    continue;
                }
                Err(e) if e.raw_os_error() == Some(libc::EEXIST) => {}
                Err(e) => return Err(WsError::io("publish an output", e)),
            }
            // Something is there.
            if matches!(out.replace, Replace::Never) {
                return Err(WsError::exists(&out.dest));
            }
            let st = fstat_at(dir.as_raw_fd(), &leaf).map_err(|e| WsError::io("stat", e))?;
            if !is_reg(&st) || st.st_nlink != 1 {
                return Err(WsError::output_invalid(format!(
                    "`{}` exists and is not a regular file; it will not be replaced",
                    out.dest
                )));
            }
            self.check_owner(&st, &out.dest)?;
            if let Replace::Snapshot(fp) = &out.replace
                && !Fingerprint::of(&st).same_content(fp)
            {
                return Err(WsError::modified(&out.dest));
            }
            rename2(sfd, staged, dir.as_raw_fd(), &leaf, RENAME_EXCHANGE).map_err(|e| {
                if matches!(e.raw_os_error(), Some(libc::EINVAL | libc::ENOSYS)) {
                    WsError::unavailable(
                        "this filesystem cannot atomically replace a file (renameat2 exchange)",
                    )
                } else {
                    WsError::io("replace a file", e)
                }
            })?;
            journal.steps.push(Step::Exchanged {
                dir: dup(dir.as_raw_fd()).map_err(|e| WsError::io("directory", e))?,
                leaf: leaf.clone(),
                staged: staged.to_string(),
            });
            // The displaced file is now in staging under the output's staged name.
            if let Replace::Snapshot(fp) = &out.replace {
                let old = fstat_at(sfd, staged).map_err(|e| WsError::io("stat", e))?;
                if !Fingerprint::of(&old).same_content(fp) {
                    return Err(WsError::modified(&out.dest));
                }
            }
            placed.push(Placed { created: false });
        }
        for (i, del) in deletions.iter().enumerate() {
            let parent = del.path.parent().unwrap_or_else(RelPath::root);
            let dir = self.dir_of(&parent, false, &mut Vec::new())?;
            let leaf = del.path.file_name().unwrap_or_default().to_string();
            let trash = format!("trash-{i}");
            rename2(dir.as_raw_fd(), &leaf, sfd, &trash, RENAME_NOREPLACE)
                .map_err(|e| WsError::io("delete a file", e))?;
            journal.steps.push(Step::Deleted {
                dir,
                leaf,
                trash: trash.clone(),
            });
            let old = fstat_at(sfd, &trash).map_err(|e| WsError::io("stat", e))?;
            if !Fingerprint::of(&old).same_content(&del.expect) {
                return Err(WsError::modified(&del.path));
            }
        }
        Ok(placed)
    }

    /// The file at `path` is still the one that was snapshotted.
    fn verify(&self, path: &RelPath, expect: &Fingerprint) -> Result<()> {
        let parent = path.parent().unwrap_or_else(RelPath::root);
        let dir = match self.dir_of(&parent, false, &mut Vec::new()) {
            Ok(d) => d,
            Err(e) if e.code == "workspace_not_found" => return Err(WsError::modified(path)),
            Err(e) => return Err(e),
        };
        match fstat_at(dir.as_raw_fd(), path.file_name().unwrap_or_default()) {
            Ok(st) if is_reg(&st) && Fingerprint::of(&st) == *expect => Ok(()),
            Ok(_) => Err(WsError::modified(path)),
            Err(e) if e.raw_os_error() == Some(libc::ENOENT) => Err(WsError::modified(path)),
            Err(e) => Err(WsError::io("stat", e)),
        }
    }
}

fn open_path_dir(path: &Path) -> io::Result<OwnedFd> {
    let c = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
    let fd = cvt(unsafe {
        libc::open(
            c.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    })?;
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn dup(fd: RawFd) -> io::Result<OwnedFd> {
    let n = cvt(unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 3) })?;
    Ok(unsafe { OwnedFd::from_raw_fd(n) })
}

fn create_dir_at(dir: RawFd, name: &str, owner: Option<u32>) -> io::Result<()> {
    let c = cname(name)?;
    cvt(unsafe { libc::mkdirat(dir, c.as_ptr(), 0o700) })?;
    if let Some(uid) = owner {
        let child = open_dir_at(dir, name)?;
        cvt(unsafe { libc::fchown(child.as_raw_fd(), uid, uid) })?;
    }
    Ok(())
}

/// Remove stale staging directories (a gateway that died mid-invocation).
fn sweep_stale(root: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age.as_secs() > STALE_STAGING_SECS);
        if old {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

// ----------------------------------------------------------------------------------- staging

/// A gateway-owned directory holding outputs until they are published. The app cannot enter it.
/// Removed when dropped, whatever happened.
pub struct Staging {
    dir: OwnedFd,
    path: PathBuf,
    owner: Option<u32>,
    next: usize,
    bytes: u64,
}

impl Staging {
    /// Stage one output's bytes; returns its staged name and SHA-256.
    pub fn put(&mut self, data: &[u8]) -> Result<(String, String)> {
        if self.next >= MAX_OUTPUT_FILES {
            return Err(WsError::limit(format!(
                "an invocation may produce at most {MAX_OUTPUT_FILES} files"
            )));
        }
        self.bytes += data.len() as u64;
        if self.bytes > MAX_STAGED_BYTES {
            return Err(WsError::limit(format!(
                "an invocation may produce at most {} MiB of files",
                MAX_STAGED_BYTES / (1024 * 1024)
            )));
        }
        let name = format!("o{}", self.next);
        self.next += 1;
        let fd = open_at(
            self.dir.as_raw_fd(),
            &name,
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
            0o600,
        )
        .map_err(|e| WsError::io("stage an output", e))?;
        if let Some(uid) = self.owner {
            cvt(unsafe { libc::fchown(fd.as_raw_fd(), uid, uid) })
                .map_err(|e| WsError::io("stage an output", e))?;
        }
        let mut file = std::fs::File::from(fd);
        file.write_all(data)
            .map_err(|e| WsError::io("stage an output", e))?;
        Ok((name, format!("{:x}", Sha256::digest(data))))
    }
}
impl Drop for Staging {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// What may happen when an output's destination already exists.
#[derive(Clone, Debug)]
pub enum Replace {
    /// Refuse: the default.
    Never,
    /// Replace an existing regular file.
    Any,
    /// Replace exactly the file that was snapshotted (in-place modification).
    Snapshot(Fingerprint),
}

pub struct Output {
    pub dest: RelPath,
    pub staged: String,
    pub replace: Replace,
}
pub struct Deletion {
    pub path: RelPath,
    pub expect: Fingerprint,
}
#[derive(Debug)]
pub struct Placed {
    pub created: bool,
}

enum Step {
    Created {
        dir: OwnedFd,
        leaf: String,
        staged: String,
    },
    Exchanged {
        dir: OwnedFd,
        leaf: String,
        staged: String,
    },
    Deleted {
        dir: OwnedFd,
        leaf: String,
        trash: String,
    },
}
#[derive(Default)]
struct Journal {
    steps: Vec<Step>,
    dirs: Vec<(OwnedFd, String)>,
}
impl Journal {
    /// Put everything back, newest first. Best effort by construction: each step is a rename
    /// of a file this commit itself moved.
    fn undo(&mut self, staging: &Staging) {
        let sfd = staging.dir.as_raw_fd();
        while let Some(step) = self.steps.pop() {
            match step {
                Step::Created { dir, leaf, staged } => {
                    let _ = rename2(dir.as_raw_fd(), &leaf, sfd, &staged, RENAME_NOREPLACE);
                }
                Step::Exchanged { dir, leaf, staged } => {
                    let _ = rename2(sfd, &staged, dir.as_raw_fd(), &leaf, RENAME_EXCHANGE);
                }
                Step::Deleted { dir, leaf, trash } => {
                    let _ = rename2(sfd, &trash, dir.as_raw_fd(), &leaf, RENAME_NOREPLACE);
                }
            }
        }
        while let Some((dir, name)) = self.dirs.pop() {
            let _ = unlink_at(dir.as_raw_fd(), &name, true);
        }
    }
}

// --------------------------------------------------------------------------- scope registry

/// One invocation's scopes: its id, then (path, writes) pairs.
type Held = (u64, Vec<(RelPath, bool)>);

/// The scopes of the invocations in flight, per app. Two invocations of one app may not hold
/// overlapping scopes when either writes.
#[derive(Default)]
pub struct Scopes {
    held: Mutex<HashMap<String, Vec<Held>>>,
    next: AtomicU64,
}

pub struct ScopeGuard {
    scopes: Arc<Scopes>,
    app: String,
    id: u64,
}

impl Scopes {
    /// `wanted` is (path, writes). Refused with `workspace_conflict` when it overlaps a scope in
    /// flight and either side writes.
    pub fn acquire(
        self: &Arc<Self>,
        app: &str,
        wanted: Vec<(RelPath, bool)>,
    ) -> Result<ScopeGuard> {
        let mut held = self.held.lock().unwrap_or_else(|p| p.into_inner());
        let mine = held.entry(app.to_string()).or_default();
        for (other_id, others) in mine.iter() {
            let _ = other_id;
            for (path, write) in &wanted {
                for (theirs, their_write) in others {
                    if (*write || *their_write) && path.overlaps(theirs) {
                        return Err(WsError::conflict(format!(
                            "`{path}` overlaps a workspace operation already in progress that reads or writes it; retry when it finishes"
                        )));
                    }
                }
            }
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        mine.push((id, wanted));
        Ok(ScopeGuard {
            scopes: self.clone(),
            app: app.to_string(),
            id,
        })
    }
}
impl Drop for ScopeGuard {
    fn drop(&mut self) {
        let mut held = self.scopes.held.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(list) = held.get_mut(&self.app) {
            list.retain(|(id, _)| *id != self.id);
            if list.is_empty() {
                held.remove(&self.app);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    struct Fixture {
        _temp: tempfile::TempDir,
        app: PathBuf,
        root: PathBuf,
    }
    fn fixture() -> Fixture {
        let temp = tempfile::tempdir().unwrap();
        let app = temp.path().join("app");
        let root = app.join("pb_data").join(WORKSPACE_DIR);
        fs::create_dir_all(&root).unwrap();
        Fixture {
            _temp: temp,
            app,
            root,
        }
    }
    fn uid() -> u32 {
        unsafe { libc::geteuid() }
    }
    fn open(f: &Fixture) -> Workspace {
        Workspace::open(&f.app, Some(uid())).unwrap()
    }
    fn p(s: &str) -> RelPath {
        RelPath::parse(s).unwrap()
    }

    #[test]
    fn paths_are_plain_names_only() {
        for bad in [
            "/etc/passwd",
            "../x",
            "a/../b",
            "a/./b",
            "a//b",
            "a\\b",
            "a/\u{0}b",
            "a/\nb",
            "//",
            &"a/".repeat(40),
            &"x".repeat(300),
            &format!("{}/x", "d".repeat(1100)),
        ] {
            assert!(RelPath::parse(bad).is_err(), "{bad:?}");
        }
        assert!(RelPath::parse("").unwrap().is_root());
        assert!(RelPath::parse(".").unwrap().is_root());
        assert_eq!(p("a/b/").to_string(), "a/b");
        assert_eq!(p("réport/日本語.pdf").to_string(), "réport/日本語.pdf");
        assert!(p("a/b").starts_with(&p("a")));
        assert!(!p("ab").starts_with(&p("a")));
        assert!(p("a").overlaps(&p("a/b")));
        assert!(RelPath::root().overlaps(&p("x")));
    }

    #[test]
    fn reads_a_file_and_refuses_links_special_files_and_hard_links() {
        let f = fixture();
        fs::write(f.root.join("a.txt"), b"hello").unwrap();
        fs::create_dir(f.root.join("d")).unwrap();
        fs::write(f.root.join("d/b.txt"), b"bee").unwrap();
        let ws = open(&f);
        assert_eq!(ws.read(&p("a.txt"), 100, None).unwrap(), b"hello");
        assert_eq!(ws.read(&p("d/b.txt"), 100, None).unwrap(), b"bee");
        assert_eq!(
            ws.read(&p("a.txt"), 3, None).unwrap_err().code,
            "workspace_limit_exceeded"
        );
        assert_eq!(
            ws.read(&p("missing"), 3, None).unwrap_err().code,
            "workspace_not_found"
        );

        // A file outside the workspace, reached by link, by directory link and by a link in
        // the middle of the path, is never read.
        let outside = f.app.join("pb_data").join("data.db");
        fs::write(&outside, b"SECRET").unwrap();
        symlink(&outside, f.root.join("link")).unwrap();
        symlink(f.app.join("pb_data"), f.root.join("dirlink")).unwrap();
        symlink("../data.db", f.root.join("rel")).unwrap();
        for bad in ["link", "dirlink/data.db", "rel"] {
            let e = ws.read(&p(bad), 100, None).unwrap_err();
            assert_eq!(e.code, "workspace_unsupported_entry", "{bad}: {e:?}");
        }
        assert_eq!(
            ws.kind(&p("link")).unwrap_err().code,
            "workspace_unsupported_entry"
        );
        assert_eq!(
            ws.expand(&p("dirlink"), true, &[]).unwrap_err().code,
            "workspace_unsupported_entry"
        );

        // A FIFO neither blocks nor opens.
        let fifo = CString::new(f.root.join("pipe").as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        assert_eq!(
            ws.read(&p("pipe"), 10, None).unwrap_err().code,
            "workspace_unsupported_entry"
        );

        // A hard link (to a file inside or outside) is refused.
        fs::hard_link(f.root.join("a.txt"), f.root.join("hard")).unwrap();
        assert_eq!(
            ws.read(&p("hard"), 10, None).unwrap_err().code,
            "workspace_unsupported_entry"
        );
        assert_eq!(
            ws.read(&p("a.txt"), 10, None).unwrap_err().code,
            "workspace_unsupported_entry"
        );
    }

    #[test]
    fn a_file_owned_by_someone_else_or_a_foreign_root_is_refused() {
        let f = fixture();
        fs::write(f.root.join("a.txt"), b"x").unwrap();
        let ws = Workspace::open(&f.app, Some(uid() + 1));
        assert_eq!(ws.err().unwrap().code, "workspace_unavailable");
        let ws = open(&f);
        // Pretend the app identity differs from the file owner.
        let other = Workspace {
            owner: Some(uid() + 1),
            ..Workspace::open(&f.app, Some(uid())).unwrap()
        };
        assert_eq!(
            other.read(&p("a.txt"), 10, None).unwrap_err().code,
            "workspace_unsupported_entry"
        );
        assert!(ws.read(&p("a.txt"), 10, None).is_ok());
    }

    #[test]
    fn a_symlinked_workspace_root_is_refused() {
        let f = fixture();
        fs::remove_dir_all(&f.root).unwrap();
        let elsewhere = f._temp.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        symlink(&elsewhere, &f.root).unwrap();
        assert_eq!(
            Workspace::open(&f.app, Some(uid())).err().unwrap().code,
            "workspace_unavailable"
        );
    }

    #[test]
    fn a_missing_workspace_is_created() {
        let f = fixture();
        fs::remove_dir_all(&f.root).unwrap();
        let ws = open(&f);
        assert!(f.root.is_dir());
        assert_eq!(
            f.root.metadata().unwrap().permissions().mode() & 0o777,
            0o700
        );
        drop(ws);
    }

    #[test]
    fn expansion_lists_files_in_order_and_refuses_special_entries_by_name() {
        let f = fixture();
        fs::create_dir_all(f.root.join("in/sub")).unwrap();
        fs::write(f.root.join("in/b.PDF"), b"1").unwrap();
        fs::write(f.root.join("in/a.pdf"), b"22").unwrap();
        fs::write(f.root.join("in/sub/c.pdf"), b"333").unwrap();
        fs::write(f.root.join("in/note.txt"), b"x").unwrap();
        let ws = open(&f);
        let names = |v: Vec<(Listed, Fingerprint)>| {
            v.into_iter()
                .map(|(l, _)| l.path.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names(ws.expand(&p("in"), true, &[]).unwrap()),
            ["in/a.pdf", "in/b.PDF", "in/note.txt", "in/sub/c.pdf"]
        );
        assert_eq!(
            names(ws.expand(&p("in"), true, &[".pdf".into()]).unwrap()),
            ["in/a.pdf", "in/b.PDF", "in/sub/c.pdf"]
        );
        assert_eq!(
            names(ws.expand(&p("in"), false, &[]).unwrap()),
            ["in/a.pdf", "in/b.PDF", "in/note.txt"]
        );
        assert_eq!(
            names(ws.expand(&p("in/a.pdf"), true, &[]).unwrap()),
            ["in/a.pdf"]
        );
        symlink("/etc/passwd", f.root.join("in/sub/evil")).unwrap();
        let e = ws.expand(&p("in"), true, &[]).unwrap_err();
        assert_eq!(e.code, "workspace_unsupported_entry");
        assert!(e.message.contains("in/sub/evil"), "{}", e.message);
    }

    #[test]
    fn expansion_is_bounded() {
        let f = fixture();
        fs::create_dir(f.root.join("many")).unwrap();
        for i in 0..=MAX_FILES {
            fs::write(f.root.join(format!("many/{i:04}")), b"x").unwrap();
        }
        let ws = open(&f);
        assert_eq!(
            ws.expand(&p("many"), true, &[]).unwrap_err().code,
            "workspace_limit_exceeded"
        );
        let mut deep = f.root.join("deep");
        for _ in 0..MAX_DEPTH + 2 {
            deep = deep.join("d");
        }
        fs::create_dir_all(&deep).unwrap();
        assert_eq!(
            ws.expand(&p("deep"), true, &[]).unwrap_err().code,
            "workspace_limit_exceeded"
        );
    }

    #[test]
    fn a_file_that_changes_is_detected() {
        let f = fixture();
        fs::write(f.root.join("a"), b"one").unwrap();
        let ws = open(&f);
        let listed = ws.expand(&p("a"), true, &[]).unwrap();
        let fp = listed[0].1;
        assert!(ws.read(&p("a"), 100, Some(&fp)).is_ok());
        std::thread::sleep(std::time::Duration::from_millis(5));
        fs::write(f.root.join("a"), b"two!").unwrap();
        assert_eq!(
            ws.read(&p("a"), 100, Some(&fp)).unwrap_err().code,
            "workspace_modified"
        );
    }

    fn stage(
        ws: &Workspace,
        st: &mut Staging,
        data: &[u8],
        dest: &str,
        replace: Replace,
    ) -> Output {
        let _ = ws;
        let (staged, _) = st.put(data).unwrap();
        Output {
            dest: p(dest),
            staged,
            replace,
        }
    }

    #[test]
    fn outputs_are_new_files_and_never_overwrite_by_default() {
        let f = fixture();
        fs::write(f.root.join("exists.txt"), b"keep").unwrap();
        let ws = open(&f);
        let mut st = ws.staging().unwrap();
        let ok = stage(&ws, &mut st, b"new", "out/deep/new.txt", Replace::Never);
        let clash = stage(&ws, &mut st, b"clash", "exists.txt", Replace::Never);
        let e = ws.commit(&st, &[ok, clash], &[]).unwrap_err();
        assert_eq!(e.code, "workspace_exists");
        // All or nothing: the first output and the directories made for it are gone.
        assert!(!f.root.join("out").exists());
        assert_eq!(fs::read(f.root.join("exists.txt")).unwrap(), b"keep");

        let ok = stage(&ws, &mut st, b"new", "out/deep/new.txt", Replace::Never);
        let placed = ws.commit(&st, &[ok], &[]).unwrap();
        assert!(placed[0].created);
        assert_eq!(fs::read(f.root.join("out/deep/new.txt")).unwrap(), b"new");
        let meta = fs::metadata(f.root.join("out/deep/new.txt")).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        assert_eq!(meta.uid(), uid());
    }
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn replacing_is_explicit_and_only_for_regular_files() {
        let f = fixture();
        fs::write(f.root.join("a.txt"), b"old").unwrap();
        fs::create_dir(f.root.join("dir")).unwrap();
        let ws = open(&f);
        let mut st = ws.staging().unwrap();
        let o = stage(&ws, &mut st, b"new", "a.txt", Replace::Any);
        let placed = ws.commit(&st, &[o], &[]).unwrap();
        assert!(!placed[0].created);
        assert_eq!(fs::read(f.root.join("a.txt")).unwrap(), b"new");
        let o = stage(&ws, &mut st, b"x", "dir", Replace::Any);
        assert_eq!(
            ws.commit(&st, &[o], &[]).unwrap_err().code,
            "workspace_output_invalid"
        );
        assert!(f.root.join("dir").is_dir());
        symlink("/etc/passwd", f.root.join("l")).unwrap();
        let o = stage(&ws, &mut st, b"x", "l", Replace::Any);
        assert!(ws.commit(&st, &[o], &[]).is_err());
        assert!(
            fs::symlink_metadata(f.root.join("l"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[test]
    fn an_output_never_follows_a_link_out_of_the_workspace() {
        let f = fixture();
        let outside = f._temp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        symlink(&outside, f.root.join("exit")).unwrap();
        let ws = open(&f);
        let mut st = ws.staging().unwrap();
        let o = stage(&ws, &mut st, b"x", "exit/pwned", Replace::Any);
        assert!(ws.commit(&st, &[o], &[]).is_err());
        assert!(fs::read_dir(&outside).unwrap().next().is_none());
    }

    #[test]
    fn in_place_replacement_detects_a_concurrent_change_and_rolls_back() {
        let f = fixture();
        fs::write(f.root.join("a"), b"A").unwrap();
        fs::write(f.root.join("b"), b"B").unwrap();
        let ws = open(&f);
        let fa = ws.expand(&p("a"), true, &[]).unwrap()[0].1;
        let fb = ws.expand(&p("b"), true, &[]).unwrap()[0].1;
        // The app rewrites b after the snapshot.
        std::thread::sleep(std::time::Duration::from_millis(5));
        fs::write(f.root.join("b"), b"B-changed").unwrap();
        let mut st = ws.staging().unwrap();
        let oa = stage(&ws, &mut st, b"A2", "a", Replace::Snapshot(fa));
        let ob = stage(&ws, &mut st, b"B2", "b", Replace::Snapshot(fb));
        let e = ws.commit(&st, &[oa, ob], &[]).unwrap_err();
        assert_eq!(e.code, "workspace_modified");
        assert_eq!(
            fs::read(f.root.join("a")).unwrap(),
            b"A",
            "the first replacement is not kept"
        );
        assert_eq!(fs::read(f.root.join("b")).unwrap(), b"B-changed");

        // Unchanged files are replaced, a deletion is applied, all together.
        let fa = ws.expand(&p("a"), true, &[]).unwrap()[0].1;
        let fb = ws.expand(&p("b"), true, &[]).unwrap()[0].1;
        let oa = stage(&ws, &mut st, b"A3", "a", Replace::Snapshot(fa));
        ws.commit(
            &st,
            &[oa],
            &[Deletion {
                path: p("b"),
                expect: fb,
            }],
        )
        .unwrap();
        assert_eq!(fs::read(f.root.join("a")).unwrap(), b"A3");
        assert!(!f.root.join("b").exists());
    }

    #[test]
    fn a_failed_deletion_restores_everything() {
        let f = fixture();
        fs::write(f.root.join("a"), b"A").unwrap();
        fs::write(f.root.join("b"), b"B").unwrap();
        let ws = open(&f);
        let fa = ws.expand(&p("a"), true, &[]).unwrap()[0].1;
        let fb = ws.expand(&p("b"), true, &[]).unwrap()[0].1;
        std::thread::sleep(std::time::Duration::from_millis(5));
        fs::write(f.root.join("b"), b"B-changed").unwrap();
        let mut st = ws.staging().unwrap();
        let oa = stage(&ws, &mut st, b"A2", "a", Replace::Snapshot(fa));
        let e = ws
            .commit(
                &st,
                &[oa],
                &[Deletion {
                    path: p("b"),
                    expect: fb,
                }],
            )
            .unwrap_err();
        assert_eq!(e.code, "workspace_modified");
        assert_eq!(fs::read(f.root.join("a")).unwrap(), b"A");
        assert_eq!(fs::read(f.root.join("b")).unwrap(), b"B-changed");
    }

    #[test]
    fn staging_is_bounded_private_and_removed() {
        let f = fixture();
        let ws = open(&f);
        let path;
        {
            let mut st = ws.staging().unwrap();
            path = st.path.clone();
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert!(path.starts_with(f.app.join(STAGING_DIR)));
            assert!(!path.starts_with(f.app.join("pb_data")));
            st.put(b"x").unwrap();
            for _ in 1..MAX_OUTPUT_FILES {
                st.put(b"x").unwrap();
            }
            assert_eq!(st.put(b"x").unwrap_err().code, "workspace_limit_exceeded");
        }
        assert!(!path.exists());
        let mut st = ws.staging().unwrap();
        st.bytes = MAX_STAGED_BYTES;
        assert_eq!(st.put(b"x").unwrap_err().code, "workspace_limit_exceeded");
    }

    #[test]
    fn stale_staging_is_swept() {
        let f = fixture();
        let ws = open(&f);
        let stale = f.app.join(STAGING_DIR).join("old");
        fs::create_dir_all(&stale).unwrap();
        let t =
            std::time::SystemTime::now() - std::time::Duration::from_secs(2 * STALE_STAGING_SECS);
        fs::File::open(&stale).unwrap().set_modified(t).unwrap();
        let _st = ws.staging().unwrap();
        assert!(!stale.exists());
    }

    #[test]
    fn overlapping_scopes_conflict_only_when_one_writes() {
        let scopes = Arc::new(Scopes::default());
        let a = scopes.acquire("app", vec![(p("docs"), false)]).unwrap();
        let b = scopes.acquire("app", vec![(p("docs/x"), false)]).unwrap();
        assert_eq!(
            scopes
                .acquire("app", vec![(p("docs/y"), true)])
                .err()
                .unwrap()
                .code,
            "workspace_conflict"
        );
        assert!(scopes.acquire("app", vec![(p("other"), true)]).is_ok());
        // Another app has its own workspace.
        assert!(scopes.acquire("app2", vec![(p("docs"), true)]).is_ok());
        drop((a, b));
        let w = scopes.acquire("app", vec![(p("docs"), true)]).unwrap();
        assert_eq!(
            scopes
                .acquire("app", vec![(p("docs/a"), false)])
                .err()
                .unwrap()
                .code,
            "workspace_conflict"
        );
        assert_eq!(
            scopes
                .acquire("app", vec![(RelPath::root(), false)])
                .err()
                .unwrap()
                .code,
            "workspace_conflict"
        );
        drop(w);
        assert!(scopes.acquire("app", vec![(RelPath::root(), true)]).is_ok());
    }
}
