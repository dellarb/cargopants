//! D49: portable application isolation.
//!
//! Every app has one persistent Linux identity (uid = gid, allocated from
//! [`APP_ID_MIN`]..=[`APP_ID_MAX`] and stored on its `apps` row). Its worker and its
//! provisioning step run as that identity with no supplementary groups and no
//! capabilities; the gateway (the supervisor, [`crate::naming::CONTAINER_UID`]) keeps only
//! the capabilities it needs to assign identities, hand over ownership, manage app files and
//! signal workers ([`SUPERVISOR_CAPS`]). Filesystem isolation is ordinary ownership and
//! modes on `./data`:
//!
//! | path | owner:group | mode | worker access |
//! | --- | --- | --- | --- |
//! | `./data` | gateway:gateway | `0711` | traverse only |
//! | top-level files (`platform.db`, `platform.key`, …) | gateway | no group/other bits | none |
//! | `apps/` | gateway:gateway | `0711` | traverse only |
//! | `apps/<id>/` | gateway:app | `0710` | its own app only (group) |
//! | `apps/<id>/releases`, `apps/<id>/tmp` | gateway:app | `0710` | traverse |
//! | release trees, composed hooks (`tmp/app`) | gateway | `0555`/`0444` (`0755`/`0644`) | read, never write |
//! | `apps/<id>/pb_data`, `apps/<id>/tmp/worker` | app:app | `0700` | read/write |
//! | `apps/<id>/logs`, staging | gateway | `0700` | none |
//!
//! Landlock is an optional second layer chosen by [`Mode`]; network isolation never
//! depends on it (the launcher's seccomp filter and the gateway's socket broker, D35/D49).
//!
//! Every ownership change here is made through directory handles opened with
//! `O_NOFOLLOW`, and symbolic links are changed themselves (`AT_SYMLINK_NOFOLLOW`), never
//! followed. Ownership work only runs while no worker of the app is running.

use serde_json::{Value, json};
use std::{
    ffi::{CStr, CString},
    io,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
        unix::ffi::OsStrExt,
    },
    path::Path,
};

/// First and last per-app identity (uid = gid). Inside the 65 536 ids every user-namespace
/// mapping provides (rootless Docker, `userns-remap`), clear of system ids, `nobody` and the
/// gateway's [`crate::naming::CONTAINER_UID`]. The launcher holds the same numbers.
pub const APP_ID_MIN: u32 = 30000;
pub const APP_ID_MAX: u32 = 59999;
/// D95: extension workers run as identities of their own, above the app range and still inside
/// the 65 536 ids every user-namespace mapping provides. A call takes one for its duration (the
/// slot number is added to the first); no app ever has one, so an extension worker owns nothing
/// of any app and no app owns anything of it. The launcher holds the same numbers.
pub const EXTENSION_ID_MIN: u32 = 60000;
pub const EXTENSION_ID_MAX: u32 = 60999;
const _: () = assert!(APP_ID_MAX < EXTENSION_ID_MIN && EXTENSION_ID_MAX < 65536);
/// D91: the last identity is never given to an app. It runs the integrity check of an
/// imported archive's database, which has no app (and so no identity) yet.
pub const SCRATCH_ID: u32 = APP_ID_MAX;

/// The capabilities the gateway keeps after the bootstrap drop, by number and name. All are
/// in Docker's default capability set; none is `SYS_ADMIN`, `SYS_PTRACE` or `NET_ADMIN`.
/// `SETUID`/`SETGID`: start workers as the app identity (and read a worker's socket call
/// through `/proc` with the app's file-system identity, D35). `CHOWN`: hand app data to the
/// app identity at creation, import and upgrade. `DAC_OVERRIDE`: manage app-owned data
/// (export, storage accounting, deletion). `KILL`: stop workers that run as another uid.
pub const SUPERVISOR_CAPS: &[(u32, &str)] = &[
    (0, "CHOWN"),
    (1, "DAC_OVERRIDE"),
    (5, "KILL"),
    (6, "SETGID"),
    (7, "SETUID"),
];

/// Landlock ABI the launcher's Landlock layer needs (file and TCP rules, scoping).
pub const LANDLOCK_REQUIRED_ABI: i32 = 6;

/// `<ENV>_ISOLATION`: which mechanisms every worker gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Per-app identities and seccomp; Landlock as well when the kernel offers it.
    Auto,
    /// Per-app identities and seccomp; Landlock is never used.
    Standard,
    /// Per-app identities, seccomp and Landlock; refuses to start without Landlock.
    Strict,
}
impl Mode {
    pub fn parse(s: &str) -> Option<Mode> {
        match s {
            "auto" => Some(Mode::Auto),
            "standard" => Some(Mode::Standard),
            "strict" => Some(Mode::Strict),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Auto => "auto",
            Mode::Standard => "standard",
            Mode::Strict => "strict",
        }
    }
}

/// What the kernel says about Landlock, probed once at startup in the gateway's own
/// container context (the same kernel and Docker seccomp profile as the launcher's).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Landlock {
    Available(i32),
    /// Present but older than [`LANDLOCK_REQUIRED_ABI`].
    TooOld(i32),
    /// Not offered: not built, not enabled at boot, or blocked by the container's profile.
    Unavailable(String),
}
impl Landlock {
    pub fn probe() -> Landlock {
        let abi = unsafe {
            libc::syscall(
                libc::SYS_landlock_create_ruleset,
                std::ptr::null::<u8>(),
                0usize,
                1u32,
            )
        };
        if abi >= 0 {
            let abi = abi as i32;
            if abi >= LANDLOCK_REQUIRED_ABI {
                Landlock::Available(abi)
            } else {
                Landlock::TooOld(abi)
            }
        } else {
            let e = io::Error::last_os_error();
            let why = match e.raw_os_error() {
                Some(libc::ENOSYS) => "the kernel was built without Landlock (ENOSYS)".into(),
                Some(libc::EOPNOTSUPP) => {
                    "Landlock is not enabled at boot (EOPNOTSUPP; not in the lsm= list)".into()
                }
                Some(libc::EPERM) => {
                    "the container's seccomp profile blocks the Landlock syscalls (EPERM)".into()
                }
                _ => format!("the Landlock probe failed ({e})"),
            };
            Landlock::Unavailable(why)
        }
    }
    pub fn abi(&self) -> Option<i32> {
        match self {
            Landlock::Available(a) | Landlock::TooOld(a) => Some(*a),
            Landlock::Unavailable(_) => None,
        }
    }
    fn reason(&self) -> String {
        match self {
            Landlock::Available(a) => format!("Landlock ABI {a} is available"),
            Landlock::TooOld(a) => {
                format!("Landlock ABI {a} is older than the required {LANDLOCK_REQUIRED_ABI}")
            }
            Landlock::Unavailable(why) => why.clone(),
        }
    }
}

/// The effective isolation decision, fixed at startup and reported on the host status.
#[derive(Clone, Debug)]
pub struct Isolation {
    pub requested: Mode,
    pub landlock_probe: Landlock,
    /// Every worker and provisioning step gets the Landlock layer (`LANDLOCK on`).
    pub landlock: bool,
    /// The gateway holds [`SUPERVISOR_CAPS`], so it can assign per-app identities. The
    /// serving binary refuses to start without them; only in-process API tests (which never
    /// start a worker) run with this false, and then nothing is chowned. A worker can never
    /// run without its identity: the gateway's pre-exec switch fails and the launcher
    /// refuses any identity outside the app range (both exit before PocketBase runs).
    pub identities: bool,
}

impl Isolation {
    /// Decide the effective mode. Strict without a usable Landlock refuses to start.
    pub fn decide(requested: Mode, probe: Landlock, identities: bool) -> Result<Isolation, String> {
        let available = matches!(probe, Landlock::Available(_));
        let landlock = match requested {
            Mode::Standard => false,
            Mode::Auto => available,
            Mode::Strict if available => true,
            Mode::Strict => {
                return Err(format!(
                    "isolation mode strict requires Landlock ABI >= {LANDLOCK_REQUIRED_ABI}, but {}; \
                     refusing to start. Use auto or standard on this host (both keep per-app \
                     identities and seccomp), or enable Landlock in the host kernel.",
                    probe.reason()
                ));
            }
        };
        Ok(Isolation {
            requested,
            landlock_probe: probe,
            landlock,
            identities,
        })
    }

    pub fn mechanisms(&self) -> Vec<&'static str> {
        let mut m = Vec::new();
        if self.identities {
            m.push("per-app-uid-gid");
        }
        m.extend(["seccomp", "socket-broker", "no-new-privileges"]);
        if self.landlock {
            m.push("landlock");
        }
        m
    }

    /// One line for the startup log.
    pub fn describe(&self) -> String {
        format!(
            "isolation: mode {} -> {}; {}",
            self.requested.as_str(),
            self.mechanisms().join(" + "),
            if self.landlock {
                format!("Landlock layer on ({})", self.landlock_probe.reason())
            } else if self.requested == Mode::Standard {
                "Landlock not used (standard)".to_string()
            } else {
                format!(
                    "Landlock layer unavailable, not used: {}",
                    self.landlock_probe.reason()
                )
            }
        )
    }

    /// D49: the `isolation` member of the capability matrix (`GET /host/status`).
    pub fn status_json(&self) -> Value {
        let landlock_state = if self.landlock {
            "active"
        } else if self.requested == Mode::Standard {
            "disabled"
        } else {
            "unavailable"
        };
        json!({
            "mode": self.requested.as_str(),
            "mechanisms": self.mechanisms(),
            "app_identities": self.identities,
            "landlock": {
                "state": landlock_state,
                "abi": self.landlock_probe.abi(),
                "reason": self.landlock_probe.reason(),
            },
            "reason": "Each app's worker runs as its own uid/gid with no supplementary groups or capabilities (no_new_privs), under the launcher's seccomp filter. Files: ownership and modes keep an app's pb_data writable only by it, its releases read-only, and other apps, the platform DB and the key file unreadable. Network: bind is brokered by the gateway to the app's own loopback port; connect is refused (egress off) or brokered to public destinations (egress on), plus private-network destinations only when the app also has LAN egress on. Landlock, when active, adds a second file and port policy.",
        })
    }
}

// ------------------------------------------------------------------ capabilities

#[repr(C)]
struct CapHeader {
    version: u32,
    pid: i32,
}
#[repr(C)]
#[derive(Default, Clone, Copy)]
struct CapData {
    effective: u32,
    permitted: u32,
    inheritable: u32,
}
const CAP_VERSION_3: u32 = 0x2008_0522;

/// The calling thread's effective capability mask.
pub fn effective_caps() -> u64 {
    let header = CapHeader {
        version: CAP_VERSION_3,
        pid: 0,
    };
    let mut data = [CapData::default(), CapData::default()];
    let rc = unsafe { libc::syscall(libc::SYS_capget, &header, data.as_mut_ptr()) };
    if rc != 0 {
        return 0;
    }
    (data[0].effective as u64) | ((data[1].effective as u64) << 32)
}

/// True when the process holds every supervisor capability in its effective set.
pub fn supervisor_ready() -> bool {
    let eff = effective_caps();
    SUPERVISOR_CAPS.iter().all(|(n, _)| eff & (1 << n) != 0)
}

pub fn supervisor_mask() -> u64 {
    SUPERVISOR_CAPS.iter().fold(0, |m, (n, _)| m | (1 << n))
}

// ------------------------------------------------------------------ identity switch

/// Pre-exec (after fork, async-signal-safe raw syscalls only): become `id`:`id` with no
/// supplementary groups, then verify. Real, effective and saved ids all change, so nothing
/// can switch back; the permitted capabilities the child inherited are discarded by the
/// `execve` that follows (no file capabilities, empty ambient set, no_new_privs), and the
/// launcher verifies all of that before PocketBase runs.
pub fn become_app(id: u32) -> io::Result<()> {
    if !is_app_id(id) {
        return Err(io::Error::from_raw_os_error(libc::EPERM));
    }
    switch_identity(id)
}

/// D95: the same switch for an extension identity (never an app's).
pub fn become_extension(id: u32) -> io::Result<()> {
    if !is_extension_id(id) {
        return Err(io::Error::from_raw_os_error(libc::EPERM));
    }
    switch_identity(id)
}

fn switch_identity(id: u32) -> io::Result<()> {
    unsafe {
        if libc::syscall(libc::SYS_setgroups, 0usize, std::ptr::null::<libc::gid_t>()) != 0
            || libc::syscall(libc::SYS_setresgid, id, id, id) != 0
            || libc::syscall(libc::SYS_setresuid, id, id, id) != 0
        {
            return Err(io::Error::last_os_error());
        }
        let (mut r, mut e, mut s) = (0, 0, 0);
        if libc::getresuid(&mut r, &mut e, &mut s) != 0 || r != id || e != id || s != id {
            return Err(io::Error::from_raw_os_error(libc::EPERM));
        }
        if libc::getresgid(&mut r, &mut e, &mut s) != 0 || r != id || e != id || s != id {
            return Err(io::Error::from_raw_os_error(libc::EPERM));
        }
        if libc::getgroups(0, std::ptr::null_mut()) != 0 {
            return Err(io::Error::from_raw_os_error(libc::EPERM));
        }
    }
    Ok(())
}

/// For a dedicated broker thread: take the app's file-system identity (this thread only;
/// `setfsuid`/`setfsgid` are per-thread syscalls, never broadcast). The thread can then
/// open the worker's `/proc/<pid>/mem`, `fdinfo` and `fd` entries, which the kernel only
/// grants to the same uid (or `CAP_SYS_PTRACE`, which the platform never asks for).
pub fn assume_fs_identity(id: u32) -> io::Result<()> {
    unsafe {
        libc::syscall(libc::SYS_setfsgid, id);
        libc::syscall(libc::SYS_setfsuid, id);
        // The calls return the previous value; reading back with an invalid id confirms.
        let gid = libc::syscall(libc::SYS_setfsgid, u32::MAX) as u32;
        let uid = libc::syscall(libc::SYS_setfsuid, u32::MAX) as u32;
        if uid != id || gid != id {
            return Err(io::Error::other(format!(
                "cannot take the app's file-system identity {id} (have {uid}:{gid})"
            )));
        }
    }
    Ok(())
}

pub fn is_app_id(id: u32) -> bool {
    (APP_ID_MIN..=APP_ID_MAX).contains(&id)
}

pub fn is_extension_id(id: u32) -> bool {
    (EXTENSION_ID_MIN..=EXTENSION_ID_MAX).contains(&id)
}

// ------------------------------------------------------------------ ownership (no-follow)

fn cstr(path: &Path) -> io::Result<CString> {
    CString::new(path.as_os_str().as_bytes()).map_err(io::Error::other)
}

fn check(rc: libc::c_int) -> io::Result<()> {
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Open a directory without following a symlink in its final component.
fn open_dir(path: &Path) -> io::Result<OwnedFd> {
    let c = cstr(path)?;
    let fd = unsafe {
        libc::open(
            c.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn open_dir_at(dir: RawFd, name: &CStr) -> io::Result<OwnedFd> {
    let fd = unsafe {
        libc::openat(
            dir,
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn fstat(fd: RawFd) -> io::Result<libc::stat> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    check(unsafe { libc::fstat(fd, &mut st) })?;
    Ok(st)
}

fn me() -> u32 {
    unsafe { libc::geteuid() }
}

/// Set a directory's owner, group and mode through a no-follow handle. A directory that
/// is already owned by someone else is taken back first (`CHOWN`), so the mode can always
/// be set without `FOWNER`, then handed to its final owner.
fn set_dir(fd: RawFd, owner: u32, group: u32, mode: u32) -> io::Result<()> {
    let st = fstat(fd)?;
    let current = (st.st_uid, st.st_gid, st.st_mode & 0o7777);
    if current == (owner, group, mode) {
        return Ok(());
    }
    if st.st_mode & 0o7777 != mode {
        if st.st_uid != me() {
            check(unsafe { libc::fchown(fd, me(), u32::MAX) })?;
        }
        check(unsafe { libc::fchmod(fd, mode) })?;
    }
    check(unsafe { libc::fchown(fd, owner, group) })
}

/// [`set_dir`] by path (the final component must be a real directory).
pub fn set_dir_path(path: &Path, owner: u32, group: u32, mode: u32) -> io::Result<()> {
    let fd = open_dir(path)?;
    set_dir(fd.as_raw_fd(), owner, group, mode)
}

/// Iterate a directory handle's entries (not `.`/`..`) with their `lstat`-style types.
fn entries(dir: RawFd) -> io::Result<Vec<(CString, libc::stat)>> {
    let dup = unsafe { libc::fcntl(dir, libc::F_DUPFD_CLOEXEC, 0) };
    if dup < 0 {
        return Err(io::Error::last_os_error());
    }
    let d = unsafe { libc::fdopendir(dup) };
    if d.is_null() {
        let e = io::Error::last_os_error();
        unsafe { libc::close(dup) };
        return Err(e);
    }
    unsafe { libc::rewinddir(d) };
    let mut out = Vec::new();
    loop {
        unsafe { *libc::__errno_location() = 0 };
        let ent = unsafe { libc::readdir(d) };
        if ent.is_null() {
            let e = io::Error::last_os_error();
            unsafe { libc::closedir(d) };
            if e.raw_os_error().unwrap_or(0) != 0 {
                return Err(e);
            }
            break;
        }
        let name = unsafe { CStr::from_ptr((*ent).d_name.as_ptr()) };
        if name.to_bytes() == b"." || name.to_bytes() == b".." {
            continue;
        }
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstatat(dir, name.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) } != 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() == Some(libc::ENOENT) {
                continue;
            }
            unsafe { libc::closedir(d) };
            return Err(e);
        }
        out.push((name.to_owned(), st));
    }
    Ok(out)
}

fn own_contents(dir: RawFd, id: u32) -> io::Result<()> {
    for (name, st) in entries(dir)? {
        if st.st_mode & libc::S_IFMT == libc::S_IFDIR {
            let sub = open_dir_at(dir, &name)?;
            own_contents(sub.as_raw_fd(), id)?;
            check(unsafe { libc::fchown(sub.as_raw_fd(), id, id) })?;
        } else if st.st_uid != id || st.st_gid != id {
            // Ownership belongs to an inode, so changing a multiply linked file
            // could also hand over a path outside the app's tree.
            if st.st_nlink > 1 {
                return Err(io::Error::other("refusing to transfer a hard-linked file"));
            }
            // Files, and symlinks themselves (never their targets).
            check(unsafe {
                libc::fchownat(dir, name.as_ptr(), id, id, libc::AT_SYMLINK_NOFOLLOW)
            })?;
        }
    }
    Ok(())
}

/// Hand a whole directory tree to app identity `id` (mode `0700` on the top). Contents
/// first, the top directory last: a top already owned by `id` marks a finished hand-over,
/// so an interrupted run simply repeats and a finished one costs one `fstat`.
pub fn own_tree(root: &Path, id: u32) -> io::Result<()> {
    let fd = open_dir(root)?;
    let st = fstat(fd.as_raw_fd())?;
    if st.st_uid == id && st.st_gid == id && st.st_mode & 0o7777 == 0o700 {
        return Ok(());
    }
    if st.st_mode & 0o7777 != 0o700 {
        if st.st_uid != me() {
            check(unsafe { libc::fchown(fd.as_raw_fd(), me(), u32::MAX) })?;
        }
        check(unsafe { libc::fchmod(fd.as_raw_fd(), 0o700) })?;
    }
    own_contents(fd.as_raw_fd(), id)?;
    check(unsafe { libc::fchown(fd.as_raw_fd(), id, id) })
}

fn ensure_dir(path: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => Ok(()),
        Ok(_) => Err(io::Error::other(format!(
            "{} is not a directory",
            path.display()
        ))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new().mode(0o700).create(path)
        }
        Err(e) => Err(e),
    }
}

/// The per-app layout (module table). Idempotent; creates what is missing. Also the
/// upgrade from the single-uid layout: everything below is re-asserted on every start.
pub fn prepare_app_tree(app_dir: &Path, id: u32) -> io::Result<()> {
    let g = me();
    ensure_dir(app_dir)?;
    set_dir_path(app_dir, g, id, 0o710)?;
    for sub in ["releases", "tmp"] {
        let p = app_dir.join(sub);
        ensure_dir(&p)?;
        set_dir_path(&p, g, id, 0o710)?;
    }
    let logs = app_dir.join("logs");
    ensure_dir(&logs)?;
    set_dir_path(&logs, g, g, 0o700)?;
    let data = app_dir.join("pb_data");
    ensure_dir(&data)?;
    own_tree(&data, id)?;
    workspace_dir(app_dir, id)?;
    worker_tmp(app_dir, id)?;
    // Force the composed worker root (D47) to be rebuilt with readable modes on the next
    // start; older layouts made it gateway-only.
    let _ = std::fs::remove_file(
        app_dir
            .join("tmp")
            .join(format!("{}.stamp", crate::cron::ROOT_DIR)),
    );
    Ok(())
}

/// D99: the app's persistent workspace, `pb_data/workspace`. It lives inside pb_data so backup,
/// restore, export, import and deletion carry it; this creates it for an app that predates it (or
/// whose archive had none) and keeps it the app's own and private. Existing contents are never
/// touched.
pub fn workspace_dir(app_dir: &Path, id: u32) -> io::Result<std::path::PathBuf> {
    let dir = app_dir
        .join("pb_data")
        .join(crate::extensions::workspace::WORKSPACE_DIR);
    ensure_dir(&dir)?;
    set_dir_path(&dir, id, id, 0o700)?;
    Ok(dir)
}

/// The worker's private tmp (`tmp/worker`): created and handed to the app identity.
pub fn worker_tmp(app_dir: &Path, id: u32) -> io::Result<std::path::PathBuf> {
    let tmp = app_dir.join("tmp").join("worker");
    ensure_dir(&tmp)?;
    own_tree(&tmp, id)?;
    Ok(tmp)
}

/// Let `id` traverse from the apps root down to `dir` (a staging tree for provisioning an
/// import or export snapshot): every directory strictly below `apps` gets group `id`, mode
/// `0710`. Staging trees are per app, so no other identity gains anything.
pub fn gate_path(apps: &Path, dir: &Path, id: u32) -> io::Result<()> {
    let rel = dir
        .strip_prefix(apps)
        .map_err(|_| io::Error::other("staging directory outside the apps root"))?;
    let mut p = apps.to_path_buf();
    for c in rel.components() {
        p.push(c);
        let fd = open_dir(&p)?;
        let st = fstat(fd.as_raw_fd())?;
        // The app's own root and tmp keep their owner; staging dirs are the gateway's.
        set_dir(fd.as_raw_fd(), st.st_uid, id, 0o710)?;
    }
    Ok(())
}

/// D49 data root: `./data` and `apps/` are traversable (`0711`), nothing else at the top
/// level keeps group or other permission bits. Symlinks are left alone (never followed).
/// Fails closed when a top-level entry cannot be made private.
pub fn secure_data_root(data: &Path, apps: &Path) -> io::Result<()> {
    let g = me();
    set_dir_path(data, g, g, 0o711)?;
    set_dir_path(apps, g, g, 0o711)?;
    let fd = open_dir(data)?;
    for (name, st) in entries(fd.as_raw_fd())? {
        if name.as_bytes() == b"apps" || st.st_mode & libc::S_IFMT == libc::S_IFLNK {
            continue;
        }
        let mode = st.st_mode & 0o7777;
        if mode & 0o077 == 0 {
            continue;
        }
        let rc = unsafe { libc::fchmodat(fd.as_raw_fd(), name.as_ptr(), mode & 0o700, 0) };
        if rc != 0 {
            let e = io::Error::last_os_error();
            return Err(io::Error::new(
                e.kind(),
                format!(
                    "{} has group/other permissions and cannot be made private ({e}); app workers could read it",
                    data.join(std::ffi::OsStr::from_bytes(name.to_bytes()))
                        .display()
                ),
            ));
        }
    }
    Ok(())
}

/// Every ancestor of the data directory must let other users search it, or no worker
/// could reach its own files (relevant when `./data` is nested, e.g. in tests).
pub fn check_ancestors(data: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut cur = data.parent();
    while let Some(p) = cur {
        let m = std::fs::metadata(p)?;
        if m.permissions().mode() & 0o001 == 0 {
            return Err(io::Error::other(format!(
                "{} (an ancestor of the data directory) is not searchable by other users \
                 (mode {:o}); app workers run as their own uids and could not reach their files",
                p.display(),
                m.permissions().mode() & 0o7777
            )));
        }
        cur = p.parent();
    }
    Ok(())
}

/// Worker ports must be outside the kernel's ephemeral range, so `listen(2)` on an unbound
/// socket (which picks an ephemeral port without calling `bind`) can never land on another
/// app's assigned port.
pub fn check_port_range(ports: &std::ops::RangeInclusive<u16>) -> io::Result<()> {
    let text = std::fs::read_to_string("/proc/sys/net/ipv4/ip_local_port_range")?;
    let mut it = text
        .split_whitespace()
        .filter_map(|v| v.parse::<u32>().ok());
    let (lo, hi) = (it.next().unwrap_or(0), it.next().unwrap_or(0));
    let (a, b) = (*ports.start() as u32, *ports.end() as u32);
    if lo <= b && a <= hi {
        return Err(io::Error::other(format!(
            "net.ipv4.ip_local_port_range {lo}-{hi} overlaps the worker port range {a}-{b}; \
             an app could obtain another app's port without bind(2). Keep the container's \
             default range (32768-60999)"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_refuses_hard_links_before_changing_ownership() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("pb_data");
        std::fs::create_dir(&data).unwrap();
        let outside = root.path().join("outside");
        std::fs::write(&outside, b"private").unwrap();
        std::fs::hard_link(&outside, data.join("alias")).unwrap();
        let id = if me() == APP_ID_MIN {
            APP_ID_MAX
        } else {
            APP_ID_MIN
        };
        let err = own_tree(&data, id).unwrap_err();
        assert!(err.to_string().contains("hard-linked"));
    }

    #[test]
    fn launcher_holds_the_same_identity_range() {
        let src = include_str!("../launcher/launcher.c");
        assert!(src.contains(&format!("#define APP_ID_MIN {APP_ID_MIN}U")));
        assert!(src.contains(&format!("#define APP_ID_MAX {APP_ID_MAX}U")));
        assert!(src.contains(&format!("#define EXTENSION_ID_MIN {EXTENSION_ID_MIN}U")));
        assert!(src.contains(&format!("#define EXTENSION_ID_MAX {EXTENSION_ID_MAX}U")));
        assert!(!is_app_id(crate::naming::CONTAINER_UID));
        assert!(!is_app_id(0) && !is_app_id(65534));
        // D95: the two ranges never overlap, so an extension identity can never be an app's.
        assert!(
            !is_extension_id(APP_ID_MAX)
                && is_extension_id(EXTENSION_ID_MIN)
                && !is_extension_id(EXTENSION_ID_MAX + 1)
        );
        const { assert!(APP_ID_MAX < 65536, "inside every user-namespace mapping") };
    }

    #[test]
    fn modes_parse_and_strict_fails_closed_without_landlock() {
        assert_eq!(Mode::parse("auto"), Some(Mode::Auto));
        assert_eq!(Mode::parse("standard"), Some(Mode::Standard));
        assert_eq!(Mode::parse("strict"), Some(Mode::Strict));
        assert_eq!(Mode::parse("off"), None);
        let none = || Landlock::Unavailable("ENOSYS".into());
        let auto = Isolation::decide(Mode::Auto, none(), true).unwrap();
        assert!(!auto.landlock);
        assert_eq!(auto.status_json()["landlock"]["state"], "unavailable");
        assert!(auto.mechanisms().contains(&"per-app-uid-gid"));
        let auto = Isolation::decide(Mode::Auto, Landlock::Available(7), true).unwrap();
        assert!(auto.landlock && auto.mechanisms().contains(&"landlock"));
        let std = Isolation::decide(Mode::Standard, Landlock::Available(7), true).unwrap();
        assert!(!std.landlock);
        assert_eq!(std.status_json()["landlock"]["state"], "disabled");
        assert!(Isolation::decide(Mode::Strict, none(), true).is_err());
        assert!(Isolation::decide(Mode::Strict, Landlock::TooOld(4), true).is_err());
        assert!(
            Isolation::decide(Mode::Strict, Landlock::Available(6), true)
                .unwrap()
                .landlock
        );
        assert!(
            !Isolation::decide(Mode::Auto, Landlock::TooOld(4), true)
                .unwrap()
                .landlock
        );
    }

    #[test]
    fn the_supervisor_set_is_minimal_and_in_dockers_default_set() {
        // Docker's default set: CHOWN DAC_OVERRIDE FSETID FOWNER MKNOD NET_RAW SETGID SETUID
        // SETFCAP SETPCAP NET_BIND_SERVICE SYS_CHROOT KILL AUDIT_WRITE.
        let docker_default = [0u32, 1, 3, 4, 5, 6, 7, 8, 10, 13, 18, 27, 29, 31];
        for (n, _) in SUPERVISOR_CAPS {
            assert!(docker_default.contains(n), "{n}");
        }
        assert_eq!(supervisor_mask(), 0b1110_0011);
    }

    #[test]
    fn ownership_walk_never_follows_symlinks() {
        // Unprivileged: hand the tree to ourselves; symlinks are visited as links.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("pb_data");
        std::fs::create_dir_all(root.join("sub/deeper")).unwrap();
        std::fs::write(root.join("sub/deeper/f"), b"x").unwrap();
        let outside = dir.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        let id = me();
        own_tree(&root, id).unwrap();
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&root).unwrap().permissions().mode() & 0o7777,
            0o700
        );
        // Repeating a finished hand-over is a no-op.
        own_tree(&root, id).unwrap();
        // A symlinked top is refused rather than followed.
        let link_top = dir.path().join("top-link");
        std::os::unix::fs::symlink(&root, &link_top).unwrap();
        assert!(own_tree(&link_top, id).is_err());
        assert!(set_dir_path(&link_top, id, id, 0o700).is_err());
    }

    #[test]
    fn the_data_root_keeps_only_apps_traversable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let apps = data.join("apps");
        std::fs::create_dir_all(&apps).unwrap();
        std::fs::write(data.join("platform.db"), b"").unwrap();
        std::fs::set_permissions(
            data.join("platform.db"),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        std::fs::create_dir(data.join("extra")).unwrap();
        std::fs::set_permissions(data.join("extra"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        secure_data_root(&data, &apps).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode(&data), 0o711);
        assert_eq!(mode(&apps), 0o711);
        assert_eq!(mode(&data.join("platform.db")), 0o600);
        assert_eq!(mode(&data.join("extra")), 0o700);
    }

    #[test]
    fn worker_ports_stay_clear_of_the_default_ephemeral_range() {
        // The container default is 32768-60999; the platform range must not overlap it.
        let ports = crate::db::PORT_RANGE;
        assert!(*ports.end() < 32768);
    }
}
